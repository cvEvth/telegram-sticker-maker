//! 贴纸规则核心：纯计算，不调用 FFmpeg，不碰界面。

pub mod ai_emoji;
pub mod crop_math;
pub mod encode_plan;
pub mod filter_graph;
pub mod format;
pub mod i18n;
pub mod image_headers;
pub mod keywords;
pub mod media_kinds;
pub mod model;
pub mod mosaic;
pub mod output_naming;
pub mod platforms;
pub mod spec;
pub mod timeline;
pub mod webm_duration;
