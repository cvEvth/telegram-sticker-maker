//! 给成品打分，“自动”靠它在画质和流畅之间挑选。
//!
//! 分数 = 画面还原 × 流畅程度。画面还原：成品解码后与编码前的画面逐张比较轮廓（GMSD），
//! 换算到 VMAF 的尺度；流畅程度见 [`crate::timeline::Timeline::smoothness`]。

use std::path::Path;

use tsm_core::model::Size;
use tsm_core::spec::Priority;
use tsm_core::tr;

use crate::av::{Cancel, Frame, Graph, Pull, Result, Source};
use crate::encoder::{Clip, check};
use crate::ffi::*;
use crate::reader::{Options, Reader};

/// 抽这么多张来比
const SHOTS: usize = 40;
/// 画面还原的满分
pub(crate) const FULL: f64 = 98.5;
/// 低于这个分数，动作快的地方会有大片色块
const BROKEN: f64 = 66.0;

/// 缩小一半的亮度图；透明处按中灰色算
struct Picture {
    size: Size,
    luma: Vec<f32>,
    /// 有没有内容，全透明的地方不参与比较
    solid: Vec<bool>,
}

impl Picture {
    /// `alpha`：每个像素的不透明度；没有就是全不透明
    fn new(size: Size, luma: impl Fn(usize) -> f32, alpha: impl Fn(usize) -> f32) -> Self {
        let (w, half) = (size.w as usize, Size::new(size.w / 2, size.h / 2));
        let mut out = Self { size: half, luma: Vec::new(), solid: Vec::new() };
        for y in 0..half.h as usize {
            for x in 0..half.w as usize {
                let at = 2 * (y * w + x);
                let (mut sum, mut cover) = (0.0, 0.0);
                for i in [at, at + 1, at + w, at + w + 1] {
                    let a = alpha(i);
                    sum += luma(i) * a + 128.0 * (1.0 - a);
                    cover += a;
                }
                out.luma.push(sum / 4.0);
                out.solid.push(cover > 0.1);
            }
        }
        out
    }

    fn of(frame: &Frame) -> Result<Self> {
        let size = Size::new(frame.width(), frame.height());
        let area = (size.w * size.h) as usize;
        let mut raw = Vec::new();
        match frame.format() {
            AV_PIX_FMT_YUV420P | AV_PIX_FMT_YUVA420P => {
                frame.write_raw(&mut raw);
                // 透明通道排在最后
                let alpha = (frame.format() == AV_PIX_FMT_YUVA420P).then(|| &raw[raw.len() - area..]);
                Ok(Self::new(size, |i| f32::from(raw[i]), |i| alpha.map_or(1.0, |a| f32::from(a[i]) / 255.0)))
            }
            format => {
                let mut rgba = Frame::new();
                let frame = if format == AV_PIX_FMT_RGBA {
                    frame
                } else {
                    let mut graph = Graph::new("[in0]format=rgba[out]", &[Source::Video { like: frame, time_base: TIME_BASE_Q }], 1)?;
                    graph.push(0, Some(frame))?;
                    graph.push(0, None)?;
                    while graph.pull(&mut rgba)? != Pull::Got {}
                    &rgba
                };
                let p = frame.packed(4);
                let luma = |i: usize| 0.299 * f32::from(p[i * 4]) + 0.587 * f32::from(p[i * 4 + 1]) + 0.114 * f32::from(p[i * 4 + 2]);
                Ok(Self::new(size, luma, |i| f32::from(p[i * 4 + 3]) / 255.0))
            }
        }
    }

    /// 横竖两个方向的明暗变化
    fn edge(&self, at: usize) -> f32 {
        let w = self.size.w as usize;
        (self.luma[at + 1] - self.luma[at - 1]).hypot(self.luma[at + w] - self.luma[at - w])
    }

    /// 与原来的画面有多像，满分 [`FULL`]。
    /// 系数是在动漫、实拍、录屏共六段素材上按 VMAF 拟合的，平均相差 3 分以内
    fn score(&self, original: &Self) -> f64 {
        let (w, h) = (self.size.w as usize, self.size.h as usize);
        let (mut n, mut sum, mut squares) = (0.0f64, 0.0f64, 0.0f64);
        for y in 1..h.saturating_sub(1) {
            for at in y * w + 1..(y + 1) * w - 1 {
                if self.solid[at] || original.solid[at] {
                    let (a, b) = (self.edge(at), original.edge(at));
                    let same = f64::from((2.0 * a * b + 170.0) / (a * a + b * b + 170.0));
                    (n, sum, squares) = (n + 1.0, sum + same, squares + same * same);
                }
            }
        }
        if n == 0.0 {
            return FULL;
        }
        let spread = (squares / n - (sum / n).powi(2)).max(0.0).sqrt();
        (FULL - 544.0 * spread.powf(1.3)).max(0.0)
    }
}

/// 成品里的一张：用的是编码前的第几帧，播放到第几秒时正在显示
pub(crate) type Shown = (usize, f64);

/// 成品 `output` 的画面还原得多好。`clip` 是编码前的画面
pub(crate) fn fidelity(clip: &mut Clip, shown: &[Shown], output: &Path, cancel: &Cancel) -> Result<f64> {
    let count = SHOTS.min(shown.len());
    let picks: Vec<Shown> = (0..count).map(|i| shown[(2 * i + 1) * shown.len() / (2 * count)]).collect();
    let mut originals = Vec::with_capacity(count);
    clip.each_of_all(|i, frame| {
        check(cancel)?;
        while picks.get(originals.len()).is_some_and(|(start, _)| *start == i) {
            originals.push(Picture::of(frame)?);
        }
        Ok(())
    })?;

    let mut scores = Vec::with_capacity(count);
    let mut reader = Reader::open(output, Options { threads: 4, audio: false }, cancel)?;
    while let Some(shot) = reader.next_frame()? {
        check(cancel)?;
        while picks.get(scores.len()).is_some_and(|(_, at)| *at < shot.end) {
            scores.push(Picture::of(&shot.frame)?.score(&originals[scores.len()]));
        }
    }
    Ok(pool(scores))
}

/// 糊得最厉害的几张最显眼，多算一些
fn pool(mut scores: Vec<f64>) -> f64 {
    if scores.is_empty() {
        return 0.0;
    }
    scores.sort_by(f64::total_cmp);
    let mean = |s: &[f64]| s.iter().sum::<f64>() / s.len() as f64;
    0.75 * mean(&scores) + 0.25 * mean(&scores[..scores.len().div_ceil(5)])
}

/// 体积是应有的 `fill` 倍时得了 `picture` 分，估计刚好装满时有几分。只适合差得不多的
pub(crate) fn at_full_size(picture: f64, fill: f64) -> f64 {
    // 离满分越远，加体积越有用；同样按六段素材拟合
    FULL - (FULL - picture) * (1.0 + 0.9 * fill.ln()).max(0.5)
}

/// 画面还原和流畅程度合成总分。低于 [`BROKEN`] 时画面已经碎成色块，再流畅也不好看，往下加倍扣分
pub(crate) fn total(picture: f64, smooth: f64) -> f64 {
    (picture - 1.5 * (BROKEN - picture).max(0.0)).max(0.0) * smooth
}

/// 画质、流畅各得了多少分，选哪个
pub(crate) fn prefer(detail: f64, motion: f64) -> Priority {
    if detail > motion { Priority::Detail } else { Priority::Motion }
}

/// 写在结果里的说明
pub(crate) fn label(chosen: Priority) -> String {
    tr!("自动：{choice}", choice = if chosen == Priority::Detail { tr!("画质") } else { tr!("流畅") })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(value: impl Fn(usize, usize) -> (f32, f32)) -> Picture {
        let at = |i: usize| value(i % 64, i / 64);
        Picture::new(Size::new(64, 64), |i| at(i).0, |i| at(i).1)
    }

    #[test]
    fn closer_pictures_score_higher() {
        let stripes = |strength: f32| picture(move |x, _| (if x / 8 % 2 == 0 { 128.0 - strength } else { 128.0 + strength }, 1.0));
        let original = stripes(60.0);
        assert_eq!(original.score(&original), FULL);
        let scores = [55.0, 40.0, 20.0, 5.0].map(|s| stripes(s).score(&original));
        assert!(scores.windows(2).all(|w| w[0] > w[1]) && scores[0] < FULL, "{scores:?}");
    }

    #[test]
    fn transparent_areas_do_not_count() {
        // 只有左边四分之一有内容，右边全透明，透明处的颜色不管是什么都一样
        let part = |strength: f32, hidden: f32| {
            picture(move |x, _| {
                let line = if x / 8 % 2 == 0 { 128.0 - strength } else { 128.0 + strength };
                if x < 16 { (line, 1.0) } else { (hidden, 0.0) }
            })
        };
        assert_eq!(part(60.0, 0.0).score(&part(60.0, 255.0)), FULL);
        assert!(part(10.0, 0.0).score(&part(60.0, 0.0)) < 90.0);
    }

    #[test]
    fn the_worst_moments_weigh_more() {
        assert_eq!(pool(vec![80.0; 10]), 80.0);
        let mut uneven = vec![90.0; 8];
        uneven.extend([40.0, 40.0]);
        assert!(pool(uneven) < 75.0);
        assert_eq!(pool(Vec::new()), 0.0);
    }

    #[test]
    fn smoothness_wins_until_pictures_break_up() {
        let choose = |detail: (f64, f64), motion: (f64, f64)| prefer(total(detail.0, detail.1), total(motion.0, motion.1));
        // 都是真实素材的分数，选择与肉眼一致：清楚时、略糊时都是流畅更好
        assert_eq!(choose((91.8, 0.835), (90.5, 0.975)), Priority::Motion);
        assert_eq!(choose((79.0, 0.813), (68.3, 0.955)), Priority::Motion);
        // 碎成色块时画质更好；动得慢时少几帧看不出来，也是画质更好
        assert_eq!(choose((67.5, 0.773), (63.2, 0.856)), Priority::Detail);
        assert_eq!(choose((92.0, 0.98), (85.0, 1.0)), Priority::Detail);
    }

    #[test]
    fn size_differences_are_made_up_for() {
        assert_eq!(at_full_size(80.0, 1.0), 80.0);
        assert!(at_full_size(80.0, 0.9) > 81.0 && at_full_size(80.0, 1.1) < 79.0);
        assert!(at_full_size(97.0, 0.9) < 97.5);
    }
}
