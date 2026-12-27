//! 给画面加上外观：沿着轮廓的白边、阴影。输入是处理好的 RGBA 画面，放到成品正中。

use tsm_core::look::{BASE, Look, SHADOW_ALPHA, SHADOW_BLUR, SHADOW_DROP};
use tsm_core::model::Size;

use crate::av::Frame;
use crate::ffi::AV_PIX_FMT_RGBA;

/// 比这更透明的像素不算画面的一部分，免得沿着看不见的杂点描边
const FAINT: f32 = 0.2;
const FAR: f32 = 1e12;

pub struct Decorator {
    look: Look,
    canvas: Size,
    /// 成品像素 ÷ 512 基准
    unit: f32,
    /// 上一帧画面的轮廓；轮廓没变就不用重新描边
    shape: Vec<u8>,
    /// 垫在画面下面的白边和阴影
    under: Vec<[u8; 4]>,
}

impl Decorator {
    pub fn new(look: &Look, canvas: Size) -> Self {
        let unit = (f64::from(canvas.w.max(canvas.h)) / BASE) as f32;
        Self { look: look.clone(), canvas, unit, shape: Vec::new(), under: Vec::new() }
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
        let look = Look { outline: 10, shadow: false };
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
        let look = Look { outline: 10, shadow: true };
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
    fn blending() {
        assert_eq!(over([10, 20, 30, 255], [1, 2, 3, 4]), [10, 20, 30, 255]);
        assert_eq!(over([10, 20, 30, 0], [1, 2, 3, 4]), [1, 2, 3, 4]);
        assert_eq!(over([0, 0, 0, 128], [255; 4]), [127, 127, 127, 255]);
        assert_eq!(over([200, 0, 0, 100], [200, 0, 0, 100])[0], 200);
    }
}
