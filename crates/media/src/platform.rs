//! 按微信、QQ、WhatsApp 等平台的要求输出。
//!
//! 画面按最高帧率处理一次留着。装不下时先看保留全部的帧画质能到多少，低于 [`Priority::least_quality`]
//! 就减帧再试；定下帧数后，把画质提到刚好装满。选“自动”时再和多几帧、少几帧的比一比（[`crate::judge`]）。

use std::io::Write;
use std::path::Path;

use tsm_core::filter_graph::Spec;
use tsm_core::format::{fixed, format_fps, normalize_frame_rate};
use tsm_core::model::{Size, StickerTask};
use tsm_core::platforms::{Format, Stage, Target, Timing};
use tsm_core::spec::{OutputMode, Priority};
use tsm_core::tr;

use crate::animation::{Apng, Gif, Loss, still_png};
use crate::av::{Cancel, Error, Result};
use crate::encoder::{Clip, Encoded, Progress, Request, check, commit, smallest_loss};
use crate::ffi::AV_PIX_FMT_RGBA;
use crate::judge;
use crate::palette::{Histogram, premultiply};
use crate::reader::{Options, Reader};
use crate::render::{Renderer, content_size, spec_for};
use crate::timeline::{Kept, Timeline};
use crate::webp;

/// 画质 0~1 对应的压缩设置
#[derive(Clone, Copy, Debug, PartialEq)]
struct Setting {
    /// 颜色数；0 = 真彩色
    colors: usize,
    loss: Loss,
    /// WebP 质量
    webp: f32,
}

/// 这些组合是在实拍视频上逐一比较画面挑出来的：颜色和误差一起慢慢降，比只降一样干净
fn setting(quality: f64, format: Format) -> Setting {
    // 从画质 0 到 1，每 0.2 一档：颜色数、不更新的误差、换颜色的误差
    const GIF: [[f64; 3]; 6] =
        [[24.0, 18.0, 28.0], [56.0, 13.0, 18.0], [110.0, 10.0, 14.0], [200.0, 7.0, 10.0], [256.0, 4.0, 6.0], [256.0, 1.0, 0.0]];
    const APNG: [[f64; 3]; 6] =
        [[24.0, 18.0, 20.0], [64.0, 14.0, 15.0], [128.0, 12.0, 12.0], [256.0, 9.0, 10.0], [256.0, 5.0, 5.0], [256.0, 1.0, 0.0]];
    const WEBP: [f64; 6] = [6.0, 28.0, 48.0, 65.0, 80.0, 92.0];
    let at = quality.clamp(0.0, 1.0) * 5.0;
    let i = (at as usize).min(4);
    let between = |low: f64, high: f64| low + (high - low) * (at - i as f64);
    let table = if format == Format::Gif { GIF } else { APNG };
    let [colors, hold, swap] = std::array::from_fn(|n| between(table[i][n], table[i + 1][n]));
    // 真彩色比 256 色大得多，只有满分时用
    let colors = if format == Format::Apng && quality >= 1.0 { 0.0 } else { colors };
    let loss = if colors > 0.0 { Loss { hold: hold.round() as u8, swap: swap.round() as u8 } } else { Loss::default() };
    Setting { colors: colors as usize, loss, webp: between(WEBP[i], WEBP[i + 1]) as f32 }
}

/// 找出装得下的最高画质，不低于 `least`。`first`：已经知道这个画质装不下，以及那时有多大。
/// 连最低的画质都装不下时，返回那时的体积
fn best_quality(
    limit: u64,
    least: f64,
    first: Option<(f64, u64)>,
    mut attempt: impl FnMut(f64) -> Result<Vec<u8>>,
) -> Result<std::result::Result<(f64, Vec<u8>), u64>> {
    let goal = (limit as f64 * 0.985).ln();
    let ln = |size: usize| (size as f64).max(1.0).ln();
    let mut high = first.map(|(q, size)| (q, ln(size as usize)));
    let data = attempt(least)?;
    if data.len() as u64 > limit {
        return Ok(Err(data.len() as u64));
    }
    let mut low = (least, ln(data.len()));
    let mut best = (least, data);
    let (mut fits, mut misses) = (0, 0);
    for _ in 0..5 {
        if low.0 > 0.985 || low.1 > goal - 0.03 {
            break;
        }
        // 体积的对数与画质大致成直线；一直偏在同一边时迈大一点，免得试完次数还停在最差的一档
        let slope = high.map_or(2.6, |(q, size)| (size - low.1) / (q - low.0));
        let most = high.map_or(1.0, |(q, _)| q - 0.01);
        let guess = (low.0 + (goal - low.1) / slope.max(0.2)).clamp(low.0 + 0.01, 1.0).min(most);
        let guess = match (fits, misses) {
            (2.., _) if high.is_some() => (guess + most) / 2.0,
            (_, 1) => guess.min(most - (most - low.0) / 4.0),
            (_, 2..) => (guess + low.0) / 2.0,
            _ => guess,
        };
        if guess < low.0 + 0.009 {
            break;
        }
        let data = attempt(guess)?;
        if data.len() as u64 <= limit {
            low = (guess, ln(data.len()));
            best = (guess, data);
            (fits, misses) = (fits + 1, 0);
        } else {
            high = Some((guess, ln(data.len())));
            (fits, misses) = (0, misses + 1);
        }
    }
    Ok(Ok(best))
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

/// 处理好的画面占这么多就隔帧取
const MOST_BYTES: usize = 1 << 30;

fn encode_motion(request: &Request<'_>, target: &Target, cancel: &Cancel, progress: Progress<'_>) -> Result<Encoded> {
    let task: &StickerTask = request.task;
    let duration = task.effective_duration();
    let source_fps = normalize_frame_rate(task.info.fps);
    let mut timing = target.timing(duration, source_fps).map_err(|e| Error::new(e, 0))?;
    // 尺寸不固定的，与其糊成一片不如缩小一些
    let scales: &[f64] = if target.motion.can_shrink() { &[1.0, 0.8, 0.64, 0.5, 0.4] } else { &[1.0] };
    let mut from = 0;
    while let Some(&scale) = scales.get(from) {
        let at = |f: f32| 0.03 + 0.92 * (from as f32 + f) / (from + 1) as f32;
        let (content, canvas) = target.motion.sizes(content_size(task), scale);
        while timing.frames * canvas.w as usize * canvas.h as usize * 4 > MOST_BYTES {
            timing.frames = timing.frames.div_ceil(2);
        }
        let label = tr!("处理画面…");
        let spec = rgba_spec(request, content, canvas);
        let fps = timing.frames as f64 / duration;
        let mut report = |f: f32| progress(at(0.3 * f), &label);
        let mut clip = Clip::prepare(task, &spec, AV_PIX_FMT_RGBA, duration, fps, request.threads, cancel, &mut report)?;
        let last = from + 1 == scales.len();
        let mut report = |f: f32| progress(at(0.3 + 0.7 * f), &tr!("编码中…"));
        let mut search = Search { clip: &mut clip, canvas, target, timing, cancel, progress: &mut report, scenes: Vec::new(), tries: 0 };
        let found = match search.run(request.priority(), last)? {
            Ok(found) => found,
            Err(size) => {
                // 按超出的程度估计要缩到多小
                let wanted = scale * (target.motion_limit as f64 / size as f64).powf(0.55) * 1.1;
                from = (from + 1..scales.len()).find(|&i| scales[i] <= wanted).unwrap_or(scales.len() - 1).max(from + 1);
                continue;
            }
        };
        progress(0.97, &tr!("写入文件…"));
        let size = write(request.output, &found.data)?;
        let fps = timing.frames as f64 / timing.seconds * found.share;
        let rate =
            if fps < source_fps - 0.05 { format!("{}→{}", format_fps(source_fps.min(999.0)), format_fps(fps)) } else { format_fps(fps) };
        let setting = setting(found.quality, target.format);
        let detail = match (setting.colors, target.format) {
            (_, Format::Webp) => format!("q{:.0}", setting.webp),
            (0, _) => tr!("无损"),
            (n, _) => format!("{} ±{}", tr!("{n} 色", n = n), setting.loss.swap),
        };
        let summary = format!("{}s {}x{} {rate}fps | {detail}", fixed(timing.seconds, 1), canvas.w, canvas.h);
        return Ok(Encoded { size, canvas, fps, summary });
    }
    Err(too_big(target.motion_limit))
}

struct Found {
    /// 留下了几成的画面，重复的不算
    share: f64,
    quality: f64,
    data: Vec<u8>,
}

struct Search<'a> {
    clip: &'a mut Clip,
    canvas: Size,
    target: &'a Target,
    timing: Timing,
    cancel: &'a Cancel,
    progress: &'a mut dyn FnMut(f32),
    /// 各个场景从第几帧开始、有哪些颜色
    scenes: Vec<(usize, Histogram)>,
    tries: u32,
}

/// 尺寸还能缩小时，每秒帧数和画质低于这些就先缩小
const SMALLER_BELOW: (f64, f64) = (11.0, 0.4);

impl Search<'_> {
    /// `last`：尺寸已经是最小的了，怎样都要压进去。压不进去时返回最接近的一次有多大
    fn run(&mut self, priority: Priority, last: bool) -> Result<std::result::Result<Found, u64>> {
        let mut timeline = Timeline::default();
        let (cancel, size) = (self.cancel, self.canvas);
        self.clip.each(|_, f| {
            check(cancel)?;
            timeline.add(&f.packed(4), size.w as usize, size.h as usize);
            Ok(())
        })?;
        let fps = self.clip.count() as f64 / self.timing.seconds;
        let stages = self.target.stages(timeline.distinct(), timeline.moving(fps) / fps, priority);
        self.count_colors(&timeline.pick(stages[0].frames))?;

        let share = |frames: usize| (frames as f64 / timeline.distinct() as f64).min(1.0);
        let limit = self.target.motion_limit;
        let all = timeline.pick(stages[0].frames);
        let mut full = self.hopeless(&all, 1.0, limit)?;
        if full.is_none() {
            let whole = self.attempt(&all, 1.0)?;
            if whole.len() as u64 <= limit {
                return Ok(Ok(Found { share: share(all.len()), quality: 1.0, data: whole }));
            }
            full = Some(whole.len() as u64);
        }

        // 每一档：试过、装不下的画质和体积
        let mut missed: Vec<Option<(f64, u64)>> = vec![None; stages.len()];
        let mut closest = u64::MAX;
        for (i, stage) in stages.iter().enumerate() {
            let mut least = stage.least_quality;
            if !last {
                if i > 0 && stage.fps < SMALLER_BELOW.0 {
                    break;
                }
                least = least.max(SMALLER_BELOW.1);
            }
            let kept = timeline.pick(stage.frames);
            let first = full.take().map(|size| (1.0, size));
            if i + 1 < stages.len()
                && let Some(size) = self.hopeless(&kept, least, limit)?
            {
                closest = closest.min(size);
                missed[i] = Some((least, size));
                continue;
            }
            match best_quality(limit, least, first, |quality| self.attempt(&kept, quality))? {
                Ok((quality, data)) => {
                    let found = Found { share: share(kept.len()), quality, data };
                    if priority != Priority::Auto {
                        return Ok(Ok(found));
                    }
                    // 尺寸还能缩小时，太卡的、太糊的都不考虑
                    let usable = stages.iter().take_while(|s| last || s.fps >= SMALLER_BELOW.0).count().max(i + 1);
                    let least = if last { 0.0 } else { SMALLER_BELOW.1 };
                    return self.compare(&timeline, &stages[..usable], i, found, &missed, least, share).map(Ok);
                }
                Err(size) => {
                    closest = closest.min(size);
                    missed[i] = Some((least, size));
                }
            }
        }
        Ok(Err(closest))
    }

    /// “自动”：从按规则选出的第 `start` 档开始，和相邻的几档比一比，留下看起来最好的
    #[allow(clippy::too_many_arguments)]
    fn compare(
        &mut self,
        timeline: &Timeline,
        stages: &[Stage],
        start: usize,
        found: Found,
        missed: &[Option<(f64, u64)>],
        least: f64,
        share: impl Fn(usize) -> f64,
    ) -> Result<Found> {
        let (count, seconds, limit) = (self.clip.count() as f64, self.timing.seconds, self.target.motion_limit);
        let picks: Vec<Vec<Kept>> = stages.iter().map(|s| timeline.pick(s.frames)).collect();
        let smooth: Vec<f64> = picks.iter().map(|p| timeline.smoothness(p.iter().map(|k| k.start), count / seconds)).collect();
        let known = found.quality;
        let mut all: Vec<Option<Found>> = stages.iter().map(|_| None).collect();
        all[start] = Some(found);
        let best = judge::climb(&smooth, start, |i| {
            let kept = &picks[i];
            if all[i].is_none() {
                // 帧更少时，同样的画质一定装得下
                let least = if i > start { known } else { least };
                let first = missed[i].filter(|(quality, _)| *quality > least);
                if i < start && (missed[i].is_some() && first.is_none() || self.hopeless(kept, least, limit)?.is_some()) {
                    return Ok(None);
                }
                let Ok((quality, data)) = best_quality(limit, least, first, |quality| self.attempt(kept, quality))? else {
                    return Ok(None);
                };
                all[i] = Some(Found { share: share(kept.len()), quality, data });
            }
            let done = all[i].as_ref().unwrap();
            let picture = self.fidelity(kept, &done.data)?;
            log::debug!(
                "自动 {}fps q{:.2}：画面 {picture:.1} × 流畅 {:.3} = {:.1}",
                format_fps(stages[i].fps),
                done.quality,
                smooth[i],
                picture * smooth[i]
            );
            Ok(Some(picture))
        })?;
        Ok(all[best.unwrap_or(start)].take().unwrap())
    }

    /// 成品的画面还原得多好
    fn fidelity(&mut self, kept: &[Kept], data: &[u8]) -> Result<f64> {
        let failed = |e: std::io::Error| Error::new(tr!("无法写入临时文件: {reason}", reason = e), 0);
        let suffix = match self.target.format {
            Format::Gif => ".gif",
            Format::Apng => ".png",
            Format::Webp => ".webp",
        };
        let mut file = tempfile::Builder::new().suffix(suffix).tempfile().map_err(failed)?;
        file.write_all(data).map_err(failed)?;
        let path = file.into_temp_path();
        let scale = self.timing.seconds / self.clip.count() as f64;
        let shown: Vec<_> = kept.iter().map(|k| (k.start, (k.start + k.end) as f64 / 2.0 * scale)).collect();
        judge::fidelity(self.clip, &shown, &path, self.cancel)
    }

    /// 帧多时先抽几小段估计体积，明显装不下就返回估计值，省得整段都编一遍
    fn hopeless(&mut self, kept: &[Kept], quality: f64, limit: u64) -> Result<Option<u64>> {
        const RUNS: usize = 5;
        const LENGTH: usize = 4;
        if kept.len() < 3 * RUNS * LENGTH {
            return Ok(None);
        }
        let starts: Vec<usize> = (0..RUNS).map(|i| (kept.len() - LENGTH) * i / (RUNS - 1)).collect();
        let runs: Vec<Kept> = starts.iter().flat_map(|&at| kept[at..at + LENGTH].iter().copied()).collect();
        let firsts: Vec<Kept> = starts.iter().map(|&at| kept[at]).collect();
        // 每段的第一张是完整画面，其余的只存变化
        let (all, whole) = (self.attempt(&runs, quality)?.len() as f64, self.attempt(&firsts, quality)?.len() as f64);
        let change = (all - whole).max(0.0) / (RUNS * (LENGTH - 1)) as f64;
        let size = (whole / RUNS as f64 + change * (kept.len() - 1) as f64) as u64;
        Ok((size > limit + limit / 2).then_some(size))
    }

    /// 统计颜色。场景之间颜色差得多、一张表照顾不过来时，每个场景各用一张
    fn count_colors(&mut self, kept: &[Kept]) -> Result<()> {
        if self.target.format == Format::Webp {
            return Ok(());
        }
        let binary = self.target.format == Format::Gif;
        let cuts: Vec<usize> = kept.iter().filter(|k| k.cut).map(|k| k.start).collect();
        let mut whole = Histogram::default();
        let mut scenes: Vec<(usize, Histogram)> = vec![(0, Histogram::default())];
        // PNG 只能有一张表；每帧多带一张表要占 768 字节，体积紧张时不值得
        let split = binary && !cuts.is_empty() && cuts.len() * 4 < kept.len() && self.target.motion_limit / kept.len() as u64 > 3000;
        let cancel = self.cancel;
        self.clip.each(|i, f| {
            check(cancel)?;
            let pixels = premultiply(&f.packed(4), binary);
            whole.add(&pixels);
            if split {
                if cuts.contains(&i) {
                    scenes.push((i, Histogram::default()));
                }
                scenes.last_mut().unwrap().1.add(&pixels);
            }
            Ok(())
        })?;
        let split = split && whole.palette(256).error > 3.0;
        self.scenes = if split { scenes } else { vec![(0, whole)] };
        Ok(())
    }

    /// 只留 `kept` 这些帧，按这个画质编码
    fn attempt(&mut self, kept: &[Kept], quality: f64) -> Result<Vec<u8>> {
        let setting = setting(quality, self.target.format);
        let (count, seconds) = (self.clip.count(), self.timing.seconds);
        // 大多数一两次就好，难压的要试十来次
        let tries = self.tries as f32;
        self.tries += 1;
        let base = 1.0 - 0.8f32.powf(tries);
        let step = 0.2 * 0.8f32.powf(tries);
        let progress = &mut *self.progress;
        let mut report = |f: f32| progress(base + step * f);
        let (canvas, clip, cancel, scenes) = (self.canvas, &mut *self.clip, self.cancel, &self.scenes);
        match self.target.format {
            Format::Gif => {
                let mut out = Gif::new(canvas, scenes[0].1.palette(setting.colors), setting.loss);
                let mut scene = 0;
                sample(clip, kept, cancel, &mut report, |n, rgba| {
                    let now = scenes.partition_point(|(start, _)| *start <= kept[n].start) - 1;
                    let palette = (now != scene).then(|| scenes[now].1.palette(setting.colors));
                    scene = now;
                    // GIF 的时间单位是百分之一秒，太短的会被播放器放慢
                    let end = (seconds * 100.0 * kept[n].end as f64 / count as f64).round() as u32;
                    out.add(premultiply(rgba, true), end.max(2 * (n as u32 + 1)), palette);
                    Ok(())
                })?;
                out.finish()
            }
            Format::Apng => {
                // 整数秒的要一帧不差，以帧数作分母；其余以毫秒计
                let exact = self.target.whole_seconds;
                let clock = if exact { count as u16 } else { 1000 };
                let palette = (setting.colors > 0).then(|| scenes[0].1.palette(setting.colors));
                let mut out = Apng::new(canvas, palette, setting.loss, clock);
                sample(clip, kept, cancel, &mut report, |n, rgba| {
                    let end = seconds * kept[n].end as f64;
                    let until = if exact { end } else { end * 1000.0 / count as f64 };
                    out.add(&premultiply(rgba, false), until.round() as u32);
                    Ok(())
                })?;
                out.finish(self.timing.plays)
            }
            Format::Webp => {
                let mut out = webp::AnimationEncoder::new(canvas, setting.webp)?;
                let millis = |frame: usize| (seconds * 1000.0 * frame as f64 / count as f64).round() as i32;
                sample(clip, kept, cancel, &mut report, |n, rgba| out.add(rgba, millis(kept[n].start)))?;
                out.finish(millis(count))
            }
        }
    }
}

/// 依次取出留下的帧
fn sample(
    clip: &mut Clip,
    kept: &[Kept],
    cancel: &Cancel,
    progress: &mut dyn FnMut(f32),
    mut each: impl FnMut(usize, &[u8]) -> Result<()>,
) -> Result<()> {
    let mut next = 0;
    clip.each(|i, frame| {
        check(cancel)?;
        if kept.get(next).is_some_and(|k| k.start == i) {
            each(next, &frame.packed(4))?;
            next += 1;
            progress(next as f32 / kept.len() as f32);
        }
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
            let mut out = Gif::new(canvas, palette, Loss::default());
            out.add(pixels, 0, None);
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
    fn quality_fills_the_limit() {
        // 体积随画质按不同的曲线变大
        for (base, power, bend) in [(20_000.0, 2.6, 1.0), (60_000.0, 1.2, 1.0), (9_000.0, 5.0, 2.5)] {
            let size = |q: f64| (base * f64::exp(power * q.powf(bend))) as usize;
            for limit in [30_000, 100_000, 400_000] {
                let mut tries = 0;
                let found = best_quality(limit, 0.2, None, |q| {
                    tries += 1;
                    Ok(vec![0; size(q)])
                });
                assert!(tries <= 6);
                match found.unwrap() {
                    Err(smallest) => assert!(smallest > limit && smallest == size(0.2) as u64),
                    Ok((q, data)) => {
                        assert!(data.len() as u64 <= limit);
                        assert!(q > 0.985 || data.len() as f64 > limit as f64 * 0.9, "{base} {limit}：{q} {}", data.len());
                    }
                }
            }
        }
    }

    #[test]
    fn search_never_settles_for_the_worst() {
        // 高处几乎一样大、都差一点装不下
        for edge in [0.3, 0.5, 0.7, 0.9] {
            let size = |q: f64| if q < edge { (100_000.0 * (1.0 + q)) as usize } else { 1_020_000 };
            let (found, data) = best_quality(1_000_000, 0.0, Some((1.0, 1_020_000)), |q| Ok(vec![0; size(q)])).unwrap().unwrap();
            assert!(data.len() <= 1_000_000 && found > edge * 0.5, "{edge}：{found}");
        }
    }

    #[test]
    fn settings_get_smoothly_worse() {
        for format in [Format::Gif, Format::Webp, Format::Apng] {
            let all: Vec<_> = (0..=100).map(|i| setting(f64::from(i) / 100.0, format)).collect();
            assert!(all.windows(2).all(|w| w[0].loss.hold >= w[1].loss.hold && w[0].loss.swap >= w[1].loss.swap && w[0].webp <= w[1].webp));
        }
        assert_eq!(setting(1.0, Format::Apng).colors, 0);
        assert_eq!(setting(0.9, Format::Apng).colors, 256);
    }
}
