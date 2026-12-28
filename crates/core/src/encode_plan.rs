//! 视频贴纸的画质规划与重试规则。纯计算，不调用 FFmpeg。

use crate::format::{fixed, format_fps};
use crate::model::Size;
use crate::spec::{self, EncodePreset, OutputMode, Priority};
use crate::tr;

/// 每像素每帧至少要有这么多比特，不够就降帧率；第二个是低到 15 帧以后的
const fn wanted_bpp(priority: Priority) -> (f64, f64) {
    match priority {
        Priority::Auto | Priority::Balanced => (0.055, 0.040),
        Priority::Detail => (0.090, 0.075),
        Priority::Motion => (0.034, 0.024),
    }
}
pub const BPP_CONSTANT_QUALITY: f64 = 0.10;
pub const SHORT_CLIP_SECONDS: f64 = 4.0;
pub const STILL_MOTION: f64 = 0.007;
pub const MEDIUM_MOTION: f64 = 0.014;
pub const MAX_RETRIES: u32 = 4;
pub const MIN_BITRATE_KBPS: i32 = 16;
pub const MAX_BITRATE_KBPS: i32 = 2000;

/// 降帧只用这些比例：每隔几帧取一帧的规律短，动起来才不会一顿一顿的
const FPS_RATIOS: [f64; 5] = [1.0, 0.8, 2.0 / 3.0, 0.5, 0.4];
/// 一般最多降到这么低，体积实在紧张时可以再低一档
const COMMON_FPS: f64 = 14.5;
const LOWEST_FPS: f64 = 11.5;

fn fit_long_side(source: Size, side: i32, multiple: i32, min_side: i32) -> Size {
    if source.w <= 0 || source.h <= 0 {
        return Size::new(side, side);
    }
    let landscape = source.w >= source.h;
    let (long, short) = if landscape { (source.w, source.h) } else { (source.h, source.w) };
    let ratio = f64::from(short) / f64::from(long);
    let rounded = (f64::from(side) * ratio / f64::from(multiple)).round() as i32 * multiple;
    let short = rounded.clamp(min_side, side);
    if landscape { Size::new(side, short) } else { Size::new(short, side) }
}

/// 标准贴纸：长边 512，短边按比例取 16 的倍数；自定义表情：等比缩进 100×100 内（偶数尺寸）
pub fn video_content_size(source: Size, mode: OutputMode) -> Size {
    match mode {
        OutputMode::Emoji => fit_long_side(source, spec::EMOJI_SIDE, 2, 2),
        _ => fit_long_side(source, spec::STICKER_SIDE, 16, 16),
    }
}

/// 静态贴纸：长边 512，短边按比例；自定义表情：等比缩进 100×100 内
pub fn static_content_size(source: Size, mode: OutputMode) -> Size {
    match mode {
        OutputMode::Emoji => fit_long_side(source, spec::EMOJI_SIDE, 1, 1),
        _ => fit_long_side(source, spec::STICKER_SIDE, 1, 1),
    }
}

/// 编码画面尺寸：自定义表情固定 100×100（四周透明填充）
pub fn canvas_size(content: Size, mode: OutputMode) -> Size {
    match mode {
        OutputMode::Emoji => Size::new(spec::EMOJI_SIDE, spec::EMOJI_SIDE),
        _ => content,
    }
}

/// 视频规划目标体积：252 KB / 60 KB
pub fn target_bytes(mode: OutputMode) -> u64 {
    match mode {
        OutputMode::Emoji => spec::EMOJI_VIDEO_TARGET,
        _ => spec::STICKER_VIDEO_TARGET,
    }
}

/// 视频体积上限：256 KB / 64 KB
pub fn video_limit_bytes(mode: OutputMode) -> u64 {
    match mode {
        OutputMode::Emoji => spec::EMOJI_LIMIT,
        _ => spec::STICKER_VIDEO_LIMIT,
    }
}

/// 静态图体积上限：512 KB / 64 KB
pub fn static_limit_bytes(mode: OutputMode) -> u64 {
    match mode {
        OutputMode::Emoji => spec::EMOJI_LIMIT,
        _ => spec::STICKER_STATIC_LIMIT,
    }
}

/// 每像素每帧可用比特数
pub fn bits_per_pixel(target: u64, duration: f64, frame: Size, fps: f64) -> f64 {
    let pixels = duration * f64::from(frame.w) * f64::from(frame.h) * fps;
    if pixels > 0.0 { target as f64 * 8.0 / pixels } else { 0.0 }
}

/// 码率 = 目标体积 × 8 ÷ 时长，限制在 16 ~ 2000 kbps
pub fn bitrate_kbps(target: u64, duration: f64) -> i32 {
    let kbps = if duration > 0.0 { target as f64 * 8.0 / duration / 1000.0 } else { f64::from(MAX_BITRATE_KBPS) };
    (kbps.round() as i32).clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS)
}

/// 恒定质量模式的 CRF
pub fn constant_quality_for(preset: EncodePreset, mode: OutputMode) -> i32 {
    let emoji = mode == OutputMode::Emoji;
    match preset {
        EncodePreset::Quality => {
            if emoji {
                24
            } else {
                18
            }
        }
        EncodePreset::Fast => {
            if emoji {
                26
            } else {
                20
            }
        }
    }
}

/// 不超过 30 的最高帧率。60、50 帧的隔帧取，间隔才均匀
pub fn highest_fps(source: f64) -> f64 {
    let source = if source > 0.0 { source } else { spec::MAX_FPS };
    source / (source / spec::MAX_FPS - 1e-3).ceil().max(1.0)
}

/// 可用的帧率，从高到低。30 帧的原片是 30、24、20、15、12；本来就慢的只有原帧率
fn fps_tiers(source: f64) -> impl DoubleEndedIterator<Item = f64> {
    let highest = highest_fps(source);
    FPS_RATIOS.into_iter().map(move |r| highest * r).filter(move |&f| f >= highest.min(LOWEST_FPS))
}

/// “自动”要比较的帧率，从高到低；再加一档更低的，给实在难压的画面
pub fn auto_tiers(source: f64) -> Vec<f64> {
    let highest = highest_fps(source);
    fps_tiers(source).chain((highest > 24.0).then_some(highest / 3.0)).collect()
}

/// 下一档帧率
pub fn next_lower_fps(fps: f64, source: f64) -> f64 {
    // 找不到说明已经是最低档
    fps_tiers(source).find(|&t| t < fps - 0.01).unwrap_or(fps)
}

/// 上一档帧率
pub fn next_higher_fps(fps: f64, source: f64) -> f64 {
    fps_tiers(source).rev().find(|&t| t > fps + 0.01).unwrap_or(fps)
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Input {
    /// 裁切后的源画面尺寸
    pub source: Size,
    /// 已按 29.97→30 规整
    pub source_fps: f64,
    /// 片段长度
    pub duration: f64,
    pub mode: OutputMode,
    pub preset: EncodePreset,
    pub priority: Priority,
    /// 仅片段 > 4 秒时探测
    pub motion: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Plan {
    /// 缩放后的画面
    pub content: Size,
    /// 实际编码尺寸
    pub canvas: Size,
    pub source_fps: f64,
    pub fps: f64,
    pub priority: Priority,
    pub duration: f64,
    pub target_bytes: u64,
    pub limit_bytes: u64,
    pub bitrate_kbps: i32,
    /// 未经二次调整的规划码率，上调时的参照
    pub theoretical_kbps: i32,
    pub constant_quality: bool,
    pub crf: i32,
    pub two_pass: bool,
    pub bpp: f64,
    /// "静止 0.003" / "中运动 0.011" / "高运动 0.020"
    pub motion_label: String,
}

impl Plan {
    /// "5.2s 512x288 30→20fps | 中运动 0.011 | ABR 387kbps bpp=0.061"
    ///
    /// `fps`、`kbps`：成品实际用的帧率和码率，超限重试后会和最初定的不一样
    pub fn summary(&self, fps: f64, kbps: i32) -> String {
        let fps_part = if self.source_fps > 0.0 && (self.source_fps - fps).abs() > 0.01 {
            format!("{}→{}fps", format_fps(self.source_fps.min(999.0)), format_fps(fps))
        } else {
            format!("{}fps", format_fps(fps))
        };
        let mut parts = vec![format!("{}s {}x{} {fps_part}", fixed(self.duration, 1), self.canvas.w, self.canvas.h)];
        if !self.motion_label.is_empty() {
            parts.push(self.motion_label.clone());
        }
        let rate = if self.constant_quality { format!("CQ crf{} ≤{}kbps", self.crf, kbps) } else { format!("ABR {}kbps", kbps) };
        let bpp = self.bpp * self.fps / fps * f64::from(kbps) / f64::from(self.theoretical_kbps);
        parts.push(format!("{rate} bpp={}", fixed(bpp, 3)));
        parts.join(" | ")
    }
}

/// 按目标体积、时长和运动量选帧率
pub fn choose_fps(input: &Input, canvas: Size, target: u64) -> f64 {
    let (wanted, emergency) = wanted_bpp(input.priority);
    let bpp_at = |fps| bits_per_pixel(target, input.duration, canvas, fps);
    let highest = highest_fps(input.source_fps);
    let common = || fps_tiers(input.source_fps).filter(|&f| f >= highest.min(COMMON_FPS));
    let mut fps = common().find(|&f| bpp_at(f) >= wanted).unwrap_or_else(|| {
        let lowest = common().next_back().unwrap_or(highest);
        if bpp_at(lowest) < emergency { next_lower_fps(lowest, input.source_fps) } else { lowest }
    });

    if let Some(m) = input.motion
        && input.duration > SHORT_CLIP_SECONDS
    {
        if m < STILL_MOTION {
            fps = highest;
        } else if m < MEDIUM_MOTION {
            fps = next_higher_fps(fps, input.source_fps);
        }
    }
    fps
}

/// 生成第一次编码的参数
pub fn plan(input: &Input) -> Plan {
    let content = video_content_size(input.source, input.mode);
    let canvas = canvas_size(content, input.mode);
    let duration = if input.duration > 0.0 { input.duration } else { spec::DEFAULT_DURATION };
    let target = target_bytes(input.mode);
    let fps = choose_fps(&Input { duration, ..*input }, canvas, target);
    let bpp = bits_per_pixel(target, duration, canvas, fps);
    let bitrate = bitrate_kbps(target, duration);
    let motion_label = match input.motion {
        Some(m) if duration > SHORT_CLIP_SECONDS => {
            let name = if m < STILL_MOTION {
                tr!("静止")
            } else if m < MEDIUM_MOTION {
                tr!("中运动")
            } else {
                tr!("高运动")
            };
            format!("{name} {}", fixed(m, 3))
        }
        _ => String::new(),
    };
    Plan {
        content,
        canvas,
        source_fps: input.source_fps,
        fps,
        priority: input.priority,
        duration,
        target_bytes: target,
        limit_bytes: video_limit_bytes(input.mode),
        bitrate_kbps: bitrate,
        theoretical_kbps: bitrate,
        constant_quality: duration <= SHORT_CLIP_SECONDS && bpp >= BPP_CONSTANT_QUALITY,
        crf: constant_quality_for(input.preset, input.mode),
        two_pass: input.preset != EncodePreset::Fast,
        bpp,
        motion_label,
    }
}

/// 一次编码结果之后的决定所需的状态
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct RetryState {
    pub fps: f64,
    pub bitrate_kbps: i32,
    pub retries: u32,
    pub overshoots: u32,
    pub raised: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Verdict {
    #[default]
    Accept,
    Retry,
    Fail,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Decision {
    pub verdict: Verdict,
    /// 状态提示，如 "体积 301.2KB 超限，码率 420k→340k…"
    pub note: String,
}

fn kb(bytes: u64) -> String {
    format!("{}KB", fixed(bytes as f64 / 1024.0, 1))
}

/// 根据实际体积决定是否重试；Retry 时 `state` 已更新为下一次的帧率与码率
pub fn evaluate(plan: &Plan, state: &mut RetryState, actual: u64) -> Decision {
    let retry = |note| Decision { verdict: Verdict::Retry, note };
    let old_rate = state.bitrate_kbps;

    if actual > plan.limit_bytes {
        if state.retries >= MAX_RETRIES {
            let note = tr!("无法将体积压缩至 {limit}KB 以内", limit = plan.limit_bytes / 1024);
            return Decision { verdict: Verdict::Fail, note };
        }
        let scaled = f64::from(old_rate) * (plan.limit_bytes as f64 / actual as f64) * 0.97;
        let new_rate = (scaled.floor() as i32).min(old_rate - 1).max(MIN_BITRATE_KBPS);
        // 画质优先的先降帧率，流畅优先的尽量不降
        let by_rate = match plan.priority {
            Priority::Auto | Priority::Balanced => 1,
            Priority::Detail => 0,
            Priority::Motion => 3,
        };
        let note = if state.overshoots < by_rate {
            tr!("体积 {size} 超限，码率 {old}k→{new}k…", size = kb(actual), old = old_rate, new = new_rate)
        } else {
            let old_fps = state.fps;
            state.fps = next_lower_fps(old_fps, plan.source_fps);
            tr!("体积 {size} 超限，帧率 {old}→{new}fps…", size = kb(actual), old = format_fps(old_fps), new = format_fps(state.fps))
        };
        state.bitrate_kbps = new_rate;
        state.overshoots += 1;
        state.retries += 1;
        return retry(note);
    }

    let underfilled = (actual as f64) < plan.target_bytes as f64 * 0.9;
    if underfilled && !plan.constant_quality && !state.raised && state.overshoots == 0 && state.retries < MAX_RETRIES && actual > 0 {
        let wanted = f64::from(old_rate) * plan.target_bytes as f64 / actual as f64;
        let ceiling = (f64::from(plan.theoretical_kbps) * 1.08).floor() as i32;
        let new_rate = (wanted.floor() as i32).min(ceiling).min(MAX_BITRATE_KBPS);
        if f64::from(new_rate) >= f64::from(old_rate) * 1.05 {
            state.bitrate_kbps = new_rate;
            state.raised = true;
            state.retries += 1;
            return retry(tr!("体积 {size} 偏低，码率 {old}k→{new}k…", size = kb(actual), old = old_rate, new = new_rate));
        }
    }
    Decision::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HD: Size = Size::new(1920, 1080);
    const SQ: Size = Size::new(1000, 1000);

    fn input(source: Size, fps: f64, duration: f64) -> Input {
        Input { source, source_fps: fps, duration, ..Default::default() }
    }

    fn state(fps: f64, bitrate_kbps: i32, retries: u32, overshoots: u32) -> RetryState {
        RetryState { fps, bitrate_kbps, retries, overshoots, raised: false }
    }

    #[test]
    fn sizes() {
        use OutputMode::{Emoji, Sticker};
        let v = |w, h, m| video_content_size(Size::new(w, h), m);
        let s = |w, h| static_content_size(Size::new(w, h), Sticker);
        assert_eq!(v(1920, 1080, Sticker), Size::new(512, 288));
        assert_eq!(v(1080, 1920, Sticker), Size::new(288, 512));
        assert_eq!(v(1000, 1000, Sticker), Size::new(512, 512));
        assert_eq!(v(640, 270, Sticker), Size::new(512, 224)); // 216 → 16 的倍数 224
        assert_eq!(v(5000, 10, Sticker), Size::new(512, 16)); // 至少 16
        assert_eq!(v(1920, 1080, Emoji), Size::new(100, 56));
        assert_eq!(canvas_size(Size::new(100, 56), Emoji), Size::new(100, 100));
        assert_eq!(s(800, 600), Size::new(512, 384));
        assert_eq!(s(100, 75), Size::new(512, 384)); // 小图放大
        assert_eq!(s(700, 300), Size::new(512, 219));
    }

    #[test]
    fn bitrate() {
        assert_eq!(bitrate_kbps(252 * 1024, 3.0), 688);
        assert_eq!(bitrate_kbps(252 * 1024, 0.5), 2000); // 上限
        assert_eq!(bitrate_kbps(60 * 1024, 120.0), 16); // 下限
    }

    #[test]
    fn tiers() {
        assert_eq!(next_lower_fps(30.0, 30.0), 24.0);
        assert_eq!(next_lower_fps(15.0, 30.0), 12.0);
        assert_eq!(next_lower_fps(12.0, 30.0), 12.0);
        assert_eq!(next_higher_fps(20.0, 30.0), 24.0);
        assert_eq!(next_higher_fps(20.0, 25.0), 25.0);
        assert_eq!(next_higher_fps(30.0, 30.0), 30.0);
        assert_eq!(fps_tiers(10.0).collect::<Vec<_>>(), [10.0]);
        assert_eq!(auto_tiers(60.0), [30.0, 24.0, 20.0, 15.0, 12.0, 10.0]);
        assert_eq!(auto_tiers(12.0), [12.0]);
        assert_eq!([60.0, 50.0, 48.0, 30.0, 24.0, 0.0].map(highest_fps), [30.0, 25.0, 24.0, 30.0, 24.0, 30.0]);
    }

    #[test]
    fn choose_fps_short_clip_keeps_30() {
        // 3 秒 512x288 @30fps：bpp ≈ 0.153 ≥ 0.055
        let p = plan(&input(HD, 30.0, 3.0));
        assert_eq!(p.fps, 30.0);
        assert!(p.constant_quality); // ≤4 秒且 bpp ≥ 0.10
        assert_eq!(p.crf, 18);
        assert!(p.two_pass);
    }

    #[test]
    fn choose_fps_long_clip_drops_tiers() {
        // 10 秒 512x512：30fps bpp≈0.026，各档都不够 → 15；15fps bpp≈0.053 ≥ 0.040，不进应急档
        let p = plan(&input(SQ, 30.0, 10.0));
        assert_eq!(p.fps, 15.0);
        assert!(!p.constant_quality);
    }

    #[test]
    fn choose_fps_emergency() {
        // 20 秒 512x512：15fps bpp≈0.026 < 0.040 → 应急 12fps
        assert_eq!(plan(&input(SQ, 30.0, 20.0)).fps, 12.0);
    }

    #[test]
    fn choose_fps_picks_first_above_target() {
        // 5 秒 512x288：30fps bpp≈0.092 → 选 30
        assert_eq!(plan(&input(HD, 30.0, 5.0)).fps, 30.0);
        // 6 秒 512x512：30→0.044、24→0.0547、20→0.066 → 选 20
        assert_eq!(plan(&input(SQ, 30.0, 6.0)).fps, 20.0);
        // 8 秒 512x512：20→0.049 不足 0.055 → 15
        assert_eq!(plan(&input(SQ, 30.0, 8.0)).fps, 15.0);
    }

    #[test]
    fn native_low_fps_kept() {
        // GIF 10fps：不升帧
        assert_eq!(plan(&input(Size::new(480, 480), 10.0, 3.0)).fps, 10.0);
        // 原生 25fps：降到 24 会每秒跳一下
        assert_eq!(plan(&input(HD, 25.0, 3.0)).fps, 25.0);
    }

    #[test]
    fn priority_moves_the_balance() {
        let fps = |duration, priority| plan(&Input { priority, ..input(SQ, 30.0, duration) }).fps;
        // 短到不用取舍时都一样
        assert_eq!(Priority::ALL.map(|p| fps(2.0, p)), [30.0; 4]);
        assert_eq!(Priority::ALL.map(|p| fps(6.0, p)), [20.0, 20.0, 15.0, 30.0]);
        assert_eq!(Priority::ALL.map(|p| fps(10.0, p)), [15.0, 15.0, 12.0, 20.0]);
    }

    #[test]
    fn motion_adjusts_fps() {
        let mut i = input(SQ, 30.0, 8.0); // 基础选 15
        i.motion = Some(0.003); // 几乎静止 → 原帧率
        assert_eq!(plan(&i).fps, 30.0);
        i.motion = Some(0.010); // 中运动 → 升一档
        assert_eq!(plan(&i).fps, 20.0);
        i.motion = Some(0.030); // 剧烈运动 → 保持
        let p = plan(&i);
        assert_eq!(p.fps, 15.0);
        assert_eq!(p.motion_label, "高运动 0.030");
        let kbps = p.bitrate_kbps;
        assert!(p.summary(p.fps, kbps).contains(&format!("30→15fps | 高运动 0.030 | ABR {kbps}kbps bpp=0.")));
        // 重试后写的是实际的帧率、码率
        assert!(p.summary(12.0, 200).contains("30→12fps") && p.summary(12.0, 200).contains("ABR 200kbps"));
    }

    #[test]
    fn motion_ignored_for_short_clips() {
        let i = Input { motion: Some(0.0), ..input(SQ, 30.0, 3.0) };
        assert!(plan(&i).motion_label.is_empty());
    }

    #[test]
    fn constant_quality_by_preset() {
        assert_eq!(constant_quality_for(EncodePreset::Quality, OutputMode::Sticker), 18);
        assert_eq!(constant_quality_for(EncodePreset::Quality, OutputMode::Emoji), 24);
        assert_eq!(constant_quality_for(EncodePreset::Fast, OutputMode::Emoji), 26);
        let mut i = input(HD, 30.0, 3.0);
        assert!(plan(&i).two_pass);
        i.preset = EncodePreset::Fast;
        assert!(!plan(&i).two_pass);
    }

    #[test]
    fn retry_first_overshoot_scales_bitrate() {
        let p = plan(&input(SQ, 30.0, 8.0));
        let mut s = state(p.fps, 420, 0, 0);
        let d = evaluate(&p, &mut s, 301 * 1024);
        assert_eq!(d.verdict, Verdict::Retry);
        // 420 × 256/301 × 0.97 = 346.5
        assert_eq!(s.bitrate_kbps, 346);
        assert_eq!(s.fps, p.fps);
        assert_eq!(d.note, "体积 301.0KB 超限，码率 420k→346k…");
    }

    #[test]
    fn retry_second_overshoot_drops_fps() {
        let p = plan(&input(HD, 30.0, 5.0));
        let mut s = state(24.0, 340, 1, 1);
        let d = evaluate(&p, &mut s, (270.1 * 1024.0) as u64);
        assert_eq!(d.verdict, Verdict::Retry);
        assert_eq!(s.fps, 20.0);
        assert!(s.bitrate_kbps < 340);
        assert!(d.note.starts_with("体积 270.1KB 超限，帧率 24→20fps"), "{}", d.note);
    }

    #[test]
    fn retry_gives_up_after_four() {
        let p = plan(&input(HD, 30.0, 5.0));
        let mut s = state(15.0, 100, 4, 4);
        let d = evaluate(&p, &mut s, 300 * 1024);
        assert_eq!(d.verdict, Verdict::Fail);
        assert_eq!(d.note, "无法将体积压缩至 256KB 以内");
    }

    #[test]
    fn retry_raises_underfilled_abr_once() {
        let p = plan(&input(SQ, 30.0, 8.0)); // ABR，理论码率 258k
        let mut s = state(p.fps, 220, 0, 0);
        let d = evaluate(&p, &mut s, 180 * 1024);
        assert_eq!(d.verdict, Verdict::Retry);
        assert!(s.raised);
        assert!(s.bitrate_kbps <= (f64::from(p.theoretical_kbps) * 1.08) as i32);
        assert!(s.bitrate_kbps >= (220.0 * 1.05) as i32);
        assert!(d.note.contains("偏低，码率 220k→"));
        // 只上调一次
        assert_eq!(evaluate(&p, &mut s, 180 * 1024).verdict, Verdict::Accept);
    }

    #[test]
    fn retry_no_raise_for_constant_quality_or_small_gain() {
        let cq = plan(&input(HD, 30.0, 3.0));
        assert!(cq.constant_quality);
        let mut s = state(cq.fps, cq.bitrate_kbps, 0, 0);
        assert_eq!(evaluate(&cq, &mut s, 100 * 1024).verdict, Verdict::Accept);

        let abr = plan(&input(SQ, 30.0, 8.0));
        let mut near = state(abr.fps, 270, 0, 0);
        // 上限 258k × 1.08 = 278k，比 270k 高不到 5% → 不重试
        assert_eq!(evaluate(&abr, &mut near, 220 * 1024).verdict, Verdict::Accept);
    }

    #[test]
    fn emoji_limits() {
        let p = plan(&Input { mode: OutputMode::Emoji, ..input(HD, 30.0, 3.0) });
        assert_eq!(p.canvas, Size::new(100, 100));
        assert_eq!(p.target_bytes, 60 * 1024);
        assert_eq!(p.limit_bytes, 64 * 1024);
        assert_eq!(p.crf, 24);
    }
}
