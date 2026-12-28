//! Telegram 官方规格与本工具的规划常量。

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputMode {
    /// 标准贴纸，长边 512
    #[default]
    Sticker,
    /// 自定义表情，100×100
    Emoji,
    // 以下是 Telegram 以外的平台，要求见 platforms.rs
    Wechat,
    Qq,
    Whatsapp,
    Line,
    Discord,
    /// 不针对某个平台的 GIF
    Gif,
}

impl OutputMode {
    /// 一个包最多放多少个；没有上限时为 None
    pub fn set_limit(self) -> Option<usize> {
        match self {
            OutputMode::Sticker => Some(STICKER_SET_LIMIT),
            OutputMode::Emoji => Some(EMOJI_SET_LIMIT),
            OutputMode::Wechat | OutputMode::Line => Some(24),
            OutputMode::Whatsapp => Some(30),
            OutputMode::Qq | OutputMode::Discord | OutputMode::Gif => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EncodePreset {
    /// 两遍编码 + 轻度降噪
    #[default]
    Quality,
    /// 单遍、不加滤镜
    Fast,
}

/// 体积不够用时先保什么
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    /// 画质、流畅各编一份比一比，用看起来更好的。旧的“均衡”也读成这个
    #[default]
    #[serde(alias = "balanced")]
    Auto,
    /// 画质
    Detail,
    /// 流畅
    Motion,
}

impl Priority {
    pub const ALL: [Priority; 3] = [Priority::Auto, Priority::Detail, Priority::Motion];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CropAspect {
    #[default]
    Square,
    Free,
    Original,
    Landscape16x9,
    Classic4x3,
    Portrait9x16,
}

impl CropAspect {
    pub const ALL: [CropAspect; 6] = [
        CropAspect::Square,
        CropAspect::Free,
        CropAspect::Original,
        CropAspect::Landscape16x9,
        CropAspect::Classic4x3,
        CropAspect::Portrait9x16,
    ];
}

pub const STICKER_SIDE: i32 = 512;
pub const EMOJI_SIDE: i32 = 100;

pub const STICKER_VIDEO_LIMIT: u64 = 256 * 1024;
pub const STICKER_STATIC_LIMIT: u64 = 512 * 1024;
pub const EMOJI_LIMIT: u64 = 64 * 1024;
/// 视频规划时留一点余量，硬上限仍是上面的值
pub const STICKER_VIDEO_TARGET: u64 = 252 * 1024;
pub const EMOJI_VIDEO_TARGET: u64 = 60 * 1024;

/// 一个贴纸包、一个自定义表情包最多放多少个
pub const STICKER_SET_LIMIT: usize = 120;
pub const EMOJI_SET_LIMIT: usize = 200;

pub const MAX_FPS: f64 = 30.0;
pub const OFFICIAL_MAX_DURATION: f64 = 3.0;
pub const PATCHED_DURATION: f64 = 2.99;
pub const DEFAULT_DURATION: f64 = 3.0;

pub const MAX_KEYWORDS: usize = 20;
pub const MAX_KEYWORD_CHARS: usize = 64;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_priority_reads_as_auto() {
        let read = |text| serde_json::from_str::<Priority>(text).unwrap();
        assert_eq!([read("\"auto\""), read("\"balanced\""), read("\"motion\"")], [Priority::Auto, Priority::Auto, Priority::Motion]);
    }
}
