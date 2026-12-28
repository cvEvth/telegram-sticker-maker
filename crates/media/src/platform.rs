//! 按微信、QQ、WhatsApp 等平台的要求输出。
//!
//! 画面按最高帧率处理一次留着；体积超限时用二分法在一串从好到差的设置里找出装得下的最好的一档。

use std::path::Path;

use tsm_core::filter_graph::Spec;
use tsm_core::format::{fixed, format_fps, normalize_frame_rate};
use tsm_core::model::{Size, StickerTask};
use tsm_core::platforms::{Format, Target, Timing};
use tsm_core::spec::OutputMode;
use tsm_core::tr;

use crate::animation::{Apng, Gif, still_png};
use crate::av::{Cancel, Error, Result};
use crate::encoder::{Clip, Encoded, Progress, Request, check, commit, smallest_loss};
use crate::ffi::AV_PIX_FMT_RGBA;
use crate::palette::{Histogram, premultiply};
use crate::reader::{Options, Reader};
use crate::render::{Renderer, content_size, spec_for};
use crate::webp;

/// 一档设置
#[derive(Clone, Copy, Debug, PartialEq)]
struct Step {
    /// 帧数留几成
    frames: f64,
    /// 颜色数；0 = 真彩色
    colors: usize,
    /// 颜色变化不超过这么多时不更新
    tolerance: u8,
    /// WebP 质量
    quality: f32,
}

const fn colors(frames: f64, colors: usize, tolerance: u8) -> Step {
    Step { frames, colors, tolerance, quality: 0.0 }
}

const fn quality(frames: f64, quality: f32) -> Step {
    Step { frames, colors: 0, tolerance: 0, quality }
}

/// 从好到差，体积依次变小
const INDEXED: [Step; 13] = [
    colors(1.0, 256, 0),
    colors(1.0, 256, 5),
    colors(1.0, 256, 9),
    colors(0.75, 256, 9),
    colors(0.75, 128, 12),
    colors(0.6, 128, 12),
    colors(0.6, 96, 16),
    colors(0.5, 64, 18),
    colors(0.5, 48, 22),
    colors(0.4, 32, 26),
    colors(0.4, 24, 32),
    colors(0.3, 16, 36),
    colors(0.3, 8, 48),
];
const WEBP: [Step; 9] = [
    quality(1.0, 90.0),
    quality(1.0, 80.0),
    quality(1.0, 68.0),
    quality(0.75, 62.0),
    quality(0.75, 50.0),
    quality(0.6, 40.0),
    quality(0.5, 30.0),
    quality(0.4, 20.0),
    quality(0.3, 8.0),
];

/// 找出装得下的最好的一档；一档都不行时返回 None
fn best_step<T>(count: usize, mut attempt: impl FnMut(usize) -> Result<Option<T>>) -> Result<Option<(usize, T)>> {
    // 大多数贴纸第一档就行
    if let Some(done) = attempt(0)? {
        return Ok(Some((0, done)));
    }
    let (mut low, mut high, mut best) = (1, count, None);
    while low < high {
        let middle = (low + high) / 2;
        match attempt(middle)? {
            Some(done) => (best, high) = (Some((middle, done)), middle),
            None => low = middle + 1,
        }
    }
    Ok(best)
}

pub(crate) fn encode(request: &Request<'_>, target: &Target, cancel: &Cancel, progress: Progress<'_>) -> Result<Encoded> {
    if request.task.info.is_video {
        encode_motion(request, target, cancel, progress)
    } else {
        encode_still(request, target, cancel, progress)
    }
}

fn too_big(limit: u64) -> Error {
    Error::new(tr!("无法将体积压缩至 {limit}KB 以内", limit = limit / 1024), 0)
}

fn write(output: &Path, data: &[u8]) -> Result<u64> {
    commit(output, |part| std::fs::write(part, data).map_err(|_| Error::new(tr!("无法写入输出文件"), 0)))
}

fn rgba_spec(request: &Request<'_>, content: Size, canvas: Size) -> Spec {
    spec_for(request.task, content, canvas, request.preset, true)
}

// ------------------------------------------------------------------ 动图

fn encode_motion(request: &Request<'_>, target: &Target, cancel: &Cancel, progress: Progress<'_>) -> Result<Encoded> {
    let task: &StickerTask = request.task;
    let duration = task.effective_duration();
    let timing = target.timing(duration, normalize_frame_rate(task.info.fps)).map_err(|e| Error::new(e, 0))?;
    // 可以缩小的，画质降到底还超限就缩小画面重来
    let scales: &[f64] = if target.motion.can_shrink() { &[1.0, 0.75, 0.5] } else { &[1.0] };
    let rounds = scales.len() as f32;
    for (round, &scale) in scales.iter().enumerate() {
        let at = |f: f32| 0.03 + 0.92 * (round as f32 + f) / rounds;
        let (content, canvas) = target.motion.sizes(content_size(task), scale);
        let label = tr!("处理画面…");
        let spec = rgba_spec(request, content, canvas);
        let mut clip =
            Clip::prepare(task, &spec, AV_PIX_FMT_RGBA, duration, timing.frames as f64 / duration, request.threads, cancel, &mut |f| {
                progress(at(0.3 * f), &label)
            })?;
        let found = compress(&mut clip, canvas, target, &timing, cancel, &mut |f| progress(at(0.3 + 0.7 * f), &tr!("编码中…")))?;
        let Some((step, frames, data)) = found else { continue };
        progress(0.97, &tr!("写入文件…"));
        let size = write(request.output, &data)?;
        let fps = frames as f64 / timing.seconds;
        let detail = match (step.colors, target.format) {
            (_, Format::Webp) => format!("q{}", step.quality),
            (0, _) => tr!("无损"),
            (n, _) => tr!("{n} 色", n = n),
        };
        let rate = if frames < timing.frames { format!("{}→{}", format_fps(timing.fps()), format_fps(fps)) } else { format_fps(fps) };
        let summary = format!("{}s {}x{} {rate}fps | {detail}", fixed(timing.seconds, 1), canvas.w, canvas.h);
        return Ok(Encoded { size, canvas, fps, summary });
    }
    Err(too_big(target.motion_limit))
}

/// 返回所用的设置、帧数和文件内容
fn compress(
    clip: &mut Clip,
    canvas: Size,
    target: &Target,
    timing: &Timing,
    cancel: &Cancel,
    progress: &mut dyn FnMut(f32),
) -> Result<Option<(Step, usize, Vec<u8>)>> {
    let steps: Vec<Step> = match target.format {
        Format::Webp => WEBP.into(),
        Format::Gif => INDEXED.into(),
        Format::Apng => std::iter::once(colors(1.0, 0, 0)).chain(INDEXED).collect(),
    };
    let mut histogram: Option<Histogram> = None;
    // 二分法最多试这么多次
    let most = (steps.len() as f32).log2().ceil() + 1.0;
    let mut tries = 0.0;
    let found = best_step(steps.len(), |i| {
        let step = steps[i];
        let count = target.fewer_frames(timing, step.frames);
        if step.colors > 0 && histogram.is_none() {
            let mut h = Histogram::default();
            clip.each(|_, f| {
                check(cancel)?;
                h.add(&premultiply(&f.packed(4), target.format == Format::Gif));
                Ok(())
            })?;
            histogram = Some(h);
        }
        let palette = || histogram.as_ref().filter(|_| step.colors > 0).map(|h| h.palette(step.colors));
        let mut report = |f: f32| progress(((tries + f) / most).min(1.0));
        let data = match target.format {
            Format::Gif => {
                let mut out = Gif::new(canvas, palette().unwrap(), step.tolerance);
                // GIF 的时间单位是百分之一秒
                let hundredths = |n: usize| (timing.seconds * 100.0 * n as f64 / count as f64).round() as u32;
                sample(clip, count, cancel, &mut report, |n, rgba| {
                    out.add(premultiply(rgba, true), hundredths(n + 1).max(2 * (n as u32 + 1)));
                    Ok(())
                })?;
                out.finish()?
            }
            Format::Apng => {
                // 整数秒的要一帧不差，以帧数作分母；其余以毫秒计
                let exact = target.whole_seconds;
                let clock = if exact { count as u16 } else { 1000 };
                let mut out = Apng::new(canvas, palette(), step.tolerance, clock, !exact);
                sample(clip, count, cancel, &mut report, |n, rgba| {
                    let end = timing.seconds * (n + 1) as f64;
                    let until = if exact { end } else { end * 1000.0 / count as f64 };
                    out.add(&premultiply(rgba, false), until.round() as u32);
                    Ok(())
                })?;
                out.finish(timing.plays)?
            }
            Format::Webp => {
                let mut out = webp::AnimationEncoder::new(canvas, step.quality)?;
                let millis = |n: usize| (timing.seconds * 1000.0 * n as f64 / count as f64).round() as i32;
                sample(clip, count, cancel, &mut report, |n, rgba| out.add(rgba, millis(n)))?;
                out.finish(millis(count))?
            }
        };
        tries += 1.0;
        Ok((data.len() as u64 <= target.motion_limit).then_some((count, data)))
    })?;
    Ok(found.map(|(i, (count, data))| (steps[i], count, data)))
}

/// 从处理好的画面里均匀取 `count` 帧
fn sample(
    clip: &mut Clip,
    count: usize,
    cancel: &Cancel,
    progress: &mut dyn FnMut(f32),
    mut each: impl FnMut(usize, &[u8]) -> Result<()>,
) -> Result<()> {
    let have = clip.count();
    let mut next = 0;
    clip.each(|i, frame| {
        check(cancel)?;
        let source_of = |n: usize| ((n as f64 + 0.5) * have as f64 / count as f64) as usize;
        if next >= count || source_of(next).min(have - 1) != i {
            return Ok(());
        }
        let rgba = frame.packed(4);
        while next < count && source_of(next).min(have - 1) == i {
            each(next, &rgba)?;
            next += 1;
        }
        progress(next as f32 / count as f32);
        Ok(())
    })
}

// ------------------------------------------------------------------ 静态图

fn encode_still(request: &Request<'_>, target: &Target, cancel: &Cancel, progress: Progress<'_>) -> Result<Encoded> {
    let task = request.task;
    let scales: &[f64] = if target.still.can_shrink() { &[1.0, 0.75, 0.5] } else { &[1.0] };
    progress(0.05, &tr!("处理画面…"));
    let mut reader = Reader::open(Path::new(&task.input_path), Options::default(), cancel)?;
    let shot = reader.next_frame()?.ok_or_else(|| Error::new(tr!("无法读取画面"), 0))?;
    for (i, &scale) in scales.iter().enumerate() {
        progress(0.3 + 0.2 * i as f32, &tr!("压缩图片…"));
        let (content, canvas) = target.still.sizes(content_size(task), scale);
        let spec = rgba_spec(request, content, canvas);
        let image = Renderer::new(&spec, task, reader.rotation, 0).once(&shot.frame)?.packed(4);
        check(cancel)?;
        let done = if target.format == Format::Webp {
            smallest_loss(target.still_limit as usize, |mode| {
                check(cancel)?;
                webp::encode(&image, canvas.w, canvas.h, mode)
            })?
        } else if request.mode == OutputMode::Gif {
            let pixels = premultiply(&image, true);
            let mut histogram = Histogram::default();
            histogram.add(&pixels);
            let palette = histogram.palette(256);
            let n = palette.colors.len();
            let mut out = Gif::new(canvas, palette, 0);
            out.add(pixels, 0);
            Some((out.finish()?, tr!("{n} 色", n = n)))
        } else {
            Some((still_png(&image, canvas)?, tr!("无损")))
        };
        let Some((data, summary)) = done.filter(|(d, _)| d.len() as u64 <= target.still_limit) else { continue };
        check(cancel)?;
        progress(0.97, &tr!("写入文件…"));
        let size = write(request.output, &data)?;
        return Ok(Encoded { size, canvas, fps: 0.0, summary });
    }
    Err(Error::new(tr!("无法将静态图片压缩至 {limit}KB 以内", limit = target.still_limit / 1024), 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_best_step_that_fits() {
        for fits in 0..=13 {
            let mut tried = Vec::new();
            let found = best_step(13, |i| {
                tried.push(i);
                Ok((i >= fits).then_some(i))
            })
            .unwrap();
            assert_eq!(found, (fits < 13).then_some((fits, fits)));
            assert!(tried.len() <= 5, "{tried:?}");
        }
    }

    #[test]
    fn steps_only_get_smaller() {
        for steps in [&INDEXED[..], &WEBP[..]] {
            for w in steps.windows(2) {
                assert!(w[1].frames <= w[0].frames && w[1].colors <= w[0].colors);
                assert!(w[1].tolerance >= w[0].tolerance && w[1].quality <= w[0].quality);
            }
        }
    }
}
