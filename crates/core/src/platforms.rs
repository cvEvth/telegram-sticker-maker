//! 各平台对贴纸的要求。Telegram 的规则另见 [`crate::encode_plan`]。

use crate::encode_plan::highest_fps;
use crate::format::{fixed, trim_zeros};
use crate::model::Size;
use crate::spec::{self, OutputMode, Priority};
use crate::tr;

/// 动态贴纸的文件格式
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Gif,
    Apng,
    Webp,
}

/// 画面放进多大的地方
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    /// 尺寸固定，四周透明填充
    Exact(i32, i32),
    /// 放大或缩小到顶住边框，不填充
    Within(i32, i32),
    /// 长边不超过这么多，不放大；体积超限时还可以再缩小
    AtMost(i32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub format: Format,
    pub motion: Fit,
    pub motion_limit: u64,
    pub still: Fit,
    pub still_limit: u64,
    /// 动态贴纸最长几秒；0 = 不限
    pub max_seconds: f64,
    /// 时长必须是整数秒，且循环播放的总时长也不超过 `max_seconds`
    pub whole_seconds: bool,
    pub min_frames: usize,
    pub max_frames: usize,
}

const KB: u64 = 1024;

impl OutputMode {
    /// 顺序与底栏的菜单一致
    pub const ALL: [OutputMode; 8] = [
        OutputMode::Sticker,
        OutputMode::Emoji,
        OutputMode::Wechat,
        OutputMode::Qq,
        OutputMode::Whatsapp,
        OutputMode::Line,
        OutputMode::Discord,
        OutputMode::Gif,
    ];

    /// Telegram 以外的平台
    pub fn target(self) -> Option<Target> {
        let base = Target {
            format: Format::Gif,
            motion: Fit::AtMost(spec::STICKER_SIDE),
            motion_limit: 5000 * KB,
            still: Fit::AtMost(spec::STICKER_SIDE),
            still_limit: 5000 * KB,
            max_seconds: 0.0,
            whole_seconds: false,
            min_frames: 1,
            max_frames: usize::MAX,
        };
        Some(match self {
            OutputMode::Sticker | OutputMode::Emoji => return None,
            // 微信表情开放平台：240×240，512 KB 以内
            OutputMode::Wechat => {
                let fit = Fit::Exact(240, 240);
                Target { motion: fit, still: fit, motion_limit: 500 * KB, still_limit: 500 * KB, ..base }
            }
            // 没有公开的规定：尺寸取表情商城的 300 像素，体积是自己定的
            OutputMode::Qq => {
                let fit = Fit::AtMost(300);
                Target { motion: fit, still: fit, motion_limit: 1000 * KB, still_limit: 1000 * KB, ..base }
            }
            OutputMode::Whatsapp => {
                let fit = Fit::Exact(512, 512);
                Target {
                    format: Format::Webp,
                    motion: fit,
                    still: fit,
                    motion_limit: 500 * KB,
                    still_limit: 100 * KB,
                    max_seconds: 10.0,
                    ..base
                }
            }
            OutputMode::Line => Target {
                format: Format::Apng,
                motion: Fit::Within(320, 270),
                still: Fit::Within(370, 320),
                motion_limit: 1_000_000,
                still_limit: 1_000_000,
                max_seconds: 4.0,
                whole_seconds: true,
                min_frames: 5,
                max_frames: 20,
            },
            OutputMode::Discord => {
                let fit = Fit::Exact(320, 320);
                Target {
                    format: Format::Apng,
                    motion: fit,
                    still: fit,
                    motion_limit: 512_000,
                    still_limit: 512_000,
                    max_seconds: 5.0,
                    ..base
                }
            }
            OutputMode::Gif => base,
        })
    }

    /// 单张的体积上限
    pub fn size_limit(self, video: bool) -> u64 {
        match (self.target(), video) {
            (Some(t), true) => t.motion_limit,
            (Some(t), false) => t.still_limit,
            (None, true) => crate::encode_plan::video_limit_bytes(self),
            (None, false) => crate::encode_plan::static_limit_bytes(self),
        }
    }

    pub fn extension(self, video: bool) -> &'static str {
        match (self.target().map(|t| t.format), video) {
            (None, true) => "webm",
            (None | Some(Format::Webp), _) => "webp",
            (Some(Format::Gif), true) => "gif",
            (Some(_), false) if self == OutputMode::Gif => "gif",
            _ => "png",
        }
    }

    pub fn name(self) -> String {
        match self {
            OutputMode::Sticker => tr!("Telegram 贴纸"),
            OutputMode::Emoji => tr!("Telegram 表情"),
            OutputMode::Wechat => tr!("微信"),
            OutputMode::Qq => "QQ".into(),
            OutputMode::Whatsapp => "WhatsApp".into(),
            OutputMode::Line => "LINE".into(),
            OutputMode::Discord => "Discord".into(),
            OutputMode::Gif => tr!("通用 GIF"),
        }
    }

    /// "240×240 GIF"
    pub fn size_label(self) -> String {
        let Some(t) = self.target() else {
            return if self == OutputMode::Emoji { "100×100 WebM" } else { "512 WebM" }.into();
        };
        let format = match t.format {
            Format::Gif => "GIF",
            Format::Apng => "APNG",
            Format::Webp => "WebP",
        };
        match t.motion {
            Fit::Exact(w, h) | Fit::Within(w, h) => format!("{w}×{h} {format}"),
            Fit::AtMost(side) => format!("≤{side} {format}"),
        }
    }

    /// 默认位置下的子文件夹
    pub fn folder(self) -> &'static str {
        match self {
            OutputMode::Sticker => "sticker",
            OutputMode::Emoji => "emoji",
            OutputMode::Wechat => "wechat",
            OutputMode::Qq => "qq",
            OutputMode::Whatsapp => "whatsapp",
            OutputMode::Line => "line",
            OutputMode::Discord => "discord",
            OutputMode::Gif => "gif",
        }
    }

    /// 压缩包和文件夹名称的开头
    pub fn prefix(self) -> &'static str {
        match self {
            OutputMode::Sticker => "TG_Stickers",
            OutputMode::Emoji => "TG_Emoji",
            OutputMode::Wechat => "WeChat_Stickers",
            OutputMode::Qq => "QQ_Stickers",
            OutputMode::Whatsapp => "WhatsApp_Stickers",
            OutputMode::Line => "LINE_Stickers",
            OutputMode::Discord => "Discord_Stickers",
            OutputMode::Gif => "GIF",
        }
    }
}

impl Fit {
    /// 缩放后的画面和整张的尺寸；`scale` 只对可以再缩小的有效
    pub fn sizes(self, source: Size, scale: f64) -> (Size, Size) {
        let (w, h, most) = match self {
            Fit::Exact(w, h) | Fit::Within(w, h) => (f64::from(w), f64::from(h), f64::INFINITY),
            Fit::AtMost(side) => (f64::from(side) * scale, f64::from(side) * scale, scale),
        };
        let (sw, sh) = (f64::from(source.w.max(1)), f64::from(source.h.max(1)));
        let k = (w / sw).min(h / sh).min(most);
        // 宽高取偶数
        let even = |v: f64, max: f64| (((v / 2.0).round() * 2.0).min((max / 2.0).floor() * 2.0) as i32).max(2);
        let content = Size::new(even(sw * k, w), even(sh * k, h));
        match self {
            Fit::Exact(w, h) => (content, Size::new(w, h)),
            _ => (content, content),
        }
    }

    pub fn can_shrink(self) -> bool {
        matches!(self, Fit::AtMost(_))
    }
}

/// 动画的时间安排
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timing {
    /// 播放一遍的秒数
    pub seconds: f64,
    /// 从原片取多少帧来处理，留下哪些另说
    pub frames: usize,
    /// 播放几遍；0 = 一直循环
    pub plays: u32,
}

/// 减到这么多帧时的取舍
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stage {
    pub frames: usize,
    /// 画面在动的时候平均每秒几帧
    pub fps: f64,
    /// 画质（0~1）低于这么多就宁可再少几帧
    pub least_quality: f64,
}

impl Target {
    /// 片段太长时返回给用户看的原因
    pub fn timing(&self, duration: f64, source_fps: f64) -> Result<Timing, String> {
        let duration = if duration > 0.0 { duration } else { spec::DEFAULT_DURATION };
        let seconds = if self.whole_seconds { duration.round().max(1.0) } else { duration };
        // 多出一两帧的零头不算超
        if self.max_seconds > 0.0 && seconds > self.max_seconds + 0.05 {
            return Err(tr!("动态贴纸最长 {max} 秒，请截短片段", max = trim_zeros(fixed(self.max_seconds, 1))));
        }
        let frames = ((duration * highest_fps(source_fps) - 1e-3).ceil() as usize).max(self.min_frames);
        let plays = if self.whole_seconds { (self.max_seconds / seconds) as u32 } else { 0 };
        Ok(Timing { seconds, frames, plays })
    }

    /// 从全部留下开始，一步步减帧。`distinct`：有多少张不同的画面；`moving`：画面在动的时间共几秒
    pub fn stages(&self, distinct: usize, moving: f64, priority: Priority) -> Vec<Stage> {
        let most = distinct.clamp(self.min_frames, self.max_frames);
        let mut stages: Vec<Stage> = Vec::new();
        for ratio in KEEP {
            let frames = ((most as f64 * ratio).round() as usize).max(self.min_frames);
            let fps = frames as f64 / moving.max(0.01);
            if stages.last().is_none_or(|s| frames < s.frames && fps >= MIN_FPS) {
                stages.push(Stage { frames, fps, least_quality: priority.least_quality(fps) });
            }
        }
        stages.last_mut().unwrap().least_quality = 0.0;
        stages
    }
}

/// 减帧只按这些比例，留下的帧间隔才均匀
const KEEP: [f64; 7] = [1.0, 2.0 / 3.0, 0.5, 0.4, 1.0 / 3.0, 0.25, 0.2];
/// 画面在动时，减帧最多减到每秒 6 帧；时长常有零头，留一点余地
const MIN_FPS: f64 = 5.5;

impl Priority {
    /// 动得已经这么顺（每秒 `fps` 帧）时，画质至少要有多好；达不到就再减几帧
    pub fn least_quality(self, fps: f64) -> f64 {
        // (每秒帧数, 均衡, 画质优先, 流畅优先)
        const TABLE: [(f64, [f64; 3]); 6] = [
            (6.0, [0.05, 0.40, 0.00]),
            (8.0, [0.15, 0.60, 0.02]),
            (12.0, [0.40, 0.78, 0.10]),
            (15.0, [0.50, 0.85, 0.14]),
            (20.0, [0.62, 0.90, 0.20]),
            (30.0, [0.75, 0.95, 0.30]),
        ];
        let column = match self {
            Priority::Auto | Priority::Balanced => 0,
            Priority::Detail => 1,
            Priority::Motion => 2,
        };
        let after = TABLE.iter().position(|(f, _)| *f >= fps);
        match after {
            Some(0) => TABLE[0].1[column],
            None => TABLE[TABLE.len() - 1].1[column],
            Some(i) => {
                let ((f0, q0), (f1, q1)) = (TABLE[i - 1], TABLE[i]);
                q0[column] + (q1[column] - q0[column]) * (fps - f0) / (f1 - f0)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_sizes() {
        let (wide, small) = (Size::new(1920, 1080), Size::new(100, 50));
        let sizes = |mode: OutputMode, source| mode.target().unwrap().motion.sizes(source, 1.0);
        assert_eq!(sizes(OutputMode::Wechat, wide), (Size::new(240, 136), Size::new(240, 240)));
        assert_eq!(sizes(OutputMode::Whatsapp, small), (Size::new(512, 256), Size::new(512, 512)));
        assert_eq!(sizes(OutputMode::Line, wide), (Size::new(320, 180), Size::new(320, 180)));
        assert_eq!(sizes(OutputMode::Line, Size::new(500, 500)).0, Size::new(270, 270));
        assert_eq!(sizes(OutputMode::Gif, wide).0, Size::new(512, 288));
        assert_eq!(sizes(OutputMode::Gif, small).0, small);
        let gif = OutputMode::Gif.target().unwrap().motion;
        assert_eq!(gif.sizes(wide, 0.5).0, Size::new(256, 144));
        assert_eq!(gif.sizes(small, 0.5).0, Size::new(50, 26));
        assert_eq!(Fit::Exact(240, 240).sizes(Size::new(4000, 1), 1.0).0, Size::new(240, 2));
    }

    #[test]
    fn line_plays_whole_seconds_within_twenty_frames() {
        let line = OutputMode::Line.target().unwrap();
        assert_eq!(line.timing(2.0, 30.0), Ok(Timing { seconds: 2.0, frames: 60, plays: 2 }));
        assert_eq!(line.timing(0.3, 30.0), Ok(Timing { seconds: 1.0, frames: 9, plays: 4 }));
        assert_eq!(line.timing(1.2, 2.0), Ok(Timing { seconds: 1.0, frames: 5, plays: 4 }));
        assert_eq!(line.timing(4.4, 30.0).unwrap().seconds, 4.0);
        assert_eq!(line.timing(4.6, 30.0).unwrap_err(), "动态贴纸最长 4 秒，请截短片段");
        let counts = |distinct, moving| line.stages(distinct, moving, Priority::Balanced).iter().map(|s| s.frames).collect::<Vec<_>>();
        assert_eq!(counts(60, 2.0), [20, 13]);
        assert_eq!(counts(2, 0.4), [5]);
    }

    #[test]
    fn frame_rate_follows_the_source() {
        let discord = OutputMode::Discord.target().unwrap();
        let frames = |fps| discord.timing(2.0, fps).unwrap().frames;
        assert_eq!([60.0, 50.0, 48.0, 30.0, 25.0, 12.0].map(frames), [60, 50, 48, 60, 50, 24]);
        assert!(discord.timing(5.04, 25.0).is_ok() && discord.timing(5.5, 25.0).is_err());
    }

    #[test]
    fn stages_trade_frames_for_quality() {
        let gif = OutputMode::Gif.target().unwrap();
        let stages = |priority| gif.stages(90, 3.0, priority);
        let counts: Vec<_> = stages(Priority::Balanced).iter().map(|s| s.frames).collect();
        assert_eq!(counts, [90, 60, 45, 36, 30, 23, 18]);
        assert_eq!(gif.stages(241, 8.017 + 0.05, Priority::Detail).last().unwrap().frames, 48, "时长有零头也能减到 6 帧");
        for priority in Priority::ALL {
            let all = stages(priority);
            assert!(all.windows(2).all(|w| w[1].least_quality <= w[0].least_quality));
            assert_eq!(all.last().unwrap().least_quality, 0.0, "再也减不动时画质不设下限");
        }
        for fps in [5.0, 8.0, 13.0, 24.0, 60.0] {
            let [auto, balanced, detail, motion] = Priority::ALL.map(|p| p.least_quality(fps));
            assert!(auto == balanced && motion < balanced && balanced < detail, "{fps}");
        }
        assert_eq!(gif.stages(240, 60.0, Priority::Balanced).len(), 1, "本来就慢的不再减");
    }

    #[test]
    fn names_and_extensions() {
        let kinds: Vec<_> = OutputMode::ALL.iter().map(|m| (m.extension(true), m.extension(false))).collect();
        assert_eq!(
            kinds,
            [
                ("webm", "webp"),
                ("webm", "webp"),
                ("gif", "png"),
                ("gif", "png"),
                ("webp", "webp"),
                ("png", "png"),
                ("png", "png"),
                ("gif", "gif")
            ]
        );
        for (i, m) in OutputMode::ALL.iter().enumerate() {
            assert_eq!(*m as usize, i);
            assert!(m.size_limit(true) > 0 && !m.name().is_empty() && !m.size_label().is_empty());
        }
        assert_eq!(OutputMode::Wechat.size_label(), "240×240 GIF");
    }
}
