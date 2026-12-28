//! 把画面归并成有限的几种颜色，GIF 和索引色 PNG 用。
//!
//! 同一段画面共用一个颜色表，同一处颜色不会逐帧跳变。颜色都先乘过透明度，0 号固定为全透明。

use std::collections::HashMap;

pub type Pixel = [u8; 4];

/// RGBA 转为预乘；`binary`：透明度只留有和无
pub fn premultiply(rgba: &[u8], binary: bool) -> Vec<Pixel> {
    let mul = |p: &Pixel| match p[3] {
        255 => *p,
        a if binary => {
            if a >= 128 {
                [p[0], p[1], p[2], 255]
            } else {
                [0; 4]
            }
        }
        a => {
            let k = |v: u8| ((u32::from(v) * u32::from(a) + 127) / 255) as u8;
            [k(p[0]), k(p[1]), k(p[2]), a]
        }
    };
    rgba.as_chunks::<4>().0.iter().map(mul).collect()
}

pub fn unpremultiply(p: Pixel) -> Pixel {
    let a = u32::from(p[3]);
    if a == 0 {
        return [0; 4];
    }
    let k = |v: u8| ((u32::from(v) * 255 + a / 2) / a).min(255) as u8;
    [k(p[0]), k(p[1]), k(p[2]), p[3]]
}

#[derive(Clone, Copy, Default)]
struct Bin {
    n: f32,
    color: [f32; 4],
}

/// 整段动画的颜色统计
pub struct Histogram {
    /// 颜色不超过 255 种时原样保留
    exact: Option<HashMap<Pixel, ()>>,
    slots: Vec<u32>,
    sums: Vec<(u32, [u64; 4])>,
}

impl Default for Histogram {
    fn default() -> Self {
        Self { exact: Some(HashMap::new()), slots: vec![0; 1 << 19], sums: Vec::new() }
    }
}

impl Histogram {
    pub fn add(&mut self, pixels: &[Pixel]) {
        let mut last = [0; 4];
        for &p in pixels.iter().filter(|p| p[3] > 0) {
            if let Some(all) = &mut self.exact
                && p != last
            {
                all.insert(p, ());
                if all.len() > 255 {
                    self.exact = None;
                }
            }
            last = p;
            let [r, g, b, a] = p.map(usize::from);
            let slot = &mut self.slots[(r >> 3) << 14 | (g >> 3) << 9 | (b >> 3) << 4 | a >> 4];
            if *slot == 0 {
                self.sums.push((0, [0; 4]));
                *slot = self.sums.len() as u32;
            }
            let (n, sum) = &mut self.sums[*slot as usize - 1];
            *n += 1;
            (0..4).for_each(|c| sum[c] += u64::from(p[c]));
        }
    }

    /// 最多 `max` 种颜色（含全透明）
    pub fn palette(&self, max: usize) -> Palette {
        let room = max.clamp(2, 256) - 1;
        if let Some(all) = self.exact.as_ref().filter(|all| all.len() <= room) {
            let mut colors: Vec<Pixel> = all.keys().copied().collect();
            colors.sort_unstable();
            let exact = colors.iter().enumerate().map(|(i, &c)| (c, i as u8 + 1)).collect();
            return Palette::new(colors, 0.0, exact);
        }
        // 面积小的颜色多照顾一些，嘴唇、草地之类的才不会先被并掉
        let weight = |n: u32| (n as f32).powf(0.7);
        let mut bins: Vec<Bin> =
            self.sums.iter().map(|(n, s)| Bin { n: weight(*n), color: s.map(|v| (v as f64 / f64::from(*n)) as f32) }).collect();
        let mut centers = split(&mut bins, room);
        let mut error = 0.0;
        // 再让每个颜色移到离它最近的那些颜色的平均处
        for _ in 0..4 {
            let mut groups = vec![(0.0f64, [0.0f64; 4]); centers.len()];
            error = 0.0;
            for b in &bins {
                let (i, d) = closest(&centers, b.color);
                error += f64::from(d) * f64::from(b.n);
                groups[i].0 += f64::from(b.n);
                (0..4).for_each(|c| groups[i].1[c] += f64::from(b.color[c]) * f64::from(b.n));
            }
            for (center, (n, sum)) in centers.iter_mut().zip(groups).filter(|(_, g)| g.0 > 0.0) {
                *center = sum.map(|v| (v / n) as f32);
            }
        }
        let total: f64 = bins.iter().map(|b| f64::from(b.n)).sum();
        let colors = centers.iter().map(|c| c.map(|v| v.round().clamp(0.0, 255.0) as u8)).collect();
        Palette::new(colors, (error / total.max(1.0)).sqrt() as f32, HashMap::new())
    }
}

fn closest(centers: &[[f32; 4]], color: [f32; 4]) -> (usize, f32) {
    let mut best = (0, f32::INFINITY);
    for (i, c) in centers.iter().enumerate() {
        let d = (0..4).map(|k| (c[k] - color[k]) * (c[k] - color[k])).sum::<f32>();
        if d < best.1 {
            best = (i, d);
        }
    }
    best
}

/// 反复把颜色最杂的一组从平均值处切成两组，返回各组的平均颜色
fn split(bins: &mut [Bin], room: usize) -> Vec<[f32; 4]> {
    struct Group {
        from: usize,
        to: usize,
        mean: [f32; 4],
        axis: usize,
        error: f64,
    }
    let measure = |bins: &[Bin], from: usize, to: usize| {
        let (mut n, mut sum, mut square) = (0.0f64, [0.0f64; 4], [0.0f64; 4]);
        for b in &bins[from..to] {
            let w = f64::from(b.n);
            n += w;
            for c in 0..4 {
                let v = f64::from(b.color[c]);
                sum[c] += v * w;
                square[c] += v * v * w;
            }
        }
        let spread: [f64; 4] = std::array::from_fn(|c| (square[c] - sum[c] * sum[c] / n).max(0.0));
        let axis = (0..4).max_by(|&a, &b| spread[a].total_cmp(&spread[b])).unwrap();
        let error = if to - from > 1 { spread.iter().sum() } else { 0.0 };
        Group { from, to, mean: sum.map(|v| (v / n) as f32), axis, error }
    };
    if bins.is_empty() {
        return vec![[0.0; 4]];
    }
    let mut groups = vec![measure(bins, 0, bins.len())];
    while groups.len() < room {
        let Some(at) = (0..groups.len()).filter(|&i| groups[i].error > 0.5).max_by(|&a, &b| groups[a].error.total_cmp(&groups[b].error))
        else {
            break;
        };
        let g = &mut groups[at];
        let (from, to, axis, mean) = (g.from, g.to, g.axis, g.mean[g.axis]);
        let part = &mut bins[from..to];
        let mut low = 0;
        for i in 0..part.len() {
            if part[i].color[axis] < mean {
                part.swap(i, low);
                low += 1;
            }
        }
        if low == 0 || low == part.len() {
            g.error = 0.0; // 差别小到分不开
            continue;
        }
        groups[at] = measure(bins, from, from + low);
        groups.push(measure(bins, from + low, to));
    }
    groups.into_iter().map(|g| g.mean).collect()
}

/// 8×8 有序抖动的次序，0~63
const BAYER: [u8; 64] = {
    let mut m = [0; 64];
    let mut i = 0;
    while i < 64 {
        let (x, y) = (i % 8, i / 8);
        let (mut v, mut bit) = (0, 0);
        while bit < 3 {
            let (bx, by) = (x >> bit & 1, y >> bit & 1);
            v |= ((bx ^ by) << 1 | by) << (4 - 2 * bit);
            bit += 1;
        }
        m[i] = v as u8;
        i += 1;
    }
    m
};

pub struct Palette {
    /// 预乘颜色，0 号为全透明
    pub colors: Vec<Pixel>,
    /// 平均每个像素与原来的颜色差多少
    pub error: f32,
    /// 抖动幅度；颜色够用时为 0
    dither: f32,
    exact: HashMap<Pixel, u8>,
    centers: Vec<[f32; 4]>,
    /// 查过的颜色 → 编号 + 1
    known: Vec<u16>,
    last: (Pixel, u8),
}

impl Palette {
    fn new(colors: Vec<Pixel>, error: f32, exact: HashMap<Pixel, u8>) -> Self {
        let centers = colors.iter().map(|c| c.map(f32::from)).collect();
        let known = if exact.is_empty() { vec![0; 1 << 22] } else { Vec::new() };
        let colors = std::iter::once([0; 4]).chain(colors).collect();
        Self { colors, error, dither: (error * 2.0).min(28.0), exact, centers, known, last: ([0; 4], 0) }
    }

    fn lookup(&mut self, p: Pixel) -> u8 {
        let [r, g, b, a] = p.map(usize::from);
        let key = (r >> 2) << 16 | (g >> 2) << 10 | (b >> 2) << 4 | a >> 4;
        if self.known[key] == 0 {
            let six = |v: usize| (v >> 2 << 2 | v >> 6) as f32;
            let center = [six(r), six(g), six(b), ((a >> 4) * 17) as f32];
            self.known[key] = closest(&self.centers, center).0 as u16 + 2;
        }
        (self.known[key] - 1) as u8
    }

    /// 位于 (x, y) 的颜色用几号
    pub fn index(&mut self, p: Pixel, x: usize, y: usize) -> u8 {
        if p[3] == 0 {
            return 0;
        }
        if !self.exact.is_empty() {
            if p != self.last.0 {
                let code = self.exact.get(&p).copied();
                self.last = (p, code.unwrap_or_else(|| closest(&self.centers, p.map(f32::from)).0 as u8 + 1));
            }
            return self.last.1;
        }
        let plain = self.lookup(p);
        // 本来就很接近的不抖动，差得不多的少抖动，平涂的地方才没有杂点
        let off = self.distance(plain, p);
        if self.dither < 1.0 || off <= 3 {
            return plain;
        }
        let shift = ((f32::from(BAYER[(y % 8) * 8 + x % 8]) + 0.5) / 64.0 - 0.5) * self.dither.min(f32::from(off) * 2.0);
        let move_by = |v: u8| (f32::from(v) + shift).round().clamp(0.0, f32::from(p[3])) as u8;
        self.lookup([move_by(p[0]), move_by(p[1]), move_by(p[2]), p[3]])
    }

    /// 与这个颜色相差最多的一个通道差多少
    pub fn distance(&self, index: u8, p: Pixel) -> u8 {
        let c = self.colors[usize::from(index)];
        (0..4).map(|k| c[k].abs_diff(p[k])).max().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn few_colors_stay_exact() {
        let pixels = [[255, 0, 0, 255], [0, 255, 0, 255], [0; 4], [10, 20, 30, 40]];
        let mut h = Histogram::default();
        h.add(&pixels);
        let mut p = h.palette(256);
        assert_eq!(p.colors.len(), 4);
        for (i, px) in pixels.into_iter().enumerate() {
            let at = p.index(px, i, 0);
            assert_eq!(p.colors[usize::from(at)], px);
        }
        assert_eq!(p.index([0; 4], 0, 0), 0);
    }

    #[test]
    fn gradients_stay_close() {
        let pixels: Vec<Pixel> = (0..256 * 64).map(|i| [(i % 256) as u8, (i / 256 * 4) as u8, 128, 255]).collect();
        let mut h = Histogram::default();
        h.add(&pixels);
        for (max, allowed) in [(256, 24), (32, 70)] {
            let mut p = h.palette(max);
            assert!(p.colors.len() <= max);
            let worst = pixels.iter().enumerate().map(|(i, &px)| {
                let at = p.index(px, i % 256, i / 256);
                assert_ne!(at, 0);
                p.distance(at, px)
            });
            let worst = worst.max().unwrap();
            assert!(worst <= allowed, "{max} 色时最大误差 {worst}");
        }
    }

    #[test]
    fn dither_order_covers_everything() {
        let mut order = BAYER;
        order.sort_unstable();
        assert!(order.iter().enumerate().all(|(i, &v)| usize::from(v) == i));
    }

    #[test]
    fn alpha_round_trip() {
        assert_eq!(premultiply(&[200, 100, 50, 128, 1, 2, 3, 0], false), [[100, 50, 25, 128], [0, 0, 0, 0]]);
        assert_eq!(premultiply(&[200, 100, 50, 128, 9, 9, 9, 127], true), [[200, 100, 50, 255], [0; 4]]);
        assert_eq!(unpremultiply([100, 50, 25, 128]), [199, 100, 50, 128]);
        assert_eq!(unpremultiply([0; 4]), [0; 4]);
    }
}
