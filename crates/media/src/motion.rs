//! 画面里的东西移动得多快，用来决定每秒至少留几帧才不显得卡。
//!
//! 把画面缩小后切成小块，找每一块是从前一张的哪里移过来的。只看移动的距离：
//! 闪烁、变色和切换场景找不到对应的位置，不算在动。

use crate::av::Frame;
use crate::ffi::*;

/// 缩小后长边不超过这么多
const SIDE: usize = 128;
const BLOCK: usize = 8;
const AREA: i32 = (BLOCK * BLOCK) as i32;
/// 最远找这么远
const REACH: i32 = 18;
/// 隔多久取一对画面来比：每秒 15 张
const PAIRS_PER_SECOND: f64 = 15.0;
/// 最多比这么多对
const PAIRS: usize = 48;
/// 平均起伏低于这么多的块太平整，看不出从哪里来
const PLAIN: f32 = 3.0;

type Block = [i32; BLOCK * BLOCK];

#[derive(Default)]
pub(crate) struct Motion {
    width: usize,
    height: usize,
    /// 缩小后的亮度图；透明处是黑色
    shots: Vec<Vec<u8>>,
}

impl Motion {
    /// 依次加入编码前的每一帧
    pub fn add(&mut self, frame: &Frame) {
        let (w, h) = (frame.width() as usize, frame.height() as usize);
        let cell = w.max(h).div_ceil(SIDE).max(1);
        (self.width, self.height) = (w / cell, h / cell);
        let (width, height) = (self.width, self.height);
        let mut sums = vec![0u32; width * height];
        let mut add = |i: usize, luma: u32, alpha: u32| {
            let (x, y) = (i % w / cell, i / w / cell);
            if x < width && y < height {
                sums[y * width + x] += luma * alpha / 255;
            }
        };
        if frame.format() == AV_PIX_FMT_RGBA {
            for (i, p) in frame.packed(4).as_chunks::<4>().0.iter().enumerate() {
                add(i, (u32::from(p[0]) * 77 + u32::from(p[1]) * 150 + u32::from(p[2]) * 29) >> 8, u32::from(p[3]));
            }
        } else {
            let mut raw = Vec::new();
            frame.write_raw(&mut raw);
            // 透明通道排在最后
            let alpha = (frame.format() == AV_PIX_FMT_YUVA420P).then(|| &raw[raw.len() - w * h..]);
            for i in 0..w * h {
                add(i, u32::from(raw[i]), alpha.map_or(255, |a| u32::from(a[i])));
            }
        }
        let area = (cell * cell) as u32;
        self.shots.push(sums.into_iter().map(|s| (s / area) as u8).collect());
    }

    /// 动得快的部分每秒移动多少个画面（按长边算）；`fps`：加入的画面每秒几帧
    pub fn speed(&self, fps: f64) -> f64 {
        let step = ((fps / PAIRS_PER_SECOND).round() as usize).max(1);
        let pairs = self.shots.len().saturating_sub(step);
        if pairs == 0 {
            return 0.0;
        }
        let count = pairs.min(PAIRS);
        let at = |i: usize| i * (pairs - 1) / (count - 1).max(1);
        let mut moves: Vec<f64> = (0..count).filter_map(|i| self.moved(&self.shots[at(i)], &self.shots[at(i) + step])).collect();
        moves.sort_by(f64::total_cmp);
        // 大部分时间不超过这么快
        let Some(usual) = moves.get(moves.len().saturating_sub(1) * 3 / 4) else { return 0.0 };
        usual / self.width.max(self.height) as f64 * fps / step as f64
    }

    fn block(&self, shot: &[u8], x: usize, y: usize) -> Block {
        std::array::from_fn(|i| i32::from(shot[(y + i / BLOCK) * self.width + x + i % BLOCK]))
    }

    /// 从 `before` 到 `after`，动得最快的四分之一平均移动了几格。
    /// 大半的块找不到从哪里来时，画面是闪了一下或换了场景，剩下的多半是碰巧相似，返回 None
    fn moved(&self, before: &[u8], after: &[u8]) -> Option<f64> {
        let (mut distances, mut lost) = (Vec::new(), 0);
        for y in (0..(self.height + 1).saturating_sub(BLOCK)).step_by(BLOCK) {
            for x in (0..(self.width + 1).saturating_sub(BLOCK)).step_by(BLOCK) {
                let block = self.block(after, x, y);
                let detail = unlike(&block, &[0; BLOCK * BLOCK]);
                if detail > PLAIN {
                    let origin = self.origin(before, &block, detail, x as i32, y as i32);
                    lost += usize::from(origin.is_none());
                    distances.push(origin.unwrap_or(0.0));
                }
            }
        }
        if distances.is_empty() {
            return Some(0.0);
        }
        if lost * 2 > distances.len() {
            return None;
        }
        distances.sort_by(|a, b| b.total_cmp(a));
        let fastest = &distances[..distances.len().div_ceil(4)];
        Some(fastest.iter().map(|d| f64::from(*d)).sum::<f64>() / fastest.len() as f64)
    }

    /// 这一块移动了几格；找不到从哪里来时为 None
    fn origin(&self, before: &[u8], block: &Block, detail: f32, x: i32, y: i32) -> Option<f32> {
        let still = unlike(block, &self.block(before, x as usize, y as usize));
        if still < 1.0 {
            return Some(0.0);
        }
        let (right, bottom) = (self.width as i32 - BLOCK as i32, self.height as i32 - BLOCK as i32);
        // 差不多像时取近的
        let (mut least, mut found) = (still, (0.0, still));
        for dy in (-REACH).max(-y)..=REACH.min(bottom - y) {
            for dx in (-REACH).max(-x)..=REACH.min(right - x) {
                let distance = ((dx * dx + dy * dy) as f32).sqrt();
                let far = 0.06 * distance;
                if distance > REACH as f32 || far >= least {
                    continue;
                }
                let differs = unlike(block, &self.block(before, (x + dx) as usize, (y + dy) as usize));
                if differs + far < least {
                    (least, found) = (differs + far, (distance, differs));
                }
            }
        }
        (found.1 < (0.45 * detail).max(2.5)).then_some(found.0)
    }
}

/// 两块平均差多少，不计整体的明暗变化
fn unlike(a: &Block, b: &Block) -> f32 {
    let total: i32 = a.iter().zip(b).map(|(a, b)| a - b).sum();
    let sum: i32 = a.iter().zip(b).map(|(a, b)| ((a - b) * AREA - total).abs()).sum();
    sum as f32 / (AREA * AREA) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 128×64 的画面，随机花纹向右移动 `shift` 格，整体亮 `light`
    fn picture(shift: i32, light: i32, seed: u32) -> Frame {
        let noise = |x: i32, y: i32| {
            let n = (x.div_euclid(3) as u32).wrapping_mul(374_761_393) ^ (y as u32 / 3).wrapping_mul(668_265_263) ^ seed;
            ((n ^ (n >> 13)).wrapping_mul(1_274_126_177) >> 24) as i32 / 2
        };
        let pixels: Vec<u8> = (0..128 * 64)
            .flat_map(|i| {
                let v = (noise(i % 128 - shift, i / 128) + light).clamp(0, 255) as u8;
                [v, v, v, 255]
            })
            .collect();
        Frame::from_packed(AV_PIX_FMT_RGBA, 128, 64, 4, &pixels)
    }

    fn speed(frames: impl Iterator<Item = Frame>, fps: f64) -> f64 {
        let mut motion = Motion::default();
        frames.for_each(|f| motion.add(&f));
        motion.speed(fps)
    }

    #[test]
    fn measures_how_far_things_move() {
        // 每帧 2 格、每秒 30 帧，画面宽 128 格
        let moving = speed((0..30).map(|i| picture(i * 2, 0, 1)), 30.0);
        assert!((moving - 60.0 / 128.0).abs() < 0.03, "{moving}");
        // 帧率不同，速度一样
        let slower = speed((0..12).map(|i| picture(i * 5, 0, 1)), 12.0);
        assert!((slower - moving).abs() < 0.03, "{slower}");
        assert_eq!(speed((0..30).map(|_| picture(0, 0, 1)), 30.0), 0.0);
        assert_eq!(speed(std::iter::once(picture(0, 0, 1)), 30.0), 0.0);
    }

    #[test]
    fn flashes_and_cuts_are_not_motion() {
        assert_eq!(speed((0..30).map(|i| picture(0, i % 3 * 40, 1)), 30.0), 0.0);
        let cuts = speed((0..30).map(|i| picture(0, 0, i * 7919)), 30.0);
        assert_eq!(cuts, 0.0);
    }
}
