//! 视频贴纸的画质规划与重试规则。纯计算，不调用 FFmpeg。

use crate::format::{fixed, format_fps};
use crate::model::Size;
use crate::spec::{self, EncodePreset, OutputMode};
use crate::tr;

pub const BPP_CONSTANT_QUALITY: f64 = 0.10;
pub const SHORT_CLIP_SECONDS: f64 = 4.0;

/// 相邻两帧之间，东西最多移动画面的这么多才不显得卡
const LONGEST_STEP: f64 = 0.06;
/// 每秒移动不到这么多个画面时动得慢，帧率可以再低一档
const SLOW: f64 = 0.15;
/// 画面还原（0～98.5，见 media 的 judge.rs）达到这么多就看不出瑕疵，余下的体积用来加帧
pub const CLEAN: f64 = 88.0;
/// 低于这个分数，动作快的地方明显发糊，动得再快也只留 [`COMMON_FPS`] 那一档
pub const BLURRY: f64 = 70.0;
/// 低于这个分数，动作快的地方会有大片色块，宁可再少几帧
pub const BROKEN: f64 = 64.0;
/// 不试编时按每像素每帧的比特数估计：有这么多时分别相当于 [`CLEAN`] 和 [`BROKEN`]
const CLEAN_BPP: f64 = 0.090;
const BROKEN_BPP: f64 = 0.030;

pub const MAX_RETRIES: u32 = 4;
pub const MIN_BITRATE_KBPS: i32 = 16;
pub const MAX_BITRATE_KBPS: i32 = 2000;

/// 降帧只用这些比例：每隔几帧取一帧的规律短，动起来才不会一顿一顿的
const FPS_RATIOS: [f64; 5] = [1.0, 0.8, 2.0 / 3.0, 0.5, 0.4];
/// 动作不慢时至少要这么多帧，才不显得卡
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
    /// 画面里的东西每秒移动多少个画面
    pub speed: f64,
    /// 试编后定下的帧率；没有时按比特数估计
    pub fps: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Plan {
    /// 缩放后的画面
    pub content: Size,
    /// 实际编码尺寸
    pub canvas: Size,
    pub source_fps: f64,
    pub fps: f64,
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
    /// "静止 0.00" / "中运动 0.32" / "高运动 0.83"，数字是每秒移动多少个画面
    pub motion_label: String,
}

impl Plan {
    /// "5.2s 512x288 30→20fps | 中运动 0.32 | ABR 387kbps bpp=0.061"
    ///
    /// `fps`、`kbps`：成品实际用的帧率和码率，超限重试后会和最初定的不一样
    pub fn summary(&self, fps: f64, kbps: i32) -> String {
        let fps_part = if self.source_fps > 0.0 && (self.source_fps - fps).abs() > 0.01 {
            format!("{}→{}fps", format_fps(self.source_fps.min(999.0)), format_fps(fps))
        } else {
            format!("{}fps", format_fps(fps))
        };
        let mut parts = vec![format!("{}s {}x{} {fps_part}", fixed(self.duration, 1), self.canvas.w, self.canvas.h)];
        parts.push(self.motion_label.clone());
        let rate = if self.constant_quality { format!("CQ crf{} ≤{}kbps", self.crf, kbps) } else { format!("ABR {}kbps", kbps) };
        let bpp = self.bpp * self.fps / fps * f64::from(kbps) / f64::from(self.theoretical_kbps);
        parts.push(format!("{rate} bpp={}", fixed(bpp, 3)));
        parts.join(" | ")
    }
}

/// 东西每秒移动 `speed` 个画面时，每秒至少几帧才不显得卡
pub fn smooth_fps(speed: f64) -> f64 {
    (speed / LONGEST_STEP).max(if speed < SLOW { LOWEST_FPS } else { COMMON_FPS })
}

/// 不显得卡的最低一档
fn lowest_smooth(source: f64, speed: f64) -> f64 {
    let least = smooth_fps(speed) - 0.3;
    fps_tiers(source).rev().find(|&f| f >= least).unwrap_or_else(|| highest_fps(source))
}

/// 动作不慢时一般的最低一档；动得很快、画面又发糊时也用它
fn common_floor(source: f64) -> f64 {
    fps_tiers(source).rev().find(|&f| f >= COMMON_FPS).unwrap_or_else(|| highest_fps(source))
}

/// 在不显得卡的前提下选画面最好的帧率：画面够清楚时尽量多留帧，糊得明显时才再降。
/// `picture`：各档帧率的画面能得多少分
fn pick_fps(source: f64, speed: f64, picture: impl Fn(f64) -> f64) -> f64 {
    let floor = lowest_smooth(source, speed);
    let mut fps = fps_tiers(source).find(|&f| f > floor + 0.01 && picture(f) >= CLEAN).unwrap_or(floor);
    if picture(fps) < BLURRY {
        fps = fps.min(common_floor(source));
    }
    if picture(fps) < BROKEN {
        let lower = || fps_tiers(source).filter(|&f| f < fps - 0.01);
        fps = lower().find(|&f| picture(f) >= BROKEN).or_else(|| lower().next_back()).unwrap_or(fps);
    }
    fps
}

/// 最高帧率试编得了 `picture` 分，还要再试哪个帧率才能定下来；不用再试时为 None
pub fn second_try(source: f64, speed: f64, picture: f64) -> Option<f64> {
    let highest = highest_fps(source);
    let floor = lowest_smooth(source, speed);
    let next = match picture {
        CLEAN.. => highest,
        BLURRY.. => floor,
        // 已经发糊，多半要降到更低
        _ => floor.min(common_floor(source)),
    };
    (next < highest - 0.01).then_some(next)
}

/// 按两次试编的 (帧率, 分数) 定下帧率；其他档的分数按帧率的对数估计
pub fn settle_fps(source: f64, speed: f64, first: (f64, f64), second: (f64, f64)) -> f64 {
    let slope = (second.1 - first.1) / (second.0 / first.0).ln();
    pick_fps(source, speed, |fps| first.1 + slope * (fps / first.0).ln())
}

/// 生成第一次编码的参数
pub fn plan(input: &Input) -> Plan {
    let content = video_content_size(input.source, input.mode);
    let canvas = canvas_size(content, input.mode);
    let duration = if input.duration > 0.0 { input.duration } else { spec::DEFAULT_DURATION };
    let target = target_bytes(input.mode);
    let fps = input.fps.unwrap_or_else(|| {
        pick_fps(input.source_fps, input.speed, |fps| {
            let share = (bits_per_pixel(target, duration, canvas, fps) - BROKEN_BPP) / (CLEAN_BPP - BROKEN_BPP);
            BROKEN + (CLEAN - BROKEN) * share
        })
    });
    let bpp = bits_per_pixel(target, duration, canvas, fps);
    let bitrate = bitrate_kbps(target, duration);
    let name = match input.speed {
        ..0.05 => tr!("静止"),
        ..0.5 => tr!("中运动"),
        _ => tr!("高运动"),
    };
    let motion_label = format!("{name} {}", fixed(input.speed, 2));
    Plan {
        content,
        canvas,
        source_fps: input.source_fps,
        fps,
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
        let note = if state.overshoots < 2 {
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
        assert_eq!([60.0, 50.0, 48.0, 30.0, 24.0, 0.0].map(highest_fps), [30.0, 25.0, 24.0, 30.0, 24.0, 30.0]);
    }

    #[test]
    fn faster_motion_needs_more_frames() {
        let floors = |source| [0.0, 0.1, 0.3, 0.83, 1.05, 1.5, 9.0].map(|speed| lowest_smooth(source, speed));
        assert_eq!(floors(30.0), [12.0, 12.0, 15.0, 15.0, 20.0, 30.0, 30.0]);
        assert_eq!(floors(60.0), floors(30.0));
        // 原生 10 帧的不升帧，25 帧的不降到 24
        assert_eq!(floors(10.0), [10.0; 7]);
        assert_eq!(floors(25.0)[6], 25.0);
    }

    #[test]
    fn trials_settle_the_frame_rate() {
        let settle = |speed, high, low: f64| match second_try(30.0, speed, high) {
            None => 30.0,
            Some(f) => settle_fps(30.0, speed, (30.0, high), (f, low)),
        };
        // 最高帧率就清楚，不用取舍
        assert_eq!(settle(0.8, 95.0, 0.0), 30.0);
        // 降到不显得卡的那档还不够清楚：停在那里
        assert_eq!((second_try(30.0, 0.83, 70.0), settle(0.83, 70.0, 84.0)), (Some(15.0), 15.0));
        // 那档还有富余：加到刚好清楚
        assert_eq!(settle(0.83, 84.0, 92.0), 20.0);
        // 动得快的不能降太多，除非糊得明显
        assert_eq!(settle(1.05, 72.0, 79.0), 20.0);
        assert_eq!((second_try(30.0, 1.05, 68.0), settle(1.05, 68.0, 74.0)), (Some(15.0), 20.0));
        assert_eq!(settle(1.05, 66.0, 70.0), 15.0);
        assert_eq!((second_try(30.0, 1.5, 50.0), settle(1.5, 50.0, 67.0)), (Some(15.0), 15.0));
        assert_eq!(settle(1.5, 45.0, 60.0), 12.0);
        assert_eq!(second_try(10.0, 1.5, 50.0), None);
    }

    #[test]
    fn frame_rate_without_trials() {
        let fps = |source, duration, speed| plan(&Input { speed, ..input(source, 30.0, duration) }).fps;
        let short = plan(&input(HD, 30.0, 3.0));
        assert_eq!(short.fps, 30.0);
        assert!(short.constant_quality); // ≤4 秒且 bpp ≥ 0.10
        assert_eq!(short.crf, 18);
        assert!(short.two_pass);
        assert_eq!([3.0, 5.0, 8.0].map(|d| fps(SQ, d, 0.5)), [24.0, 15.0, 15.0]);
        assert_eq!(fps(SQ, 20.0, 0.5), 12.0, "实在装不下时再低一档");
        assert_eq!(plan(&Input { fps: Some(20.0), ..input(SQ, 30.0, 3.0) }).fps, 20.0);
        assert_eq!(plan(&input(Size::new(480, 480), 10.0, 3.0)).fps, 10.0);
        assert!(!plan(&input(SQ, 30.0, 10.0)).constant_quality);
    }

    #[test]
    fn summary_reports_what_was_used() {
        let p = plan(&Input { speed: 0.83, fps: Some(15.0), ..input(SQ, 30.0, 8.0) });
        let kbps = p.bitrate_kbps;
        assert!(p.summary(p.fps, kbps).contains(&format!("30→15fps | 高运动 0.83 | ABR {kbps}kbps bpp=0.")));
        // 重试后写的是实际的帧率、码率
        assert!(p.summary(12.0, 200).contains("30→12fps") && p.summary(12.0, 200).contains("ABR 200kbps"));
        let label = |speed| plan(&Input { speed, ..input(SQ, 30.0, 3.0) }).motion_label;
        assert_eq!([0.0, 0.3].map(label), ["静止 0.00", "中运动 0.30"]);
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
    fn retry_third_overshoot_drops_fps() {
        let p = plan(&input(HD, 30.0, 5.0));
        let mut s = state(24.0, 340, 2, 2);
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
