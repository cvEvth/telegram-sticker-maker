//! 写 GIF 和 APNG。相邻两帧只存变化的部分。

use tsm_core::model::Size;
use tsm_core::tr;

use crate::av::{Error, Result};
use crate::palette::{Palette, Pixel, unpremultiply};

/// 一帧里要更新的矩形
struct Patch<T> {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    data: Vec<T>,
    /// 显示到第几个刻度为止
    until: u32,
    /// GIF：显示完把矩形清空；APNG：叠加在原画面上，而不是替换
    flag: bool,
}

/// 包住所有符合条件的像素的矩形
fn bounds(size: Size, mut hit: impl FnMut(usize) -> bool) -> Option<(usize, usize, usize, usize)> {
    let (w, h) = (size.w as usize, size.h as usize);
    let mut found: Option<(usize, usize, usize, usize)> = None;
    for y in 0..h {
        for x in 0..w {
            if hit(y * w + x) {
                found = Some(found.map_or((x, y, x, y), |(l, t, r, _)| (l.min(x), t, r.max(x), y)));
            }
        }
    }
    found.map(|(l, t, r, b)| (l, t, r - l + 1, b - t + 1))
}

fn cut<T>(size: Size, (x, y, w, h): (usize, usize, usize, usize), pick: impl Fn(usize) -> T) -> Vec<T> {
    let row = size.w as usize;
    (y..y + h).flat_map(|v| (x..x + w).map(move |u| v * row + u)).map(pick).collect()
}

fn failed(e: impl std::fmt::Display) -> Error {
    Error::new(tr!("编码失败: {reason}", reason = e), 0)
}

// ------------------------------------------------------------------ GIF

pub struct Gif {
    size: Size,
    palette: Palette,
    /// 与已显示的颜色相差不超过这么多就不更新
    tolerance: u8,
    shown: Vec<u8>,
    first: Vec<Pixel>,
    /// 要等看到下一帧，才知道显示完要不要清空
    waiting: Option<(Vec<Pixel>, u32)>,
    patches: Vec<Patch<u8>>,
}

impl Gif {
    pub fn new(size: Size, palette: Palette, tolerance: u8) -> Self {
        let shown = vec![0; size.w as usize * size.h as usize];
        Self { size, palette, tolerance, shown, first: Vec::new(), waiting: None, patches: Vec::new() }
    }

    /// 透明度只能是 0 或 255；`until`：显示到第几个百分之一秒
    pub fn add(&mut self, frame: Vec<Pixel>, until: u32) {
        if self.first.is_empty() {
            self.first = frame.clone();
        }
        if let Some((current, end)) = self.waiting.take() {
            self.emit(&current, end, &frame);
        }
        self.waiting = Some((frame, until));
    }

    fn emit(&mut self, frame: &[Pixel], until: u32, next: &[Pixel]) {
        let width = self.size.w as usize;
        let mut target = Vec::with_capacity(frame.len());
        for (i, &p) in frame.iter().enumerate() {
            let old = self.shown[i];
            let keep = old != 0 && p[3] != 0 && self.palette.distance(old, p) <= self.tolerance;
            target.push(if keep { old } else { self.palette.index(p, i % width, i / width) });
        }
        // 有画面的地方下一帧变成透明：GIF 只能靠清空做到
        let vanish = |i: usize| target[i] != 0 && next[i][3] == 0;
        let start = self.patches.is_empty();
        let changed = bounds(self.size, |i| start || target[i] != self.shown[i] || vanish(i));
        let clear = (0..target.len()).any(vanish);
        let Some(area) = changed else {
            self.patches.last_mut().unwrap().until = until;
            return;
        };
        let data = cut(self.size, area, |i| if target[i] == self.shown[i] { 0 } else { target[i] });
        let (x, y, w, h) = area;
        self.patches.push(Patch { x, y, w, h, data, until, flag: clear });
        self.shown = target;
        if clear {
            cut(self.size, area, |i| i).into_iter().for_each(|i| self.shown[i] = 0);
        }
    }

    pub fn finish(mut self) -> Result<Vec<u8>> {
        // 循环回第一帧时同样要清空
        if let Some((current, end)) = self.waiting.take() {
            let first = std::mem::take(&mut self.first);
            self.emit(&current, end, &first);
        }
        let colors: Vec<u8> = self.palette.colors.iter().flat_map(|c| [c[0], c[1], c[2]]).collect();
        let (w, h) = (self.size.w as u16, self.size.h as u16);
        let mut out = gif::Encoder::new(Vec::new(), w, h, &colors).map_err(failed)?;
        if self.patches.len() > 1 {
            out.set_repeat(gif::Repeat::Infinite).map_err(failed)?;
        }
        let mut from = 0;
        for p in self.patches {
            let frame = gif::Frame {
                delay: (p.until - from) as u16,
                dispose: if p.flag { gif::DisposalMethod::Background } else { gif::DisposalMethod::Keep },
                transparent: Some(0),
                left: p.x as u16,
                top: p.y as u16,
                width: p.w as u16,
                height: p.h as u16,
                buffer: p.data.into(),
                ..Default::default()
            };
            from = p.until;
            out.write_frame(&frame).map_err(failed)?;
        }
        out.into_inner().map_err(failed)
    }
}

// ------------------------------------------------------------------ APNG

pub struct Apng {
    size: Size,
    /// None = 真彩色
    palette: Option<Palette>,
    tolerance: u8,
    /// 每秒几个刻度
    clock: u16,
    /// 没有变化的帧并进上一帧
    merge: bool,
    indexed: Track<u8>,
    full: Track<Pixel>,
}

struct Track<T> {
    shown: Vec<T>,
    patches: Vec<Patch<T>>,
}

impl<T: Copy + PartialEq + Default> Track<T> {
    fn push(&mut self, size: Size, target: Vec<T>, until: u32, merge: bool, opaque: impl Fn(T) -> bool) {
        let start = self.patches.is_empty();
        let changed = |i: usize| start || target[i] != self.shown[i];
        let area = match bounds(size, changed) {
            Some(area) => area,
            None if merge => {
                self.patches.last_mut().unwrap().until = until;
                return;
            }
            None => (0, 0, 1, 1),
        };
        let over = !start && cut(size, area, |i| !changed(i) || opaque(target[i])).into_iter().all(|ok| ok);
        let data = cut(size, area, |i| if over && !changed(i) { T::default() } else { target[i] });
        let (x, y, w, h) = area;
        self.patches.push(Patch { x, y, w, h, data, until, flag: over });
        self.shown = target;
    }
}

impl Apng {
    pub fn new(size: Size, palette: Option<Palette>, tolerance: u8, clock: u16, merge: bool) -> Self {
        let (indexed, full) = (Track { shown: Vec::new(), patches: Vec::new() }, Track { shown: Vec::new(), patches: Vec::new() });
        Self { size, palette, tolerance, clock, merge, indexed, full }
    }

    pub fn add(&mut self, frame: &[Pixel], until: u32) {
        let Some(palette) = &mut self.palette else {
            let target = frame.iter().map(|&p| unpremultiply(p)).collect();
            self.full.push(self.size, target, until, self.merge, |p: Pixel| p[3] == 255);
            return;
        };
        let width = self.size.w as usize;
        let mut target = Vec::with_capacity(frame.len());
        for (i, &p) in frame.iter().enumerate() {
            let old = self.indexed.shown.get(i).copied().unwrap_or(0);
            let keep = old != 0 && p[3] != 0 && palette.distance(old, p) <= self.tolerance;
            target.push(if keep { old } else { palette.index(p, i % width, i / width) });
        }
        self.indexed.push(self.size, target, until, self.merge, |i| palette.colors[usize::from(i)][3] == 255);
    }

    /// `plays`：播放几遍，0 = 一直循环
    pub fn finish(self, plays: u32) -> Result<Vec<u8>> {
        match &self.palette {
            None => write_png(self.size, None, self.clock, plays, self.full.patches, |d| d.as_flattened().to_vec()),
            Some(p) => {
                let colors: Vec<Pixel> = p.colors.iter().map(|&c| unpremultiply(c)).collect();
                write_png(self.size, Some(&colors), self.clock, plays, self.indexed.patches, <[u8]>::to_vec)
            }
        }
    }
}

fn write_png<T>(
    size: Size,
    palette: Option<&[Pixel]>,
    clock: u16,
    plays: u32,
    patches: Vec<Patch<T>>,
    bytes: impl Fn(&[T]) -> Vec<u8>,
) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    let mut encoder = png::Encoder::new(&mut data, size.w as u32, size.h as u32);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::High);
    encoder.set_color(if palette.is_some() { png::ColorType::Indexed } else { png::ColorType::Rgba });
    if let Some(colors) = palette {
        encoder.set_palette(colors.iter().flat_map(|c| [c[0], c[1], c[2]]).collect::<Vec<u8>>());
        encoder.set_trns(colors.iter().map(|c| c[3]).collect::<Vec<u8>>());
        encoder.set_filter(png::Filter::NoFilter);
    }
    let animated = patches.len() > 1;
    if animated {
        encoder.set_animated(patches.len() as u32, plays).map_err(failed)?;
    }
    let mut writer = encoder.write_header().map_err(failed)?;
    let mut from = 0;
    for p in &patches {
        if animated {
            // 先归位再改尺寸，中途才不会超出画面
            writer.set_frame_position(0, 0).map_err(failed)?;
            writer.set_frame_dimension(p.w as u32, p.h as u32).map_err(failed)?;
            writer.set_frame_position(p.x as u32, p.y as u32).map_err(failed)?;
            writer.set_frame_delay((p.until - from) as u16, clock).map_err(failed)?;
            writer.set_blend_op(if p.flag { png::BlendOp::Over } else { png::BlendOp::Source }).map_err(failed)?;
        }
        from = p.until;
        writer.write_image_data(&bytes(&p.data)).map_err(failed)?;
    }
    writer.finish().map_err(failed)?;
    Ok(data)
}

/// 静态 PNG，画面为 RGBA
pub fn still_png(rgba: &[u8], size: Size) -> Result<Vec<u8>> {
    let data = rgba.as_chunks::<4>().0.iter().map(|&p| if p[3] == 0 { [0; 4] } else { p }).collect();
    let (w, h) = (size.w as usize, size.h as usize);
    let patch = Patch { x: 0, y: 0, w, h, data, until: 0, flag: false };
    write_png(size, None, 1, 0, vec![patch], |d: &[Pixel]| d.as_flattened().to_vec())
}
