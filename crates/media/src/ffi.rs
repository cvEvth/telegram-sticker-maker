//! FFmpeg 8 的原始绑定。

#![allow(
    non_camel_case_types,
    non_upper_case_globals,
    non_snake_case,
    dead_code,
    clippy::all,
    unsafe_op_in_unsafe_fn,
    unnecessary_transmutes
)]

#[cfg(windows)]
include!("../ffi/bindings_windows.rs");
#[cfg(not(windows))]
include!(concat!(env!("OUT_DIR"), "/bindings.rs"));

// 函数式宏，bindgen 不会生成
pub const AVERROR_EOF: i32 = -0x2046_4F45;
#[cfg(any(windows, target_os = "linux"))]
pub const AVERROR_EAGAIN: i32 = -11;
#[cfg(target_os = "macos")]
pub const AVERROR_EAGAIN: i32 = -35;
pub const AVERROR_ENOMEM: i32 = -12;
pub const AVERROR_EXIT: i32 = -0x5449_5845;
pub const NOPTS: i64 = i64::MIN;
pub const TIME_BASE_Q: AVRational = AVRational { num: 1, den: 1_000_000 };
