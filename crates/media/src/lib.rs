//! 视频引擎。`unsafe` 只出现在 `av`（FFmpeg）和 `webp`（libwebp）两个模块里。

mod animation;
mod audio;
pub mod av;
pub mod compare;
pub mod encoder;
pub mod export;
pub mod ffi;
mod judge;
mod motion;
mod palette;
mod platform;
pub mod player;
pub mod probe;
pub mod reader;
pub mod render;
pub mod sheet;
pub mod stills;
mod timeline;
pub mod upscale;
pub mod webp;

pub use av::{Cancel, Error, Result};

/// 新的取消标志
pub fn cancel_flag() -> Cancel {
    Cancel::default()
}
