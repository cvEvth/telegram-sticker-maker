//! 贴纸画面的变换：摆正、镜像、裁切、缩放、降噪、圆角。滤镜图在收到第一帧时按它的格式建立。

use std::path::Path;

use tsm_core::encode_plan;
use tsm_core::filter_graph::{self, Spec};
use tsm_core::look::{BASE, fit_inside};
use tsm_core::model::{Size, StickerTask};
use tsm_core::spec::{EMOJI_SIDE, EncodePreset, OutputMode};
use tsm_core::tr;

use crate::av::{Cancel, Error, Frame, Graph, Pull, Result, Rotation, Source, q2d};
use crate::decor::Decorator;
use crate::ffi::{AV_PIX_FMT_GRAY8, TIME_BASE_Q};
use crate::reader::{Options, Reader};
use crate::stills::fit_within;

/// 裁切后的画面尺寸
pub fn content_size(task: &StickerTask) -> Size {
    let frame = task.info.size();
    task.crop.map_or(frame, |c| filter_graph::even_crop(c, frame).size())
}

/// 成品缩到 `max` 以内时，画面和成品各多大。不放大。带 `mosaic` 的按拼好的整张来算
pub fn preview_sizes(task: &StickerTask, max: Size) -> (Size, Size) {
    let source = content_size(task);
    if task.look.margin(BASE as i32) == 0 {
        let size = fit_within(source, max);
        return (size, size);
    }
    let full = match task.mosaic {
        Some((cols, rows)) => Size::new(cols * EMOJI_SIDE, rows * EMOJI_SIDE),
        None => encode_plan::layout(source, OutputMode::Sticker, false, task.look.margin(BASE as i32)).1,
    };
    let canvas = fit_within(full, max);
    (fit_inside(source, canvas, task.look.margin(canvas.w.max(canvas.h))), canvas)
}

/// 保持原片清晰度时，画面和成品各多大。都是偶数
pub fn full_sizes(task: &StickerTask) -> (Size, Size) {
    let even = |s: Size| Size::new((s.w & !1).max(2), (s.h & !1).max(2));
    let content = content_size(task);
    let margin = task.look.margin(BASE as i32);
    if margin == 0 {
        return (even(content), even(content));
    }
    let (small, canvas) = encode_plan::layout(content, OutputMode::Sticker, false, margin);
    let k = f64::from(content.w.max(content.h)) / f64::from(small.w.max(small.h));
    let grown = |v: i32| (f64::from(v) * k).ceil() as i32 + 1;
    (even(content), even(Size::new(grown(canvas.w), grown(canvas.h))))
}

/// 按任务的镜像、裁切、圆角和外观填好变换参数，画面缩放到 `scale`，放在 `canvas` 正中
pub fn spec_for(task: &StickerTask, scale: Size, canvas: Size, preset: EncodePreset, rgba: bool) -> Spec {
    Spec {
        mirror: task.mirror,
        crop: task.crop.map(|c| filter_graph::even_crop(c, task.info.size())),
        scale,
        preset,
        fps: 0.0,
        round_mask: task.crop_radius > 0.0,
        source_alpha: task.info.has_alpha,
        alpha_output: task.info.has_alpha || task.crop_radius > 0.0 || scale != canvas,
        canvas,
        decorated: !task.look.is_plain(),
        rgba_output: rgba,
    }
}

/// 依次给出片段里的每一帧：按 `fps` 一格一张，已经处理成 `spec` 的样子
#[allow(clippy::too_many_arguments)]
pub fn render_clip(
    task: &StickerTask,
    spec: &Spec,
    duration: f64,
    fps: f64,
    threads: i32,
    cancel: &Cancel,
    progress: &mut dyn FnMut(f32),
    each: &mut dyn FnMut(Frame) -> Result<()>,
) -> Result<()> {
    let unreadable = || Error::new(tr!("无法读取画面"), 0);
    let start = task.start();
    let mut reader = Reader::open(Path::new(&task.input_path), Options { threads, audio: false }, cancel)?;
    let mut renderer = Renderer::new(spec, task, reader.rotation, threads.min(4));
    let mut any = false;
    let mut drain = |renderer: &mut Renderer| -> Result<()> {
        while let Some((frame, _)) = renderer.pull()? {
            any = true;
            each(frame)?;
        }
        Ok(())
    };

    // 第 n 格显示 (n+0.5)/fps 之前开始的最后一帧，与 FFmpeg 的 fps 滤镜一致。
    // 先选帧再处理，用不到的画面不缩放
    let total = ((duration * fps - 1e-3).ceil() as usize).max(1);
    let mut slot = 0;
    reader.seek(start)?;
    let mut current = reader.next_frame()?.ok_or_else(unreadable)?;
    while slot < total {
        let following = reader.next_frame()?;
        let limit = following.as_ref().map_or(f64::INFINITY, |f| f.at - start);
        let ends = if following.is_none() { current.end - start } else { f64::INFINITY };
        while slot < total && (slot as f64 + 0.5) / fps <= limit {
            // 画面比片段短时不用最后一帧凑数，但至少留一张
            if slot > 0 && slot as f64 / fps >= ends {
                slot = total;
                break;
            }
            renderer.push(&current.frame, slot as f64 / fps)?;
            slot += 1;
            drain(&mut renderer)?;
        }
        progress(slot as f32 / total as f32);
        match following {
            Some(f) => current = f,
            None => break,
        }
    }
    renderer.finish()?;
    drain(&mut renderer)?;
    if any { Ok(()) } else { Err(unreadable()) }
}

pub struct Renderer {
    description: String,
    mask: Option<Frame>,
    threads: i32,
    graph: Option<(Graph, Frame)>,
    finish: Option<Finish>,
}

/// 滤镜之后的外观处理
struct Finish {
    decor: Decorator,
    /// 转成视频编码用的格式；输出 RGBA 时不用转
    convert: Option<Graph>,
    format: &'static str,
}

impl Finish {
    fn new(spec: &Spec, task: &StickerTask) -> Self {
        let format = match (spec.rgba_output, spec.alpha_output) {
            (true, _) => "",
            (false, true) => "yuva420p",
            (false, false) => "yuv420p",
        };
        Self { decor: Decorator::new(&task.look, spec.canvas), convert: None, format }
    }

    fn apply(&mut self, frame: &Frame) -> Result<Frame> {
        let mut done = self.decor.apply(frame);
        done.set_pts(0);
        if self.format.is_empty() {
            return Ok(done);
        }
        if self.convert.is_none() {
            let chain =
                format!("[in0]scale=out_color_matrix=bt709:out_range=tv:flags=accurate_rnd+full_chroma_int,format={}[out]", self.format);
            self.convert = Some(Graph::new(&chain, &[Source::Video { like: &done, time_base: TIME_BASE_Q }], 1)?);
        }
        let graph = self.convert.as_mut().unwrap();
        graph.push(0, Some(&done))?;
        let mut out = Frame::new();
        match graph.pull(&mut out)? {
            Pull::Got => Ok(out),
            _ => Err(Error::new(tr!("无法读取画面"), 0)),
        }
    }
}

impl Renderer {
    pub fn new(spec: &Spec, task: &StickerTask, rotation: Rotation, threads: i32) -> Self {
        let upright = rotation.filter();
        let head = if upright.is_empty() { "[in0]".to_owned() } else { format!("[in0]{upright},") };
        let description = filter_graph::build(spec).replacen("[0:v]", &head, 1).replacen("[1:v]", "[in1]", 1);
        let mask = spec.round_mask.then(|| {
            let mut f = Frame::from_packed(
                AV_PIX_FMT_GRAY8,
                spec.scale.w,
                spec.scale.h,
                1,
                &filter_graph::round_mask(spec.scale, task.crop_radius),
            );
            f.set_pts(0);
            f
        });
        let finish = spec.decorated.then(|| Finish::new(spec, task));
        Self { description, mask, threads, graph: None, finish }
    }

    /// 只摆正、缩放，输出 RGBA，给预览用
    pub fn preview(scale: Size, rotation: Rotation, threads: i32) -> Self {
        let upright = rotation.filter();
        let head = if upright.is_empty() { String::new() } else { format!("{upright},") };
        let description = format!("[in0]{head}scale={}:{}:flags=bilinear,format=rgba[out]", scale.w, scale.h);
        Self { description, mask: None, threads, graph: None, finish: None }
    }

    /// 送入一帧，`at` 为相对片段开头的秒数
    pub fn push(&mut self, frame: &Frame, at: f64) -> Result<()> {
        if self.graph.as_ref().is_none_or(|(_, like)| !like.same_layout(frame)) {
            let mut sources = vec![Source::Video { like: frame, time_base: TIME_BASE_Q }];
            if let Some(m) = &self.mask {
                sources.push(Source::Video { like: m, time_base: TIME_BASE_Q });
            }
            let mut graph = Graph::new(&self.description, &sources, self.threads)?;
            if let Some(m) = &self.mask {
                graph.push(1, Some(m))?;
                graph.push(1, None)?;
            }
            self.graph = Some((graph, frame.clone()));
        }
        let mut f = frame.clone();
        f.set_pts((at.max(0.0) * 1e6).round() as i64);
        self.graph.as_mut().unwrap().0.push(0, Some(&f))
    }

    /// 没有更多画面
    pub fn finish(&mut self) -> Result<()> {
        self.graph.as_mut().map_or(Ok(()), |(g, _)| g.push(0, None))
    }

    pub fn pull(&mut self) -> Result<Option<(Frame, f64)>> {
        let Some((graph, _)) = &mut self.graph else { return Ok(None) };
        let mut out = Frame::new();
        match graph.pull(&mut out)? {
            Pull::Got => {
                let at = out.pts() as f64 * q2d(graph.time_base());
                let out = match &mut self.finish {
                    Some(finish) => finish.apply(&out)?,
                    None => out,
                };
                Ok(Some((out, at)))
            }
            _ => Ok(None),
        }
    }

    /// 只处理一张画面
    pub fn once(mut self, frame: &Frame) -> Result<Frame> {
        self.push(frame, 0.0)?;
        self.finish()?;
        self.pull()?.map(|(f, _)| f).ok_or_else(|| Error::new(tr!("无法读取画面"), 0))
    }
}
