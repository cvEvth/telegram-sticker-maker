//! 解析素材信息。

use std::path::Path;

use csm_core::format::normalize_frame_rate;
use csm_core::image_headers;
use csm_core::media_kinds::{MediaKind, classify, is_webp_animation_format};
use csm_core::model::MediaInfo;
use csm_core::tr;

use crate::av::Input;
use crate::reader::load_still;

fn usable(fps: f64) -> bool {
    fps > 0.0 && fps <= 240.0
}

/// 失败时返回给用户看的原因
pub fn probe(path: &Path) -> Result<MediaInfo, String> {
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file()).ok_or_else(|| tr!("文件不存在"))?;
    let mut info = MediaInfo {
        file_name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        file_size: meta.len(),
        ..Default::default()
    };
    let kind = classify(path);
    if kind == MediaKind::Unsupported {
        return Err(tr!("不支持的文件格式"));
    }
    info.is_video = kind != MediaKind::StaticImage;
    info.is_animated_image = kind == MediaKind::AnimatedImage;
    let header = image_headers::scan_file(path);

    // FFmpeg 不能解码动态 WebP，信息全部来自文件头
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("webp")) && is_webp_animation_format(path) {
        if !header.parsed || header.animated != info.is_animated_image {
            return Err(tr!("无法解析动态 WebP"));
        }
        info.width = header.width;
        info.height = header.height;
        info.has_alpha = header.has_alpha;
        info.duration = header.duration_seconds();
        info.fps = normalize_frame_rate(header.fps());
        info.container = "webp".into();
        info.video_codec = "webp".into();
        return finish(info);
    }

    let cancel = crate::cancel_flag();
    let input = Input::open(path, &cancel)?;
    let grid = input.tile_grid();
    let index = input.video_stream(kind == MediaKind::Video).ok_or_else(|| tr!("未找到视频或图像流"))?;
    let stream = input.stream(index);
    info.container = input.format_name();
    info.video_codec = stream.codec_name();
    info.has_alpha = grid.is_none() && stream.has_alpha();

    let mut rotation = stream.rotation();
    if let Some(g) = &grid {
        (info.width, info.height, rotation) = (g.width, g.height, g.rotation);
    } else if info.is_video {
        (info.width, info.height) = (stream.width(), stream.height());
    } else {
        // JPEG 的方向信息在画面上，要解码才看得到
        let (frame, r) = load_still(path, &cancel)?;
        (info.width, info.height, rotation) = (frame.width(), frame.height(), r);
    }
    if rotation.swaps_sides() {
        std::mem::swap(&mut info.width, &mut info.height);
    }

    if info.is_video {
        info.duration = if input.duration() > 0.0 { input.duration() } else { stream.duration().max(0.0) };
        let by_count = if info.duration > 0.0 { stream.frames() as f64 / info.duration } else { 0.0 };
        let fps = [stream.avg_fps(), stream.real_fps(), by_count].into_iter().find(|f| usable(*f)).unwrap_or(0.0);
        info.fps = normalize_frame_rate(fps);
    }

    // GIF / PNG / WebP 的透明与动图时长以文件头为准：FFmpeg 的 GIF 解码器总是输出 BGRA，
    // 调色板 PNG 的 tRNS 透明也看不出来
    if header.parsed {
        info.has_alpha = header.has_alpha;
        if info.is_animated_image && header.animated && header.duration_seconds() > 0.0 {
            info.duration = header.duration_seconds();
            info.fps = normalize_frame_rate(header.fps());
        }
    }
    finish(info)
}

fn finish(info: MediaInfo) -> Result<MediaInfo, String> {
    if info.is_valid() { Ok(info) } else { Err(tr!("无法读取画面尺寸")) }
}
