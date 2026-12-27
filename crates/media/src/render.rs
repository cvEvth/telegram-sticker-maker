//! 贴纸画面的变换：摆正、镜像、裁切、缩放、降噪、圆角。滤镜图在收到第一帧时按它的格式建立。

use tsm_core::filter_graph::{self, Spec};
use tsm_core::model::{Rect, Size, StickerTask};
use tsm_core::spec::EncodePreset;
use tsm_core::tr;

use crate::av::{Error, Frame, Graph, Pull, Result, Rotation, Source, q2d};
use crate::ffi::{AV_PIX_FMT_GRAY8, TIME_BASE_Q};

/// 裁切后的画面尺寸
pub fn content_size(task: &StickerTask) -> Size {
    let frame = task.info.size();
    task.crop.map_or(frame, |c| filter_graph::even_crop(c, frame).size())
}

/// 按任务的镜像、裁切、圆角填好变换参数，画面缩放到 `scale`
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
        rgba_output: rgba,
    }
}

/// 圆角遮罩。画面只是一大块圆角图形的一部分时，按整个图形来画，取自己那一块
fn mask_of(task: &StickerTask, scale: Size) -> Vec<u8> {
    let (Some(whole), Some(part)) = (task.rounded, task.crop) else {
        return filter_graph::round_mask(scale, task.crop_radius);
    };
    let (kx, ky) = (f64::from(scale.w) / f64::from(part.w), f64::from(scale.h) / f64::from(part.h));
    let to = |v: i32, k: f64| (f64::from(v) * k).round() as i32;
    let area = Rect::new(to(part.x - whole.x, kx), to(part.y - whole.y, ky), scale.w, scale.h);
    filter_graph::round_mask_part(Size::new(to(whole.w, kx), to(whole.h, ky)), task.crop_radius, area)
}

pub struct Renderer {
    description: String,
    mask: Option<Frame>,
    threads: i32,
    graph: Option<(Graph, Frame)>,
}

impl Renderer {
    pub fn new(spec: &Spec, task: &StickerTask, rotation: Rotation, threads: i32) -> Self {
        let upright = rotation.filter();
        let head = if upright.is_empty() { "[in0]".to_owned() } else { format!("[in0]{upright},") };
        let description = filter_graph::build(spec).replacen("[0:v]", &head, 1).replacen("[1:v]", "[in1]", 1);
        let mask = spec.round_mask.then(|| {
            let mut f = Frame::from_packed(AV_PIX_FMT_GRAY8, spec.scale.w, spec.scale.h, 1, &mask_of(task, spec.scale));
            f.set_pts(0);
            f
        });
        Self { description, mask, threads, graph: None }
    }

    /// 只摆正、缩放，输出 RGBA，给预览用
    pub fn preview(scale: Size, rotation: Rotation, threads: i32) -> Self {
        let upright = rotation.filter();
        let head = if upright.is_empty() { String::new() } else { format!("{upright},") };
        let description = format!("[in0]{head}scale={}:{}:flags=bilinear,format=rgba[out]", scale.w, scale.h);
        Self { description, mask: None, threads, graph: None }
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
