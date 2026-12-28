//! 写 GIF 和 APNG。相邻两帧只存变化的部分，还可以用看不太出来的误差换更小的体积。

use tsm_core::model::Size;
use tsm_core::tr;

use crate::av::{Error, Result};
use crate::palette::{Palette, Pixel, unpremultiply};

/// 画面允许有多少误差，单位是 0~255 的颜色差
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Loss {
    /// 与正在显示的颜色只差这么多时不更新
    pub hold: u8,
    /// 换成差这么多以内的颜色能压得更小时就换
    pub swap: u8,
}

/// 眼睛对绿色最敏感，对蓝色最不敏感
fn difference(a: Pixel, b: Pixel) -> u32 {
    let d = |c: usize| {
        let v = i32::from(a[c]) - i32::from(b[c]);
        (v * v) as u32
    };
    2 * d(0) + 4 * d(1) + d(2) + 7 * d(3)
}

/// 每个像素周围有多少纹理。平整的地方一点杂点、残影都显眼，草地、头发这类地方看不出来
fn texture(frame: &[Pixel], size: Size) -> Vec<f32> {
    let (w, h) = (size.w as usize, size.h as usize);
    let luma = |p: Pixel| (2 * i32::from(p[0]) + 5 * i32::from(p[1]) + i32::from(p[2])) / 8;
    // 与右边、下边相差多少
    let edges: Vec<f32> = (0..w * h)
        .map(|i| {
            let here = luma(frame[i]);
            let right = if i % w + 1 < w { (luma(frame[i + 1]) - here).abs() } else { 0 };
            let below = if i + w < w * h { (luma(frame[i + w]) - here).abs() } else { 0 };
            (right + below) as f32 / 2.0
        })
        .collect();
    // 7×7 范围内的平均，横竖各做一次
    let average = |from: &[f32], count: usize, lines: usize, step: usize, jump: usize| {
        let mut out = vec![0.0; from.len()];
        for line in 0..lines {
            let at = |k: usize| line * jump + k * step;
            for k in 0..count {
                let near = k.saturating_sub(3)..(k + 4).min(count);
                out[at(k)] = near.clone().map(|n| from[at(n)]).sum::<f32>() / near.len() as f32;
            }
        }
        out
    };
    let rows = average(&edges, w, h, 1, w);
    average(&rows, h, w, w, 1)
}

/// 允许差 `level` 时，这个像素最多差多少（[`difference`] 的单位）。平整的地方收紧，纹理多的地方放宽
fn allowed(level: u8, texture: f32) -> u32 {
    let level = f32::from(level) * (0.25 + texture / 8.0).min(1.5);
    (7.0 * level * level) as u32
}

/// 原片的颜色只变了这么一点，就当作没变，免得每帧都为噪点更新
fn unchanged(hold: u8, texture: f32) -> u32 {
    if hold == 0 { 0 } else { allowed(hold / 2, texture).max(7 * 2 * 2) }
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

struct GifPatch {
    area: (usize, usize, usize, usize),
    /// 压缩好的数据
    data: Vec<u8>,
    /// 与全局颜色表不同时才有
    colors: Option<Vec<u8>>,
    /// 显示到第几个百分之一秒为止
    until: u32,
    /// 显示完把矩形清空
    clear: bool,
}

pub struct Gif {
    size: Size,
    loss: Loss,
    palette: Palette,
    colors: Vec<u8>,
    /// 用的是全局颜色表
    global: bool,
    shown: Vec<Pixel>,
    /// 上次更新时原本该是什么颜色
    asked: Vec<Pixel>,
    first: Vec<Pixel>,
    /// 要等看到下一帧，才知道显示完要不要清空
    waiting: Option<(Vec<Pixel>, u32)>,
    patches: Vec<GifPatch>,
}

fn table(palette: &Palette) -> Vec<u8> {
    palette.colors.iter().flat_map(|c| [c[0], c[1], c[2]]).collect()
}

impl Gif {
    pub fn new(size: Size, palette: Palette, loss: Loss) -> Self {
        let shown = vec![[0; 4]; size.w as usize * size.h as usize];
        let (colors, asked) = (table(&palette), shown.clone());
        Self { size, loss, palette, colors, global: true, shown, asked, first: Vec::new(), waiting: None, patches: Vec::new() }
    }

    /// 透明度只能是 0 或 255；`until`：显示到第几个百分之一秒；`palette`：从这一帧起换颜色表
    pub fn add(&mut self, frame: Vec<Pixel>, until: u32, palette: Option<Palette>) {
        if self.first.is_empty() {
            self.first = frame.clone();
        }
        if let Some((current, end)) = self.waiting.take() {
            self.emit(&current, end, &frame);
        }
        if let Some(palette) = palette {
            (self.palette, self.global) = (palette, false);
        }
        self.waiting = Some((frame, until));
    }

    fn emit(&mut self, frame: &[Pixel], until: u32, next: &[Pixel]) {
        let start = self.patches.is_empty();
        // 有画面的地方下一帧变成透明：GIF 只能靠清空做到
        let vanish = |i: usize| frame[i][3] != 0 && next[i][3] == 0;
        let texture = texture(frame, self.size);
        let codes = self.plan(frame, &texture);
        let area = bounds(self.size, |i| start || vanish(i) || codes[i] != 0);
        let clear = (0..frame.len()).any(vanish);
        let Some(area) = area else {
            self.patches.last_mut().unwrap().until = until;
            return;
        };
        let data = self.compress(frame, &texture, &codes, area);
        let colors = (!self.global).then(|| table(&self.palette));
        self.patches.push(GifPatch { area, data, colors, until, clear });
        if clear {
            cut(self.size, area, |i| i).into_iter().for_each(|i| self.shown[i] = [0; 4]);
        }
    }

    /// 每个像素用几号颜色，0 = 不用更新。画面没变的地方维持原样，哪怕已有的颜色有误差，否则会闪
    fn plan(&mut self, frame: &[Pixel], texture: &[f32]) -> Vec<u8> {
        let row = self.size.w as usize;
        let mut codes = Vec::with_capacity(frame.len());
        for (i, &want) in frame.iter().enumerate() {
            let old = self.shown[i];
            let close = difference(old, want) <= allowed(self.loss.hold, texture[i]);
            let same = difference(self.asked[i], want) <= unchanged(self.loss.hold, texture[i]);
            let fine = old[3] == want[3] && (want[3] == 0 || close || same);
            let code = if fine { 0 } else { self.palette.index(want, i % row, i / row) };
            codes.push(if self.palette.colors[usize::from(code)] == old { 0 } else { code });
        }
        codes
    }

    /// LZW 压缩。已有的词接得下去、颜色又差得不多时就接着用，多出来的误差补到右边的像素上
    fn compress(&mut self, frame: &[Pixel], texture: &[f32], codes: &[u8], (left, top, w, h): (usize, usize, usize, usize)) -> Vec<u8> {
        let row = self.size.w as usize;
        let mut words = Words::new(self.palette.colors.len());
        for y in top..top + h {
            let mut carry = [0i32; 3];
            for x in left..left + w {
                let i = y * row + x;
                let (want, old, code) = (frame[i], self.shown[i], codes[i]);
                if want[3] == 0 {
                    words.push(0, |_| None);
                    carry = [0; 3];
                    continue;
                }
                let mut aim = want;
                (0..3).for_each(|c| aim[c] = (i32::from(want[c]) + carry[c]).clamp(0, 255) as u8);
                let best = if code == 0 || carry == [0; 3] { code } else { self.palette.index(aim, x, y) };
                let colors = &self.palette.colors;
                let color_of = |code: u8| if code == 0 { old } else { colors[usize::from(code)] };
                let swap = allowed(self.loss.swap, texture[i]);
                let used = words.push(best, |code| {
                    let color = color_of(code);
                    let off = difference(color, aim);
                    (color[3] != 0 && off <= swap).then_some(off)
                });
                let (color, meant) = (color_of(used), color_of(best));
                self.shown[i] = color;
                if best != 0 || used != 0 {
                    self.asked[i] = want;
                }
                carry = std::array::from_fn(|c| (i32::from(meant[c]) - i32::from(color[c])) * 5 / 8);
            }
        }
        words.finish()
    }

    pub fn finish(mut self) -> Result<Vec<u8>> {
        // 循环回第一帧时同样要清空
        if let Some((current, end)) = self.waiting.take() {
            let first = std::mem::take(&mut self.first);
            self.emit(&current, end, &first);
        }
        let (w, h) = (self.size.w as u16, self.size.h as u16);
        let mut out = gif::Encoder::new(Vec::new(), w, h, &self.colors).map_err(failed)?;
        if self.patches.len() > 1 {
            out.set_repeat(gif::Repeat::Infinite).map_err(failed)?;
        }
        let mut from = 0;
        for p in self.patches {
            let (x, y, w, h) = p.area;
            let frame = gif::Frame {
                delay: (p.until - from) as u16,
                dispose: if p.clear { gif::DisposalMethod::Background } else { gif::DisposalMethod::Keep },
                transparent: Some(0),
                left: x as u16,
                top: y as u16,
                width: w as u16,
                height: h as u16,
                palette: p.colors,
                buffer: p.data.into(),
                ..Default::default()
            };
            from = p.until;
            out.write_lzw_pre_encoded_frame(&frame).map_err(failed)?;
        }
        out.into_inner().map_err(failed)
    }
}

/// LZW 的词典和输出
struct Words {
    out: Vec<u8>,
    bits: u32,
    filled: u32,
    clear: u16,
    width: u32,
    /// 每个词最近加入的续词、同一个词的上一个续词、最后一个编号
    child: Vec<u16>,
    sibling: Vec<u16>,
    last: Vec<u8>,
    current: Option<u16>,
}

const NONE: u16 = u16::MAX;

impl Words {
    fn new(colors: usize) -> Self {
        let depth = usize::BITS - (colors.max(4) - 1).leading_zeros();
        let mut words = Self {
            out: vec![depth as u8],
            bits: 0,
            filled: 0,
            clear: 1 << depth,
            width: depth + 1,
            child: Vec::with_capacity(4096),
            sibling: Vec::with_capacity(4096),
            last: Vec::with_capacity(4096),
            current: None,
        };
        words.reset();
        words
    }

    fn reset(&mut self) {
        self.write(self.clear);
        let roots = usize::from(self.clear) + 2;
        self.child.clear();
        self.child.resize(roots, NONE);
        self.sibling.clear();
        self.sibling.resize(roots, NONE);
        self.last.clear();
        self.last.extend((0..roots).map(|i| i as u8));
        self.width = self.clear.trailing_zeros() + 1;
    }

    fn write(&mut self, code: u16) {
        self.bits |= u32::from(code) << self.filled;
        self.filled += self.width;
        while self.filled >= 8 {
            self.out.push(self.bits as u8);
            self.bits >>= 8;
            self.filled -= 8;
        }
    }

    /// 接上一个像素，返回实际用的编号。`best` 是最合适的；`cost` 给出换成别的编号差多少，None = 不能换
    fn push(&mut self, best: u8, cost: impl Fn(u8) -> Option<u32>) -> u8 {
        let Some(current) = self.current else {
            self.current = Some(u16::from(best));
            return best;
        };
        let mut found: Option<(u32, u16)> = None;
        let mut next = self.child[usize::from(current)];
        while next != NONE {
            let code = self.last[usize::from(next)];
            if code == best {
                found = Some((0, next));
                break;
            }
            if let Some(off) = cost(code)
                && found.is_none_or(|(least, _)| off < least)
            {
                found = Some((off, next));
            }
            next = self.sibling[usize::from(next)];
        }
        if let Some((_, word)) = found {
            self.current = Some(word);
            return self.last[usize::from(word)];
        }
        self.write(current);
        let new = self.last.len();
        self.child.push(NONE);
        self.sibling.push(self.child[usize::from(current)]);
        self.last.push(best);
        self.child[usize::from(current)] = new as u16;
        if new == 4095 {
            self.reset();
        } else if new == 1 << self.width {
            self.width += 1;
        }
        self.current = Some(u16::from(best));
        best
    }

    fn finish(mut self) -> Vec<u8> {
        if let Some(current) = self.current {
            self.write(current);
            // 解码的一方这时也会多记一个词，可能要多用一位
            if self.last.len() == 1 << self.width && self.width < 12 {
                self.width += 1;
            }
        }
        self.write(self.clear + 1);
        if self.filled > 0 {
            self.out.push(self.bits as u8);
        }
        self.out
    }
}

// ------------------------------------------------------------------ APNG

/// 一帧里要更新的矩形
struct Patch<T> {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    data: Vec<T>,
    /// 显示到第几个刻度为止
    until: u32,
    /// 叠加在原画面上，而不是替换
    over: bool,
}

pub struct Apng {
    size: Size,
    /// None = 真彩色
    palette: Option<Palette>,
    loss: Loss,
    /// 每秒几个刻度
    clock: u16,
    /// 上次更新时原本该是什么颜色
    asked: Vec<Pixel>,
    indexed: Track<u8>,
    full: Track<Pixel>,
}

#[derive(Default)]
struct Track<T> {
    shown: Vec<T>,
    patches: Vec<Patch<T>>,
}

impl<T: Copy + PartialEq + Default> Track<T> {
    fn push(&mut self, size: Size, target: Vec<T>, until: u32, opaque: impl Fn(T) -> bool) {
        let start = self.patches.is_empty();
        let changed = |i: usize| start || target[i] != self.shown[i];
        // 没有变化也要占一帧，平台按帧数检查
        let area = bounds(size, changed).unwrap_or((0, 0, 1, 1));
        let over = !start && cut(size, area, |i| !changed(i) || opaque(target[i])).into_iter().all(|ok| ok);
        let data = cut(size, area, |i| if over && !changed(i) { T::default() } else { target[i] });
        let (x, y, w, h) = area;
        self.patches.push(Patch { x, y, w, h, data, until, over });
        self.shown = target;
    }
}

impl Apng {
    pub fn new(size: Size, palette: Option<Palette>, loss: Loss, clock: u16) -> Self {
        Self { size, palette, loss, clock, asked: Vec::new(), indexed: Track::default(), full: Track::default() }
    }

    pub fn add(&mut self, frame: &[Pixel], until: u32) {
        let Some(palette) = &mut self.palette else {
            let target = frame.iter().map(|&p| unpremultiply(p)).collect();
            self.full.push(self.size, target, until, |p: Pixel| p[3] == 255);
            return;
        };
        let texture = texture(frame, self.size);
        self.asked.resize(frame.len(), [0; 4]);
        let width = self.size.w as usize;
        let mut target: Vec<u8> = Vec::with_capacity(frame.len());
        for (i, &p) in frame.iter().enumerate() {
            let near = |code: u8, most: u32| {
                let color = palette.colors[usize::from(code)];
                (color[3] == 0) == (p[3] == 0) && difference(color, p) <= most
            };
            let (hold, swap) = (allowed(self.loss.hold, texture[i]), allowed(self.loss.swap, texture[i]));
            let still = unchanged(self.loss.hold, texture[i]);
            let same = (self.asked[i][3] == 0) == (p[3] == 0) && difference(self.asked[i], p) <= still;
            // 与左边、上面的编号相同时压得最小
            let old = self.indexed.shown.get(i).copied();
            let left = (i % width > 0).then(|| target[i - 1]).filter(|&code| near(code, swap));
            let above = (i >= width).then(|| target[i - width]).filter(|&code| near(code, swap));
            let keep = old.filter(|&code| same || near(code, hold));
            let best = palette.index(p, i % width, i / width);
            let code = keep.or(old.filter(|&code| code == best)).or(left).or(above).unwrap_or(best);
            if keep.is_none() {
                self.asked[i] = p;
            }
            target.push(code);
        }
        self.indexed.push(self.size, target, until, |i| palette.colors[usize::from(i)][3] == 255);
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
            writer.set_blend_op(if p.over { png::BlendOp::Over } else { png::BlendOp::Source }).map_err(failed)?;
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
    let patch = Patch { x: 0, y: 0, w, h, data, until: 0, over: false };
    write_png(size, None, 1, 0, vec![patch], |d: &[Pixel]| d.as_flattened().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::Histogram;

    /// 会动的渐变加一点噪点，每帧 `w`×`h`
    fn picture(w: usize, h: usize, n: usize) -> Vec<Pixel> {
        (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                let noise = (i * 7919 + n * 104_729) % 11;
                if x < 4 { [0; 4] } else { [(x * 3 + n * 5) as u8, (y * 4 + noise) as u8, (noise * 9) as u8, 255] }
            })
            .collect()
    }

    fn encode(w: usize, h: usize, count: usize, colors: usize, loss: Loss) -> Vec<u8> {
        let mut histogram = Histogram::default();
        (0..count).for_each(|n| histogram.add(&picture(w, h, n)));
        let mut out = Gif::new(Size::new(w as i32, h as i32), histogram.palette(colors), loss);
        (0..count).for_each(|n| out.add(picture(w, h, n), n as u32 * 5 + 5, (n == 2).then(|| histogram.palette(colors / 2))));
        out.finish().unwrap()
    }

    fn worst_error(data: &[u8], w: usize, h: usize) -> (usize, f64) {
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut reader = options.read_info(data).unwrap();
        let mut shown = vec![[0u8; 4]; w * h];
        let (mut n, mut worst) = (0, 0.0f64);
        while let Some(f) = reader.read_next_frame().unwrap() {
            for (i, p) in f.buffer.as_chunks::<4>().0.iter().enumerate().filter(|(_, p)| p[3] != 0) {
                shown[(usize::from(f.top) + i / usize::from(f.width)) * w + usize::from(f.left) + i % usize::from(f.width)] = *p;
            }
            // 没有变化的帧并进了上一帧
            n += usize::from(f.delay) / 5;
            let want = picture(w, h, n - 1);
            assert!(shown.iter().zip(&want).all(|(a, b)| a[3] == b[3]), "第 {n} 帧透明的地方不对");
            let sum: u64 = shown.iter().zip(&want).map(|(a, b)| u64::from(difference(*a, *b))).sum();
            worst = worst.max((sum as f64 / 7.0 / (w * h) as f64).sqrt());
        }
        (n, worst)
    }

    /// 各种词典大小、写满重来、码宽变化的边界都要能被别的解码器读出来
    #[test]
    fn gif_words_decode_everywhere() {
        for colors in [2, 4, 5, 16, 17, 64, 200, 256] {
            for (w, h) in [(5, 1), (37, 23), (160, 120)] {
                for swap in [0, 12, 40] {
                    let data = encode(w, h, 4, colors, Loss { hold: swap / 2, swap });
                    assert_eq!(worst_error(&data, w, h).0, 4, "{colors} 色 {w}x{h} {swap}");
                }
            }
        }
    }

    #[test]
    fn more_loss_means_smaller_files() {
        let mut last = (usize::MAX, 0.0);
        for level in [0, 6, 14, 28] {
            let data = encode(160, 120, 4, 256, Loss { hold: level / 2, swap: level });
            let (_, error) = worst_error(&data, 160, 120);
            println!("{level}: {} 字节，误差 {error:.1}", data.len());
            assert!(data.len() < last.0 && error < f64::from(level) + 16.0);
            last = (data.len(), error);
        }
    }
}
