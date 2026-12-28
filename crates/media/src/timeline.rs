//! 从处理好的画面里挑出值得留下的帧。
//!
//! 没有变化的画面只留一张；还要再减时，让“显示的画面”与“本该显示的画面”的差距总和最小：
//! 动得快的地方多留，动得慢的地方少留，匀速运动时间隔自然均匀。慢的地方也不能停太久，否则像卡住。

use crate::av::Frame;

/// 比较用的小图，长边这么多格
const SIDE: usize = 48;
/// 每一格都相差不到这么多，就当作同一张画面
const SAME: f32 = 2.5;
/// 一张画面停留超过这么多秒，多出来的不算在动
const HOLD: f64 = 0.2;

/// 平均差距超过这么多，就不是同一个场景了
const CUT: f32 = 45.0;

type Cell = [f32; 4];

/// 留下的一帧
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Kept {
    /// 第几帧，从它本来的时刻开始显示
    pub start: usize,
    /// 显示到第几帧的时刻为止
    pub end: usize,
    /// 与上一帧完全不是一个画面
    pub cut: bool,
}

#[derive(Default)]
pub struct Timeline {
    /// 互不相同的画面：从第几帧开始、小图
    shots: Vec<(usize, Vec<Cell>)>,
    count: usize,
}

fn shrink(rgba: &[u8], width: usize, height: usize) -> Vec<Cell> {
    let cell = width.max(height).div_ceil(SIDE).max(1);
    let (cols, rows) = (width.div_ceil(cell), height.div_ceil(cell));
    let mut sums = vec![([0u32; 4], 0u32); cols * rows];
    for (y, row) in rgba.chunks_exact(width * 4).take(height).enumerate() {
        for (x, p) in row.as_chunks::<4>().0.iter().enumerate() {
            let (sum, n) = &mut sums[y / cell * cols + x / cell];
            let a = u32::from(p[3]);
            (0..3).for_each(|c| sum[c] += u32::from(p[c]) * a / 255);
            sum[3] += a;
            *n += 1;
        }
    }
    sums.into_iter().map(|(sum, n)| sum.map(|v| v as f32 / n as f32)).collect()
}

fn biggest(a: &[Cell], b: &[Cell]) -> f32 {
    a.iter().zip(b).flat_map(|(a, b)| (0..4).map(move |c| (a[c] - b[c]).abs())).fold(0.0, f32::max)
}

/// 整幅画面的平均差距
fn distance(a: &[Cell], b: &[Cell]) -> f32 {
    let sum: f32 = a.iter().zip(b).flat_map(|(a, b)| (0..4).map(move |c| (a[c] - b[c]) * (a[c] - b[c]))).sum();
    (sum / a.len().max(1) as f32).sqrt()
}

impl Timeline {
    /// 同 `add`，画面是编码前的 YUV 格式
    pub fn add_yuv(&mut self, frame: &Frame) {
        let (w, h) = (frame.width() as usize, frame.height() as usize);
        let mut raw = Vec::new();
        frame.write_raw(&mut raw);
        let area = w * h;
        let quarter = w.div_ceil(2) * h.div_ceil(2);
        let small = |plane: usize, i: usize| raw[area + plane * quarter + i / w / 2 * w.div_ceil(2) + i % w / 2];
        let alpha = |i: usize| raw.get(area + 2 * quarter + i).copied().unwrap_or(255);
        let pixels: Vec<u8> = (0..area).flat_map(|i| [raw[i], small(0, i), small(1, i), alpha(i)]).collect();
        self.add(&pixels, w, h);
    }

    pub fn add(&mut self, rgba: &[u8], width: usize, height: usize) {
        let small = shrink(rgba, width, height);
        if self.shots.last().is_none_or(|(_, last)| biggest(last, &small) > SAME) {
            self.shots.push((self.count, small));
        }
        self.count += 1;
    }

    /// 有多少张不同的画面
    pub fn distinct(&self) -> usize {
        self.shots.len()
    }

    fn end_of(&self, shot: usize) -> usize {
        self.shots.get(shot + 1).map_or(self.count, |(start, _)| *start)
    }

    /// 画面在动的时间，单位是帧；`fps`：这些画面每秒几帧
    pub fn moving(&self, fps: f64) -> f64 {
        let most = (HOLD * fps).max(1.0);
        (0..self.shots.len()).map(|i| ((self.end_of(i) - self.shots[i].0) as f64).min(most)).sum()
    }

    /// 只留从这些帧开始的画面时有多流畅；全部保留是 1。`fps`：处理好的画面每秒几帧。
    ///
    /// 每次画面变化看它落在多长的一格里：停得越久越卡，动得越快越看得出来。
    /// 动得慢时 15 帧就够顺，动得快时 24 帧和 12 帧的差别一眼就能看出来。
    pub fn smoothness(&self, kept: impl Iterator<Item = usize>, fps: f64) -> f64 {
        let total = self.shots.len();
        if total < 2 {
            return 1.0;
        }
        let steps: Vec<f32> = (1..total).map(|k| distance(&self.shots[k - 1].1, &self.shots[k].1).min(CUT)).collect();
        let near = |k: usize| {
            let near = &steps[k.saturating_sub(3)..(k + 4).min(steps.len())];
            f64::from(near.iter().sum::<f32>() / near.len() as f32)
        };
        let feel = |hold: f64, speed: f64| 1.0 - (-(8.5 - 5.0 * (speed / 12.0).min(1.0)) / (hold.min(2.0 * HOLD) * 30.0)).exp();
        let starts: Vec<usize> = self.shots.iter().map(|(start, _)| *start).collect();
        let shot_at = |frame: usize| starts.partition_point(|&s| s <= frame) - 1;
        // 相同的画面连着放，等于停得更久
        let mut shown: Vec<usize> = kept.map(shot_at).collect();
        shown.dedup();
        let (mut got, mut full) = (0.0, 0.0);
        for k in 1..total {
            let next = shown.partition_point(|&s| s < k);
            // 这次变化落在哪两张之间
            let from = starts[shown[next.max(1) - 1]];
            let to = shown.get(next).map_or(self.count, |&s| starts[s]);
            let speed = near(k - 1);
            // 动得慢的地方也算一点，但不如动得快的重要
            let weight = speed.sqrt();
            let own = (starts[k] - starts[k - 1]) as f64 / fps;
            got += weight * feel(((to - from) as f64 / fps).max(own), speed);
            full += weight * feel(own, speed);
        }
        if full > 0.0 { got / full } else { 1.0 }
    }

    /// 留下 `frames` 张
    pub fn pick(&self, frames: usize) -> Vec<Kept> {
        let total = self.shots.len();
        let shown: Vec<usize> = if frames >= total { (0..total).collect() } else { self.best(frames.max(1)) };
        let mut kept: Vec<Kept> = Vec::with_capacity(shown.len());
        for (i, &shot) in shown.iter().enumerate() {
            let cut = i > 0 && distance(&self.shots[shown[i - 1]].1, &self.shots[shot].1) > CUT;
            let end = shown.get(i + 1).map_or(self.count, |&next| self.shots[next].0);
            kept.push(Kept { start: self.shots[shot].0, end, cut });
        }
        // 平台有最少帧数的，把停得最久的拆开
        while kept.len() < frames.min(self.count) {
            let i = (0..kept.len()).max_by_key(|&i| (kept[i].end - kept[i].start, usize::MAX - i)).unwrap();
            let middle = (kept[i].start + kept[i].end).div_ceil(2);
            kept.insert(i + 1, Kept { start: middle, end: kept[i].end, cut: false });
            kept[i].end = middle;
        }
        kept
    }

    /// 把全部画面分成 `parts` 段，每段一直显示第一张，求总差距最小的分法
    fn best(&self, parts: usize) -> Vec<usize> {
        let total = self.shots.len();
        // 一段最多是平均的一倍半
        let longest = (total * 3).div_ceil(parts * 2).clamp(2, total);
        let between = |a: usize, b: usize| distance(&self.shots[a].1, &self.shots[b].1);
        // 附近每一张平均变化多少。慢动作变化虽小，跳着放一样看得出来，所以差距只按它的平方根算
        let steps: Vec<f32> = (0..total).map(|k| if k == 0 { 0.0 } else { between(k - 1, k).min(CUT) }).collect();
        let speed = |k: usize| {
            let near = &steps[k.saturating_sub(3).max(1).min(total - 1)..(k + 4).min(total)];
            (near.iter().sum::<f32>() / near.len() as f32).max(0.1)
        };
        let weights: Vec<f32> = (0..total).map(|k| (self.end_of(k) - self.shots[k].0) as f32 / speed(k).sqrt()).collect();
        // costs[a][n]：从 a 开始的一段含 n + 1 张时的差距
        let costs: Vec<Vec<f32>> = (0..total)
            .map(|a| {
                let mut sum = 0.0;
                (a..total.min(a + longest))
                    .map(|k| {
                        sum += between(a, k) * weights[k];
                        sum
                    })
                    .collect()
            })
            .collect();
        // least[b]：前 b 张分成若干段的最小差距；from[段数][b]：最后一段从哪里开始
        let mut least = vec![f32::INFINITY; total + 1];
        least[0] = 0.0;
        let mut from = vec![vec![0u32; total + 1]; parts];
        for from in &mut from {
            let mut next = vec![f32::INFINITY; total + 1];
            for b in 1..=total {
                for a in b.saturating_sub(longest)..b {
                    let cost = least[a] + costs[a][b - a - 1];
                    if cost < next[b] {
                        (next[b], from[b]) = (cost, a as u32);
                    }
                }
            }
            least = next;
        }
        let mut starts = vec![0; parts];
        let mut b = total;
        for (part, from) in from.iter().enumerate().rev() {
            b = from[b] as usize;
            starts[part] = b;
        }
        starts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 48×48 的画面，一条竖线在第 `x` 列
    fn line(x: usize) -> Vec<u8> {
        (0..48 * 48).flat_map(|i| if i % 48 == x { [255, 255, 255, 255] } else { [i as u8 / 48, 0, 0, 255] }).collect()
    }

    /// 从左往右越来越亮的画面，整体亮 `level`
    fn shade(level: usize) -> Vec<u8> {
        (0..48 * 48).flat_map(|i| [(i % 48 + level) as u8, 0, 0, 255]).collect()
    }

    fn timeline(frames: impl IntoIterator<Item = Vec<u8>>) -> Timeline {
        let mut t = Timeline::default();
        frames.into_iter().for_each(|f| t.add(&f, 48, 48));
        t
    }

    fn starts(t: &Timeline, frames: usize) -> Vec<usize> {
        let kept = t.pick(frames);
        assert!(kept.windows(2).all(|w| w[0].end == w[1].start) && kept.last().unwrap().end == t.count);
        kept.iter().map(|k| k.start).collect()
    }

    #[test]
    fn repeated_pictures_are_free() {
        // 每张画面停两帧，中间停了很久
        let t = timeline([0, 0, 5, 5, 10, 10, 10, 10, 10, 10, 10, 10, 15, 15].map(line));
        assert_eq!(t.distinct(), 4);
        assert_eq!(starts(&t, 4), [0, 2, 4, 12]);
        // 平台要求的帧数更多时，把停得最久的拆开
        assert_eq!(starts(&t, 5), [0, 2, 4, 8, 12]);
    }

    #[test]
    fn steady_motion_is_thinned_evenly() {
        let t = timeline((0..24).map(|i| shade(i * 5)));
        assert_eq!(starts(&t, 12), (0..12).map(|i| i * 2).collect::<Vec<_>>());
        assert_eq!(starts(&t, 8), (0..8).map(|i| i * 3).collect::<Vec<_>>());
    }

    #[test]
    fn fast_parts_keep_more_frames() {
        // 前半段每帧变 3，后半段每帧变 12
        let levels = (0..12).map(|i| i * 3).chain((0..12).map(|i| 36 + i * 12));
        let t = timeline(levels.map(shade));
        let kept = starts(&t, 12);
        let slow = kept.iter().filter(|&&s| s < 12).count();
        assert!(slow <= 6 && kept.windows(2).all(|w| w[1] - w[0] <= 3), "{kept:?}");
    }

    #[test]
    fn smoothness_drops_with_longer_holds() {
        let every = |change: usize| {
            let t = timeline((0..60).map(|i| shade(i * change)));
            [1, 2, 3, 5].map(|step| t.smoothness((0..60).step_by(step), 30.0))
        };
        let (slow, fast) = (every(3), every(12));
        assert_eq!((slow[0], fast[0]), (1.0, 1.0));
        assert!(slow.windows(2).chain(fast.windows(2)).all(|w| w[1] < w[0]), "{slow:?} {fast:?}");
        // 动得慢时 15 帧几乎看不出差别；动得快时少几帧更显眼
        assert!(slow[1] > 0.95 && (1..4).all(|i| fast[i] < slow[i] - 0.02), "{slow:?} {fast:?}");
        // 原片每张画面停两帧，隔帧取什么也不丢
        let twos = timeline((0..60).map(|i| shade(i / 2 * 8)));
        assert_eq!(twos.smoothness((0..60).step_by(2), 30.0), 1.0);
        assert_eq!(timeline((0..9).map(|_| shade(3))).smoothness(std::iter::once(0), 30.0), 1.0);
    }

    #[test]
    fn scene_changes_are_kept_and_marked() {
        let t = timeline((0..20).map(|i| shade(if i < 7 { i * 4 } else { 150 + (i - 7) * 4 })));
        let kept = t.pick(5);
        assert_eq!(kept.iter().filter(|k| k.cut).map(|k| k.start).collect::<Vec<_>>(), [7]);
    }
}
