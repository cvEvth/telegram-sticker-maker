//! 给画面加上外观：沿着轮廓的白边、阴影，以及文字。输入是处理好的 RGBA 画面，放到成品正中。

use std::sync::OnceLock;

use tsm_core::look::{BASE, Caption, Look, SHADOW_ALPHA, SHADOW_BLUR, SHADOW_DROP};
use tsm_core::model::Size;

use crate::av::Frame;
use crate::ffi::AV_PIX_FMT_RGBA;
use crate::stills::Picture;

/// 比这更透明的像素不算画面的一部分，免得沿着看不见的杂点描边
const FAINT: f32 = 0.2;
const FAR: f32 = 1e12;

/// 把文字画成图片：字高和最宽都是像素
pub type Painter = fn(&Caption, f32, f32) -> Option<Picture>;

static PAINTER: OnceLock<Painter> = OnceLock::new();

/// 排版要用到界面那边的字体库，由程序启动时交进来；没给就不画文字
pub fn set_caption_painter(painter: Painter) {
    let _ = PAINTER.set(painter);
}

/// 画好的文字，带描边，四周没有空白。放在哪里看 [`Caption::place`]
pub fn caption_image(caption: &Caption, area: Size) -> Option<Picture> {
    let px = caption.size as f32 * area.w.max(area.h) as f32;
    let stroke = caption.stroke_ratio() as f32 * px;
    // 两边留出描边和一点空隙
    let width = area.w as f32 * 0.96 - 2.0 * stroke;
    let ink = trimmed(&PAINTER.get()?(caption, px, width)?, (stroke + 1.0).ceil() as usize)?;
    if stroke <= 0.0 {
        return Some(ink);
    }
    let pixels = ink.rgba.as_chunks::<4>().0;
    let alpha: Vec<f32> = pixels.iter().map(|p| f32::from(p[3]) / 255.0).collect();
    let [r, g, b] = caption.stroke_color();
    let edge = distance(&alpha, ink.width as usize).into_iter().map(|d| [r, g, b, ((stroke + 0.5 - d).clamp(0.0, 1.0) * 255.0) as u8]);
    let rgba = pixels.iter().zip(edge).flat_map(|(p, e)| over(*p, e)).collect();
    Some(Picture { rgba, ..ink })
}

/// 裁到有内容的范围，四周再留 `pad` 像素
fn trimmed(p: &Picture, pad: usize) -> Option<Picture> {
    let (w, h) = (p.width as usize, p.height as usize);
    let pixels = p.rgba.as_chunks::<4>().0;
    let filled = |i: usize| pixels[i][3] > 0;
    let (top, bottom) = ((0..h).find(|y| (0..w).any(|x| filled(y * w + x)))?, (0..h).rfind(|y| (0..w).any(|x| filled(y * w + x)))?);
    let (left, right) = ((0..w).find(|x| (0..h).any(|y| filled(y * w + x)))?, (0..w).rfind(|x| (0..h).any(|y| filled(y * w + x)))?);
    let (cw, ch) = (right - left + 1, bottom - top + 1);
    let (width, height) = (cw + 2 * pad, ch + 2 * pad);
    let mut rgba = vec![[0u8; 4]; width * height];
    for y in 0..ch {
        rgba[(y + pad) * width + pad..][..cw].copy_from_slice(&pixels[(top + y) * w + left..][..cw]);
    }
    Some(Picture { width: width as u32, height: height as u32, rgba: rgba.into_flattened() })
}

pub struct Decorator {
    look: Look,
    canvas: Size,
    /// 成品像素 ÷ 512 基准
    unit: f32,
    /// 上一帧画面的轮廓；轮廓没变就不用重新描边
    shape: Vec<u8>,
    /// 垫在画面下面的白边和阴影
    under: Vec<[u8; 4]>,
    /// 画好的文字，以及它是按多大的画面画的
    caption: Option<Picture>,
    caption_area: Size,
}

impl Decorator {
    pub fn new(look: &Look, canvas: Size) -> Self {
        let unit = (f64::from(canvas.w.max(canvas.h)) / BASE) as f32;
        Self { look: look.clone(), canvas, unit, shape: Vec::new(), under: Vec::new(), caption: None, caption_area: Size::new(0, 0) }
    }

    /// 文字跟着画面走：成品为了凑尺寸补的空白不算
    fn draw_caption(&mut self, content: Size) {
        let Some(c) = &self.look.caption else { return };
        let margin = 2 * self.look.margin(self.canvas.w.max(self.canvas.h));
        let area = Size::new((content.w + margin).min(self.canvas.w), (content.h + margin).min(self.canvas.h));
        if self.caption_area != area {
            self.caption = caption_image(c, area);
            self.caption_area = area;
        }
    }

    /// 文字的左上角在成品的哪里
    fn caption_at(&self, ink: &Picture) -> (i32, i32) {
        let area = self.caption_area;
        let (x, y) = self.look.caption.as_ref().map_or((0, 0), |c| c.place(area, Size::new(ink.width as i32, ink.height as i32)));
        (x + (self.canvas.w - area.w) / 2, y + (self.canvas.h - area.h) / 2)
    }

    pub fn apply(&mut self, content: &Frame) -> Frame {
        let (w, h) = (self.canvas.w as usize, self.canvas.h as usize);
        let (cw, ch) = (content.width() as usize, content.height() as usize);
        let (left, top) = ((w - cw) / 2, (h - ch) / 2);

        let mut shape = vec![0; w * h];
        for (line, row) in shape.chunks_exact_mut(w).skip(top).zip(content.rows(4)) {
            for (a, p) in line[left..left + cw].iter_mut().zip(row.as_chunks::<4>().0) {
                *a = p[3];
            }
        }
        if shape != self.shape {
            self.under = self.draw_under(&shape, w);
            self.shape = shape;
        }

        let mut out = self.under.clone();
        for (line, row) in out.chunks_exact_mut(w).skip(top).zip(content.rows(4)) {
            for (to, p) in line[left..left + cw].iter_mut().zip(row.as_chunks::<4>().0) {
                *to = over(*p, *to);
            }
        }
        self.draw_caption(Size::new(cw as i32, ch as i32));
        if let Some(ink) = &self.caption {
            let (x, y) = self.caption_at(ink);
            for (row, line) in ink.rgba.as_chunks::<4>().0.chunks_exact(ink.width as usize).enumerate() {
                let to_y = y + row as i32;
                if to_y < 0 || to_y >= self.canvas.h {
                    continue;
                }
                for (col, p) in line.iter().enumerate() {
                    let to_x = x + col as i32;
                    if p[3] > 0 && to_x >= 0 && to_x < self.canvas.w {
                        let to = &mut out[to_y as usize * w + to_x as usize];
                        *to = over(*p, *to);
                    }
                }
            }
        }
        Frame::from_packed(AV_PIX_FMT_RGBA, self.canvas.w, self.canvas.h, 4, out.as_flattened())
    }

    fn draw_under(&self, shape: &[u8], w: usize) -> Vec<[u8; 4]> {
        let wide = self.look.outline as f32 * self.unit;
        let mut solid: Vec<f32> = shape.iter().map(|a| f32::from(*a) / 255.0).collect();
        if wide > 0.0 {
            // 到轮廓的距离在粗细以内的都涂上，边缘按覆盖率过渡
            let far = distance(&solid, w);
            solid = far.iter().map(|d| (wide + 0.5 - d).clamp(0.0, 1.0)).collect();
        }
        let shadow = self.look.shadow.then(|| self.draw_shadow(&solid, w));
        // 透明处的颜色取白边或阴影的颜色，编码后边缘不会透出别的颜色
        let empty = if self.look.shadow { 0 } else { 255 };
        (0..shape.len())
            .map(|i| {
                let white = if wide > 0.0 { solid[i] } else { 0.0 };
                let dark = shadow.as_ref().map_or(0.0, |s| s[i]) * (1.0 - white);
                let alpha = white + dark;
                if alpha <= 0.0 {
                    return [empty, empty, empty, 0];
                }
                let tone = (white / alpha * 255.0).round() as u8;
                [tone, tone, tone, (alpha * 255.0).round() as u8]
            })
            .collect()
    }

    fn draw_shadow(&self, solid: &[f32], w: usize) -> Vec<f32> {
        let mut blurred = solid.to_vec();
        // 三次方框模糊接近高斯模糊
        let radius = ((SHADOW_BLUR as f32 * self.unit / 3.0).round() as usize).max(1);
        for _ in 0..3 {
            blurred = blur_rows(&blurred, w, radius);
            blurred = transpose(&blur_rows(&transpose(&blurred, w), blurred.len() / w, radius), blurred.len() / w);
        }
        let drop = (SHADOW_DROP as f32 * self.unit).round() as usize * w;
        (0..solid.len()).map(|i| if i >= drop { blurred[i - drop] * SHADOW_ALPHA as f32 } else { 0.0 }).collect()
    }
}

/// `top` 叠在 `under` 上面，都是未预乘的 RGBA
pub fn over(top: [u8; 4], under: [u8; 4]) -> [u8; 4] {
    match (top[3], under[3]) {
        (255, _) => return top,
        (0, _) => return under,
        _ => {}
    }
    let (a, b) = (u32::from(top[3]), u32::from(under[3]));
    // 以 255×255 为满
    let rest = b * (255 - a);
    let total = a * 255 + rest;
    let mix = |c: usize| ((u32::from(top[c]) * a * 255 + u32::from(under[c]) * rest + total / 2) / total) as u8;
    [mix(0), mix(1), mix(2), ((total + 127) / 255) as u8]
}

fn transpose(v: &[f32], w: usize) -> Vec<f32> {
    let h = v.len() / w;
    (0..v.len()).map(|i| v[i % h * w + i / h]).collect()
}

fn blur_rows(v: &[f32], w: usize, radius: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(v.len());
    let scale = 1.0 / (2 * radius + 1) as f32;
    for row in v.chunks_exact(w) {
        // 画面以外都算透明
        let mut sum: f32 = row[..radius.min(w)].iter().sum();
        for x in 0..w {
            sum += row.get(x + radius).copied().unwrap_or(0.0);
            if x > radius {
                sum -= row[x - radius - 1];
            }
            out.push(sum.max(0.0) * scale);
        }
    }
    out
}

/// 每个像素到轮廓边缘的距离，轮廓以内为 0。边上半透明的像素按覆盖多少估算位置
fn distance(alpha: &[f32], w: usize) -> Vec<f32> {
    let h = alpha.len() / w;
    let start = |a: &f32| if *a < FAINT { FAR } else { (0.5 - a).max(0.0).powi(2) };
    let columns = transpose(&alpha.iter().map(start).collect::<Vec<_>>(), w);
    let half = transpose(&nearest_rows(&columns, h), h);
    nearest_rows(&half, w).into_iter().map(f32::sqrt).collect()
}

/// 一维平方距离变换（Felzenszwalb）：out[x] = min(v[q] + (x - q)²)
fn nearest_rows(v: &[f32], w: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(v.len());
    // 各段抛物线的顶点，以及从哪里开始由它说了算
    let (mut tops, mut from) = (vec![0usize; w], vec![0f32; w + 1]);
    for row in v.chunks_exact(w) {
        let mut k = 0;
        (tops[0], from[0], from[1]) = (0, -FAR, FAR);
        for q in 1..w {
            loop {
                let p = tops[k];
                let cross = ((row[q] - row[p]) + (q * q - p * p) as f32) / (2 * (q - p)) as f32;
                if cross > from[k] {
                    k += 1;
                    (tops[k], from[k], from[k + 1]) = (q, cross, FAR);
                    break;
                }
                if k == 0 {
                    (tops[0], from[1]) = (q, FAR);
                    break;
                }
                k -= 1;
            }
        }
        k = 0;
        for x in 0..w {
            while from[k + 1] < x as f32 {
                k += 1;
            }
            let step = x as f32 - tops[k] as f32;
            out.push((row[tops[k]] + step * step).min(FAR));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decorated(look: &Look, side: i32, content: i32, pixel: [u8; 4]) -> Vec<[u8; 4]> {
        let raw = pixel.repeat((content * content) as usize);
        let frame = Frame::from_packed(AV_PIX_FMT_RGBA, content, content, 4, &raw);
        let out = Decorator::new(look, Size::new(side, side)).apply(&frame).packed(4);
        out.as_chunks::<4>().0.to_vec()
    }

    #[test]
    fn distance_is_exact() {
        // 单个点：到处都是直线距离
        let (w, h) = (23, 17);
        let mut alpha = vec![0.0; w * h];
        alpha[5 * w + 8] = 1.0;
        for (i, d) in distance(&alpha, w).iter().enumerate() {
            let want = ((i % w) as f32 - 8.0).hypot((i / w) as f32 - 5.0);
            assert!((d - want).abs() < 1e-3, "{i}: {d} {want}");
        }
        assert!(distance(&vec![0.0; w * h], w).iter().all(|d| *d > 1e5), "全透明时没有轮廓");
    }

    #[test]
    fn white_edge_has_the_asked_width_and_round_corners() {
        // 512 里放 400 的红色方块，白边 10：左右上下各 10 像素
        let look = Look { outline: 10, ..Default::default() };
        let p = decorated(&look, 512, 400, [255, 0, 0, 255]);
        let at = |x: usize, y: usize| p[y * 512 + x];
        assert_eq!(at(256, 256), [255, 0, 0, 255]);
        assert_eq!((at(56, 256), at(55, 256), at(47, 256)), ([255, 0, 0, 255], [255; 4], [255; 4]));
        assert_eq!(at(44, 256)[3], 0);
        assert_eq!(at(47, 47)[3], 0, "外角是圆的");
        assert_eq!(p.iter().filter(|c| c[3] > 0).count() % 4, 0, "四边对称");
    }

    #[test]
    fn shadow_falls_below_and_stays_inside() {
        let look = Look { outline: 10, shadow: true, ..Default::default() };
        let side = 512 - 2 * look.margin(512);
        let p = decorated(&look, 512, side, [0, 0, 255, 255]);
        let at = |x: usize, y: usize| p[y * 512 + x];
        let (above, below) = (at(256, 6), at(256, 505));
        assert!(below[3] > above[3] && below[0] == 0, "{above:?} {below:?}");
        assert!(at(256, 511)[3] < 12 && at(0, 256)[3] < 12, "边缘没有被切断：{:?} {:?}", at(256, 511), at(0, 256));
        // 没有画面就什么都不画
        assert!(decorated(&look, 64, 40, [9, 9, 9, 0]).iter().all(|c| c[3] == 0));
    }

    #[test]
    fn caption_lands_where_asked() {
        // 假的文字：一个 20×10 的方块，周围有空白
        set_caption_painter(|c, px, width| {
            assert!(px > 0.0 && width > 0.0);
            let mut p = Picture { width: 40, height: 30, rgba: vec![0; 40 * 30 * 4] };
            let [r, g, b] = c.color;
            for (y, x) in (10..20).flat_map(|y| (10..30).map(move |x| (y, x))) {
                p.rgba[(y * 40 + x) * 4..][..4].copy_from_slice(&[r, g, b, 255]);
            }
            Some(p)
        });
        let caption = Caption { text: "字".into(), color: [255, 255, 0], y: 0.5, size: 0.4, stroke: 1, ..Default::default() };
        let plain = caption_image(&Caption { stroke: 0, ..caption.clone() }, Size::new(100, 100)).unwrap();
        assert_eq!((plain.width, plain.height), (22, 12));
        let p = decorated(&Look { caption: Some(caption), ..Default::default() }, 100, 100, [0, 0, 255, 255]);
        let at = |x: usize, y: usize| p[y * 100 + x];
        assert_eq!((at(50, 50), at(41, 50)), ([255, 255, 0, 255], [255, 255, 0, 255]));
        assert_eq!((at(38, 50), at(50, 43)), ([20, 18, 22, 255], [20, 18, 22, 255]), "描边是深色的");
        assert_eq!((at(34, 50), at(50, 60)), ([0, 0, 255, 255], [0, 0, 255, 255]));
    }

    #[test]
    fn blending() {
        assert_eq!(over([10, 20, 30, 255], [1, 2, 3, 4]), [10, 20, 30, 255]);
        assert_eq!(over([10, 20, 30, 0], [1, 2, 3, 4]), [1, 2, 3, 4]);
        assert_eq!(over([0, 0, 0, 128], [255; 4]), [127, 127, 127, 255]);
        assert_eq!(over([200, 0, 0, 100], [200, 0, 0, 100])[0], 200);
    }
}
