//! 从素材里取静止画面：缩略图、时间轴画面条、发给 AI 的拼图。

use std::path::Path;

use tsm_core::ai_emoji;
use tsm_core::filter_graph::Spec;
use tsm_core::model::{Size, StickerTask};
use tsm_core::spec::EncodePreset;
use tsm_core::tr;

use crate::av::{Cancel, Error, Frame, Result};
use crate::reader::{Options, Reader, Timed};
use crate::render::{Renderer, content_size, preview_sizes, spec_for};

/// 紧密排列的 RGBA 图片
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Picture {
    pub fn from_frame(f: &Frame) -> Self {
        Self { width: f.width() as u32, height: f.height() as u32, rgba: f.packed(4) }
    }

    pub fn save_png(&self, path: &Path) -> std::result::Result<(), String> {
        image::save_buffer(path, &self.rgba, self.width, self.height, image::ExtendedColorType::Rgba8).map_err(|e| e.to_string())
    }
}

/// 等比缩到 `max` 以内，不放大
pub fn fit_within(size: Size, max: Size) -> Size {
    if !size.is_valid() || (size.w <= max.w && size.h <= max.h) {
        return size;
    }
    let k = (f64::from(max.w) / f64::from(size.w)).min(f64::from(max.h) / f64::from(size.h));
    Size::new(((f64::from(size.w) * k).round() as i32).max(1), ((f64::from(size.h) * k).round() as i32).max(1))
}

/// 贴纸成品的样子（已裁切、镜像、圆角），取片段第一帧
pub fn thumbnail(task: &StickerTask, max_side: i32, cancel: &Cancel) -> Result<Picture> {
    let (scale, canvas) = preview_sizes(task, Size::new(max_side, max_side));
    let mut reader = Reader::open(Path::new(&task.input_path), Options { threads: 2, audio: false }, cancel)?;
    let start = if task.info.is_video { task.start() } else { 0.0 };
    let shot = reader.frame_at(start, None)?.ok_or_else(|| Error::new(tr!("无法读取画面"), 0))?;
    let spec = spec_for(task, scale, canvas, EncodePreset::Fast, true);
    let out = Renderer::new(&spec, task, reader.rotation, 1).once(&shot.frame)?;
    Ok(Picture::from_frame(&out))
}

/// 依次取多个时刻的整幅画面，每取到一张就回调；返回 false 停止
pub fn filmstrip(
    path: &Path,
    times: &[f64],
    max: Size,
    source: Size,
    cancel: &Cancel,
    mut each: impl FnMut(usize, Picture) -> bool,
) -> Result<()> {
    let scale = fit_within(source, max);
    let mut reader = Reader::open(path, Options { threads: 4, audio: false }, cancel)?;
    let mut last: Option<(Timed, Picture)> = None;
    for (i, &t) in times.iter().enumerate() {
        let Some(shot) = reader.frame_at(t, last.as_ref().map(|l| &l.0))? else { continue };
        let picture = match &last {
            Some((p, pic)) if p.at == shot.at => pic.clone(),
            _ => {
                let spec = Spec { scale, canvas: scale, preset: EncodePreset::Fast, rgba_output: true, ..Default::default() };
                Picture::from_frame(&Renderer::new(&spec, &StickerTask::default(), reader.rotation, 1).once(&shot.frame)?)
            }
        };
        if !each(i, picture.clone()) {
            break;
        }
        last = Some((shot, picture));
    }
    Ok(())
}

// 尺寸和画质决定每次请求的费用，够看清表情即可
const STRIP_MAX_WIDTH: i32 = 768;
const FRAME_HEIGHT: i32 = 200;
const STATIC_MAX_SIDE: i32 = 256;
const GAP: u32 = 4;
const JPEG_QUALITY: u8 = 80;

/// 发给 AI 的 JPEG：视频取几帧横向拼接，透明处铺白
pub fn ai_image(task: &StickerTask, cancel: &Cancel) -> Result<Vec<u8>> {
    let unreadable = || Error::new(tr!("无法读取画面"), 0);
    let content = content_size(task);
    if !content.is_valid() {
        return Err(Error::new(tr!("无法获取画面尺寸"), 0));
    }
    let video = task.info.is_video;
    let max = if video { Size::new(STRIP_MAX_WIDTH, FRAME_HEIGHT) } else { Size::new(STATIC_MAX_SIDE, STATIC_MAX_SIDE) };
    let (scale, canvas) = preview_sizes(task, max);
    let times: Vec<f64> =
        if video { ai_emoji::sample_times(task.effective_duration()).into_iter().map(|t| task.start() + t).collect() } else { vec![0.0] };

    let mut reader = Reader::open(Path::new(&task.input_path), Options { threads: 2, audio: false }, cancel)?;
    let spec = spec_for(task, scale, canvas, EncodePreset::Fast, true);
    let mut shots: Vec<image::RgbImage> = Vec::new();
    let mut last: Option<Timed> = None;
    for t in times {
        let Some(shot) = reader.frame_at(t, last.as_ref())? else { continue };
        let out = Renderer::new(&spec, task, reader.rotation, 1).once(&shot.frame)?;
        shots.push(on_white(&Picture::from_frame(&out)));
        last = Some(shot);
    }
    if shots.is_empty() {
        return Err(unreadable());
    }
    let mut strip = compose(&shots);
    if strip.width() > STRIP_MAX_WIDTH as u32 {
        let h = (strip.height() * STRIP_MAX_WIDTH as u32 / strip.width()).max(1);
        strip = image::imageops::resize(&strip, STRIP_MAX_WIDTH as u32, h, image::imageops::FilterType::Triangle);
    }
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY)
        .encode_image(&strip)
        .map_err(|_| Error::new(tr!("无法编码 JPEG"), 0))?;
    Ok(jpeg)
}

/// 透明处铺白，去掉透明通道
pub fn flatten(rgba: &[u8]) -> Vec<u8> {
    let blend = |c: &[u8; 4]| {
        let a = u32::from(c[3]);
        [c[0], c[1], c[2]].map(|v| ((u32::from(v) * a + 255 * (255 - a) + 127) / 255) as u8)
    };
    rgba.as_chunks::<4>().0.iter().flat_map(blend).collect()
}

fn on_white(p: &Picture) -> image::RgbImage {
    image::RgbImage::from_raw(p.width, p.height, flatten(&p.rgba)).expect("像素数量与尺寸一致")
}

fn compose(shots: &[image::RgbImage]) -> image::RgbImage {
    let width = shots.iter().map(|s| s.width()).sum::<u32>() + GAP * (shots.len() as u32 - 1);
    let height = shots.iter().map(|s| s.height()).max().unwrap_or(1);
    let mut strip = image::RgbImage::from_pixel(width, height, image::Rgb([0x80; 3]));
    let mut x = 0;
    for s in shots {
        image::imageops::replace(&mut strip, s, i64::from(x), i64::from((height - s.height()) / 2));
        x += s.width() + GAP;
    }
    strip
}
