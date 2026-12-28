//! 把一个任务转换为贴纸文件。
//!
//! 画面只解码、裁切、缩放一次，结果留在内存里；两遍编码和超限重试都直接用它。
//! 重试只改码率时，第一遍的统计也可以继续用。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use tsm_core::encode_plan::{self, Plan, RetryState, Verdict};
use tsm_core::filter_graph::Spec;
use tsm_core::format::normalize_frame_rate;
use tsm_core::model::{Size, StickerTask};
use tsm_core::spec::{self, EncodePreset, OutputMode, Priority};
use tsm_core::{tr, webm_duration};

use crate::av::{self, Cancel, EncoderSpec, Error, Frame, Output, Packet, Pass, Pull, Result, VideoEncoder};
use crate::ffi::*;
use crate::reader::{Options, Reader};
use crate::render::{Renderer, content_size, render_clip, spec_for};
use crate::sheet::{Sheet, Tile};
use crate::webp;

pub struct Request<'a> {
    pub task: &'a StickerTask,
    pub mode: OutputMode,
    pub preset: EncodePreset,
    pub priority: Priority,
    /// 成功时写到这里；失败或取消时不会留下文件
    pub output: &'a Path,
    /// 这个任务可以用的线程数
    pub threads: i32,
    /// 只要表情拼图里的一块；这时 `task` 是整张
    pub tile: Option<Tile<'a>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Encoded {
    pub size: u64,
    /// 成品画面尺寸
    pub canvas: Size,
    /// 静态图为 0
    pub fps: f64,
    /// "5.2s 512x288 24fps | …" 或 "无损"
    pub summary: String,
}

/// 进度 0~1 与说明
pub type Progress<'a> = &'a mut dyn FnMut(f32, &str);

const MOTION_SAMPLES: usize = 16;
const MOTION_SIDE: i32 = 64;
/// 单个任务留在内存里的画面上限，再多就写临时文件
const MEMORY_LIMIT: usize = 160 << 20;

/// 同步执行，只在工作线程调用
pub fn encode(request: &Request<'_>, cancel: &Cancel, progress: Progress<'_>) -> Result<Encoded> {
    if !Path::new(&request.task.input_path).is_file() {
        return Err(Error::new(tr!("原文件不存在"), 0));
    }
    if let Some(target) = request.mode.target() {
        return crate::platform::encode(request, &target, cancel, progress);
    }
    if request.task.info.is_video { encode_video(request, cancel, progress) } else { encode_still(request, cancel, progress) }
}

pub(crate) fn check(cancel: &Cancel) -> Result<()> {
    if cancel.load(Ordering::Relaxed) { Err(Error::cancelled()) } else { Ok(()) }
}

/// 写到旁边的临时文件再改名，中途失败不会留下半个文件
pub(crate) fn commit(output: &Path, write: impl FnOnce(&Path) -> Result<()>) -> Result<u64> {
    let part = output.with_extension("part");
    let result = write(&part).and_then(|()| {
        std::fs::rename(&part, output).map_err(|_| Error::new(tr!("无法写入输出文件"), 0))?;
        Ok(std::fs::metadata(output).map(|m| m.len()).unwrap_or(0))
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

// ------------------------------------------------------------------ 视频

/// 定下编码参数；`source` 是裁切后的画面尺寸
pub(crate) fn plan_for(
    task: &StickerTask,
    source: Size,
    mode: OutputMode,
    (preset, priority): (EncodePreset, Priority),
    threads: i32,
    cancel: &Cancel,
) -> Result<Plan> {
    let duration = task.effective_duration();
    let motion = if duration > encode_plan::SHORT_CLIP_SECONDS { measure_motion(task, threads, cancel)? } else { None };
    Ok(encode_plan::plan(&encode_plan::Input {
        source,
        source_fps: normalize_frame_rate(task.info.fps),
        duration,
        mode,
        preset,
        priority,
        motion,
    }))
}

/// 拼图共用的画面；还没有就现在准备
fn sheet_of(request: &Request<'_>, tile: &Tile<'_>, cancel: &Cancel, progress: Progress<'_>) -> Result<Arc<Sheet>> {
    // 其他块都在等这一份，多用些线程
    let threads = (request.threads * 2).min(8);
    let label = tr!("处理画面…");
    let sheet = tile.shared.get(|| {
        Sheet::prepare(request.task, tile, (request.preset, request.priority), threads, cancel, &mut |f| progress(0.05 + 0.27 * f, &label))
    })?;
    check(cancel)?;
    Ok(sheet)
}

fn encode_video(request: &Request<'_>, cancel: &Cancel, progress: Progress<'_>) -> Result<Encoded> {
    let task = request.task;
    let duration = task.effective_duration();
    let sheet = request.tile.as_ref().map(|t| Ok((sheet_of(request, t, cancel, progress)?, t.index))).transpose()?;
    let plan = match sheet.as_ref().and_then(|(s, _)| s.plan.clone()) {
        Some(plan) => plan,
        None => {
            if duration > encode_plan::SHORT_CLIP_SECONDS {
                progress(0.02, &tr!("分析画面运动…"));
            }
            plan_for(task, content_size(task), request.mode, (request.preset, request.priority), request.threads, cancel)?
        }
    };
    let mut state = RetryState { fps: plan.fps, bitrate_kbps: plan.bitrate_kbps, ..Default::default() };

    let mut clip: Option<Clip> = None;
    let mut stats: Option<String> = None;
    let mut best: Option<Vec<Coded>> = None;
    let mut best_fps = plan.fps;
    let mut note = String::new();
    let mut from = 0.05;
    let (width, height) = (plan.canvas.w, plan.canvas.h);

    loop {
        // 帧率变了才需要重新处理画面
        if clip.as_ref().is_none_or(|c| (c.fps - state.fps).abs() > 1e-6) {
            let label = join(&note, &tr!("处理画面…"));
            let to = from + (0.95 - from) * 0.3;
            clip = Some(match &sheet {
                Some((sheet, index)) => Clip::of_tile(sheet, *index, plan.canvas, state.fps),
                None => {
                    let spec = spec_for(request.task, plan.content, plan.canvas, plan_preset(&plan), false);
                    let format = if spec.alpha_output { AV_PIX_FMT_YUVA420P } else { AV_PIX_FMT_YUV420P };
                    let mut report = |f| progress(from + (to - from) * f, &label);
                    Clip::prepare(request.task, &spec, format, plan.duration, state.fps, request.threads, cancel, &mut report)?
                }
            });
            stats = None;
            from = to;
        }
        let source = clip.as_mut().unwrap();

        if plan.two_pass && stats.is_none() {
            let label = join(&note, &tr!("第一遍分析…"));
            let to = from + (0.95 - from) * 0.15;
            let mut text = String::new();
            let encoder = open_encoder(&plan, source, &state, request.threads, Pass::First)?;
            run_encoder(encoder, source, Some(&mut text), cancel, &mut |f| progress(from + (to - from) * f, &label))?;
            stats = Some(text);
            from = to;
        }
        let label = join(&note, &if plan.two_pass { tr!("第二遍编码…") } else { tr!("编码中…") });
        let to = from + (0.96 - from) * 0.8;
        let pass = stats.clone().map_or(Pass::Single, Pass::Second);
        let encoder = open_encoder(&plan, source, &state, request.threads, pass)?;
        let coded = run_encoder(encoder, source, None, cancel, &mut |f| progress(from + (to - from) * f, &label))?;
        from = to;

        // 体积用真正的文件来算，封装开销也在内
        let size = mux(&plan, source, &state, request.threads, &coded, request.output)?;
        if size == 0 {
            return Err(Error::new(tr!("编码失败: 输出文件为空"), 0));
        }
        if size <= plan.limit_bytes {
            best = Some(coded);
            best_fps = state.fps;
        } else if state.raised && best.is_some() {
            break; // 上调码率后超限：退回上一次合格的结果
        }
        let decision = encode_plan::evaluate(&plan, &mut state, size);
        match decision.verdict {
            Verdict::Accept => break,
            Verdict::Retry => note = decision.note,
            Verdict::Fail if best.is_some() => break,
            Verdict::Fail => {
                let _ = std::fs::remove_file(request.output);
                return Err(Error::new(decision.note, 0));
            }
        }
        if let Err(e) = check(cancel) {
            let _ = std::fs::remove_file(request.output);
            return Err(e);
        }
    }

    let (Some(coded), Some(source)) = (best, clip.as_mut()) else {
        let _ = std::fs::remove_file(request.output);
        return Err(Error::new(tr!("无法将体积压缩至 {limit}KB 以内", limit = plan.limit_bytes / 1024), 0));
    };
    progress(0.97, &tr!("写入文件…"));
    source.fps = best_fps;
    let size = mux(&plan, source, &state, request.threads, &coded, request.output)?;
    // 3 秒破限：保留全部帧，只把文件头时长改写为 2.99 秒
    if duration > spec::OFFICIAL_MAX_DURATION
        && let Err(e) = webm_duration::write(request.output, spec::PATCHED_DURATION)
    {
        let _ = std::fs::remove_file(request.output);
        return Err(Error::new(tr!("改写时长失败: {reason}", reason = e), 0));
    }
    Ok(Encoded { size, canvas: Size::new(width, height), fps: best_fps, summary: plan.summary() })
}

fn join(note: &str, text: &str) -> String {
    if note.is_empty() { text.to_owned() } else { format!("{note} {text}") }
}

/// 处理好的画面，按目标帧率一格一张
pub(crate) struct Clip {
    frames: Vec<Frame>,
    spill: Option<File>,
    /// 属于拼图时：共用的画面、第几块、用哪几帧
    tile: Option<(Arc<Sheet>, usize, Vec<usize>)>,
    count: usize,
    fps: f64,
    size: Size,
    format: AVPixelFormat,
    frame_bytes: usize,
}

impl Clip {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        task: &StickerTask,
        spec: &Spec,
        format: AVPixelFormat,
        duration: f64,
        fps: f64,
        threads: i32,
        cancel: &Cancel,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Self> {
        let mut clip = Self { frames: Vec::new(), spill: None, tile: None, count: 0, fps, size: spec.canvas, format, frame_bytes: 0 };
        render_clip(task, spec, duration, fps, threads, cancel, progress, &mut |f| clip.add(f))?;
        Ok(clip)
    }

    pub(crate) fn count(&self) -> usize {
        self.count
    }

    /// 拼图里的一块，画面在 `sheet` 里
    fn of_tile(sheet: &Arc<Sheet>, index: usize, size: Size, fps: f64) -> Self {
        let order = sheet.frames_at(fps);
        let (count, format) = (order.len(), sheet.format_of(index));
        Self { frames: Vec::new(), spill: None, tile: Some((sheet.clone(), index, order)), count, fps, size, format, frame_bytes: 0 }
    }

    fn add(&mut self, frame: Frame) -> Result<()> {
        if self.frame_bytes == 0 {
            self.frame_bytes = frame.bytes();
        }
        self.count += 1;
        if self.spill.is_none() && (self.frames.len() + 1) * self.frame_bytes <= MEMORY_LIMIT {
            self.frames.push(frame);
            return Ok(());
        }
        let disk = |e: std::io::Error| Error::new(tr!("无法写入临时文件: {reason}", reason = e), 0);
        if self.spill.is_none() {
            self.spill = Some(tempfile::tempfile().map_err(disk)?);
        }
        let mut raw = Vec::new();
        frame.write_raw(&mut raw);
        self.spill.as_mut().unwrap().write_all(&raw).map_err(disk)
    }

    /// 从头依次给出每一帧
    pub(crate) fn each(&mut self, mut f: impl FnMut(usize, &Frame) -> Result<()>) -> Result<()> {
        if let Some((sheet, index, order)) = &self.tile {
            let mut raw = Vec::new();
            for (i, &at) in order.iter().enumerate() {
                sheet.read(*index, at, &mut raw)?;
                f(i, &Frame::read_raw(self.format, self.size.w, self.size.h, &raw))?;
            }
        }
        for (i, frame) in self.frames.iter().enumerate() {
            f(i, frame)?;
        }
        if let Some(file) = &mut self.spill {
            let disk = |e: std::io::Error| Error::new(tr!("无法读取临时文件: {reason}", reason = e), 0);
            file.seek(SeekFrom::Start(0)).map_err(disk)?;
            let mut raw = vec![0; self.frame_bytes];
            for i in self.frames.len()..self.count {
                file.read_exact(&mut raw).map_err(disk)?;
                f(i, &Frame::read_raw(self.format, self.size.w, self.size.h, &raw))?;
            }
        }
        Ok(())
    }
}

pub(crate) fn plan_preset(plan: &Plan) -> EncodePreset {
    if plan.two_pass { EncodePreset::Quality } else { EncodePreset::Fast }
}

fn rational(fps: f64) -> AVRational {
    // 24000/1001 之类的帧率保留三位小数已足够准确
    let mut r = AVRational { num: (fps * 1000.0).round().max(1.0) as i32, den: 1000 };
    while r.den > 1 && r.num % 10 == 0 {
        r.num /= 10;
        r.den /= 10;
    }
    r
}

fn open_encoder(plan: &Plan, clip: &Clip, state: &RetryState, threads: i32, pass: Pass) -> Result<VideoEncoder> {
    // 第二遍 2 与 1 画质几乎一样（SSIM 差 0.002），速度快四成
    let speed = match pass {
        Pass::First => 4,
        Pass::Second(_) => 2,
        Pass::Single => 3,
    };
    let mut options = vec![
        ("deadline", "good".to_owned()),
        ("cpu-used", speed.to_string()),
        ("row-mt", "1".to_owned()),
        ("tile-columns", "1".to_owned()),
        ("auto-alt-ref", "1".to_owned()),
        ("lag-in-frames", "25".to_owned()),
    ];
    if plan.constant_quality {
        options.push(("crf", plan.crf.to_string()));
    }
    VideoEncoder::new(EncoderSpec {
        codec: c"libvpx-vp9",
        format: clip.format,
        width: clip.size.w,
        height: clip.size.h,
        fps: rational(clip.fps),
        bitrate: i64::from(state.bitrate_kbps) * 1000,
        // 只在开头放一个关键帧
        gop: clip.count as i32 + 1,
        // 画面这么小，分给多个线程反而更慢
        threads: if clip.size.w <= 128 { 1 } else { threads.clamp(1, 8) },
        options,
        pass,
    })
}

/// 编码后的一个包
type Coded = Packet;

fn run_encoder(
    mut encoder: VideoEncoder,
    clip: &mut Clip,
    mut stats: Option<&mut String>,
    cancel: &Cancel,
    progress: &mut dyn FnMut(f32),
) -> Result<Vec<Coded>> {
    let mut packets = Vec::new();
    let mut drain = |encoder: &mut VideoEncoder| -> Result<()> {
        loop {
            let mut packet = Packet::default();
            let pull = encoder.receive(&mut packet)?;
            if let Some(s) = stats.as_deref_mut() {
                encoder.take_stats(s);
            }
            match pull {
                Pull::Got => packets.push(packet),
                _ => return Ok(()),
            }
        }
    };
    let count = clip.count as f32;
    clip.each(|i, frame| {
        check(cancel)?;
        let mut f = frame.clone();
        f.set_pts(i as i64);
        f.clear_picture_type();
        encoder.send(Some(&f))?;
        drain(&mut encoder)?;
        progress((i + 1) as f32 / count);
        Ok(())
    })?;
    encoder.send(None)?;
    drain(&mut encoder)?;
    Ok(packets)
}

/// 封装为 WebM，返回文件大小
fn mux(plan: &Plan, clip: &Clip, state: &RetryState, threads: i32, packets: &[Coded], output: &Path) -> Result<u64> {
    let fps = rational(clip.fps);
    let time_base = AVRational { num: fps.den, den: fps.num };
    // 封装器只需要编码参数，另开一个不编码的实例最省事
    let encoder = open_encoder(plan, clip, state, threads, Pass::Single)?;
    commit(output, |part| {
        let mut out = Output::create(part, Some(c"webm"))?;
        let stream = out.add_encoded(&encoder)?;
        if clip.format == AV_PIX_FMT_YUVA420P {
            out.set_stream_tag(stream, "alpha_mode", "1");
        }
        out.start()?;
        for p in packets {
            out.write(&mut p.clone(), stream, time_base, 0)?;
        }
        out.finish()
    })
}

/// 片段的运动量：均匀抽 16 帧缩小成灰度图，返回相邻帧平均亮度差（0~1）
fn measure_motion(task: &StickerTask, threads: i32, cancel: &Cancel) -> Result<Option<f64>> {
    let (start, duration) = (task.start(), task.effective_duration());
    let mut reader = Reader::open(Path::new(&task.input_path), Options { threads, audio: false }, cancel)?;
    reader.seek(start)?;
    let mut graph: Option<av::Graph> = None;
    let mut shots: Vec<Vec<u8>> = Vec::new();
    while shots.len() < MOTION_SAMPLES {
        let Some(f) = reader.next_frame()? else { break };
        if f.at - start >= duration {
            break;
        }
        if f.end - start <= shots.len() as f64 * duration / MOTION_SAMPLES as f64 {
            continue;
        }
        if graph.is_none() {
            let chain = format!("[in0]scale={MOTION_SIDE}:{MOTION_SIDE}:flags=area,format=gray[out]");
            graph = Some(av::Graph::new(&chain, &[av::Source::Video { like: &f.frame, time_base: TIME_BASE_Q }], 1)?);
        }
        let g = graph.as_mut().unwrap();
        g.push(0, Some(&f.frame))?;
        let mut small = Frame::new();
        if g.pull(&mut small)? == Pull::Got {
            shots.push(small.packed(1));
        }
    }
    if shots.len() < 2 {
        return Ok(None);
    }
    let total: f64 = shots
        .windows(2)
        .map(|w| w[0].iter().zip(&w[1]).map(|(a, b)| f64::from(a.abs_diff(*b))).sum::<f64>() / w[0].len() as f64 / 255.0)
        .sum();
    Ok(Some(total / (shots.len() - 1) as f64))
}

// ------------------------------------------------------------------ 静态图

fn encode_still(request: &Request<'_>, cancel: &Cancel, progress: Progress<'_>) -> Result<Encoded> {
    let task = request.task;
    let limit = encode_plan::static_limit_bytes(request.mode) as usize;

    progress(0.05, &tr!("处理画面…"));
    let (canvas, image) = if let Some(tile) = &request.tile {
        let mut raw = Vec::new();
        sheet_of(request, tile, cancel, progress)?.read(tile.index, 0, &mut raw)?;
        (Size::new(spec::EMOJI_SIDE, spec::EMOJI_SIDE), raw)
    } else {
        let content = encode_plan::static_content_size(content_size(task), request.mode);
        let canvas = encode_plan::canvas_size(content, request.mode);
        let mut reader = Reader::open(Path::new(&task.input_path), Options::default(), cancel)?;
        let shot = reader.next_frame()?.ok_or_else(|| Error::new(tr!("无法读取画面"), 0))?;
        let spec = spec_for(task, content, canvas, request.preset, true);
        (canvas, Renderer::new(&spec, task, reader.rotation, 0).once(&shot.frame)?.packed(4))
    };

    progress(0.3, &tr!("压缩图片…"));
    let (data, summary) = smallest_loss(limit, |mode| {
        check(cancel)?;
        webp::encode(&image, canvas.w, canvas.h, mode)
    })?
    .ok_or_else(|| Error::new(tr!("无法将静态图片压缩至 {limit}KB 以内", limit = limit / 1024), 0))?;
    check(cancel)?;
    progress(0.97, &tr!("写入文件…"));
    let size = commit(request.output, |part| std::fs::write(part, &data).map_err(|_| Error::new(tr!("无法写入输出文件"), 0)))?;
    Ok(Encoded { size, canvas, fps: 0.0, summary })
}

/// 找出装得下的最好画质：先试无损，不行再用二分法找最高的有损质量
pub(crate) fn smallest_loss(limit: usize, mut encode: impl FnMut(webp::Mode) -> Result<Vec<u8>>) -> Result<Option<(Vec<u8>, String)>> {
    // 快速无损与极限无损的画面完全一样，只差体积；差得远时没必要花几秒去压
    let quick = encode(webp::Mode::Lossless { effort: 2 })?;
    if quick.len() <= limit {
        return Ok(Some((quick, tr!("无损"))));
    }
    if quick.len() <= limit + limit / 6 {
        let tight = encode(webp::Mode::Lossless { effort: 6 })?;
        if tight.len() <= limit {
            return Ok(Some((tight, tr!("无损"))));
        }
    }
    if quick.len() <= limit * 2 {
        let near = encode(webp::Mode::NearLossless { level: 60 })?;
        if near.len() <= limit {
            return Ok(Some((near, tr!("近无损"))));
        }
    }
    let (mut low, mut high) = (40, 100);
    let mut best = None;
    while low <= high {
        let quality = (low + high) / 2;
        let data = encode(webp::Mode::Lossy { quality: quality as f32 })?;
        if data.len() <= limit {
            best = Some((data, tr!("有损 q{q}", q = quality)));
            low = quality + 1;
        } else {
            high = quality - 1;
        }
    }
    Ok(best)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_rate_as_fraction() {
        let r = |f| (rational(f).num, rational(f).den);
        assert_eq!(r(30.0), (30, 1));
        assert_eq!(r(23.976), (23976, 1000));
        assert_eq!(r(12.5), (125, 10));
    }

    #[test]
    fn still_prefers_lossless_then_highest_quality() {
        // 假编码器：无损 900，近无损 700，有损 = 质量 × 5
        let mut calls = Vec::new();
        let mut fake = |mode| {
            calls.push(mode);
            Ok(vec![
                0;
                match mode {
                    webp::Mode::Lossless { effort } =>
                        if effort >= 6 {
                            850
                        } else {
                            900
                        },
                    webp::Mode::NearLossless { .. } => 700,
                    webp::Mode::Lossy { quality } => quality as usize * 5,
                }
            ])
        };
        assert_eq!(smallest_loss(900, &mut fake).unwrap().unwrap().0.len(), 900);
        assert_eq!(smallest_loss(860, &mut fake).unwrap().unwrap().0.len(), 850);
        assert_eq!(smallest_loss(720, &mut fake).unwrap().unwrap().0.len(), 700);
        assert_eq!(smallest_loss(433, &mut fake).unwrap().unwrap().0.len(), 430);
        assert!(smallest_loss(100, &mut fake).unwrap().is_none());
    }
}
