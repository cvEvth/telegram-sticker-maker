//! 裁切框计算。坐标为原始视频像素（镜像后的画面坐标）。

use crate::model::{Rect, RectF, Size};
use crate::spec::CropAspect;
use crate::tr;

/// 裁切框最小边长
pub const MIN_CROP_SIZE: i32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Handle {
    #[default]
    None,
    Move,
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

impl Handle {
    fn is_left(self) -> bool {
        matches!(self, Self::TopLeft | Self::Left | Self::BottomLeft)
    }
    fn is_right(self) -> bool {
        matches!(self, Self::TopRight | Self::Right | Self::BottomRight)
    }
    fn is_top(self) -> bool {
        matches!(self, Self::TopLeft | Self::Top | Self::TopRight)
    }
    fn is_bottom(self) -> bool {
        matches!(self, Self::BottomLeft | Self::Bottom | Self::BottomRight)
    }
}

/// 比例下拉框里的文字
pub fn aspect_label(aspect: CropAspect) -> String {
    match aspect {
        CropAspect::Square => "1:1".to_owned(),
        CropAspect::Free => tr!("自由比例"),
        CropAspect::Original => tr!("原始比例"),
        CropAspect::Landscape16x9 => tr!("16:9（横屏）"),
        CropAspect::Classic4x3 => tr!("4:3（经典）"),
        CropAspect::Portrait9x16 => tr!("9:16（竖屏）"),
    }
}

/// 宽 / 高；自由比例返回 None
pub fn aspect_ratio(aspect: CropAspect, frame: Size) -> Option<f64> {
    match aspect {
        CropAspect::Square => Some(1.0),
        CropAspect::Free => None,
        CropAspect::Original => (frame.h > 0).then(|| f64::from(frame.w) / f64::from(frame.h)),
        CropAspect::Landscape16x9 => Some(16.0 / 9.0),
        CropAspect::Classic4x3 => Some(4.0 / 3.0),
        CropAspect::Portrait9x16 => Some(9.0 / 16.0),
    }
}

/// 上下限交叉时（画面比最小尺寸还小）`Ord::clamp` 会 panic，这里不会
fn clamp<T: PartialOrd>(v: T, lo: T, hi: T) -> T {
    if v < lo {
        lo
    } else if hi < v {
        hi
    } else {
        v
    }
}

fn floor_even(v: f64) -> i32 {
    let i = v.floor() as i32;
    i - (i & 1)
}

/// x、y、宽、高向下取偶数，最小 16，并收进画面
pub fn even_aligned(rect: RectF, frame: Size) -> Rect {
    let max_w = floor_even(frame.w.into());
    let max_h = floor_even(frame.h.into());
    let w = clamp(floor_even(rect.w), MIN_CROP_SIZE.min(max_w), max_w);
    let h = clamp(floor_even(rect.h), MIN_CROP_SIZE.min(max_h), max_h);
    let x = clamp(floor_even(rect.x), 0, floor_even((frame.w - w).into()));
    let y = clamp(floor_even(rect.y), 0, floor_even((frame.h - h).into()));
    Rect::new(x, y, w, h)
}

/// 按比例居中放到最大
pub fn centered_max(frame: Size, aspect: Option<f64>) -> Rect {
    let (fw, fh) = (f64::from(frame.w), f64::from(frame.h));
    let Some(a) = aspect else {
        return even_aligned(RectF::new(0.0, 0.0, fw, fh), frame);
    };
    let mut w = fw;
    let mut h = w / a;
    if h > fh {
        h = fh;
        w = h * a;
    }
    even_aligned(RectF::new((fw - w) / 2.0, (fh - h) / 2.0, w, h), frame)
}

/// 镜像开关时把框水平镜像，框住的仍是同一块内容
pub fn mirrored(rect: Rect, frame: Size) -> Rect {
    even_aligned(RectF::from(Rect { x: frame.w - rect.x - rect.w, ..rect }), frame)
}

/// 保留左上角位置换成新尺寸，超出画面时收回
pub fn with_size(rect: Rect, size: Size, frame: Size) -> Rect {
    even_aligned(RectF::from(Rect { w: size.w, h: size.h, ..rect }), frame)
}

/// 平移，限制在画面内
pub fn moved(start: RectF, delta: (f64, f64), frame: Size) -> RectF {
    let x = clamp(start.x + delta.0, 0.0, (f64::from(frame.w) - start.w).max(0.0));
    let y = clamp(start.y + delta.1, 0.0, (f64::from(frame.h) - start.h).max(0.0));
    RectF::new(x, y, start.w, start.h)
}

/// 从拖动起点 `start` 按把手和位移调整大小（比例锁定时保持比例）
pub fn resized(start: RectF, handle: Handle, delta: (f64, f64), aspect: Option<f64>, frame: Size) -> RectF {
    match (handle, aspect) {
        (Handle::None, _) => start,
        (Handle::Move, _) => moved(start, delta, frame),
        (_, Some(a)) if a > 0.0 => match handle {
            Handle::TopLeft | Handle::TopRight | Handle::BottomLeft | Handle::BottomRight => {
                resized_corner(start, handle, delta, a, frame)
            }
            _ => resized_edge(start, handle, delta, a, frame),
        },
        _ => resized_free(start, handle, delta, frame),
    }
}

fn resized_free(s: RectF, h: Handle, d: (f64, f64), frame: Size) -> RectF {
    let min_side = f64::from(MIN_CROP_SIZE);
    let (mut left, mut right, mut top, mut bottom) = (s.x, s.right(), s.y, s.bottom());
    if h.is_left() {
        left = clamp(s.x + d.0, 0.0, right - min_side);
    }
    if h.is_right() {
        right = clamp(s.right() + d.0, left + min_side, frame.w.into());
    }
    if h.is_top() {
        top = clamp(s.y + d.1, 0.0, bottom - min_side);
    }
    if h.is_bottom() {
        bottom = clamp(s.bottom() + d.1, top + min_side, frame.h.into());
    }
    RectF::new(left, top, right - left, bottom - top)
}

fn resized_corner(s: RectF, h: Handle, d: (f64, f64), a: f64, frame: Size) -> RectF {
    // 对角固定，宽高取两个方向中变化更大的一个，保持比例
    let ax = if h.is_left() { s.right() } else { s.x };
    let ay = if h.is_top() { s.bottom() } else { s.y };
    let mouse_x = if h.is_left() { s.x } else { s.right() } + d.0;
    let mouse_y = if h.is_top() { s.y } else { s.bottom() } + d.1;
    let w = (mouse_x - ax).abs().max((mouse_y - ay).abs() * a);

    let max_w = if h.is_left() { ax } else { f64::from(frame.w) - ax };
    let max_h = if h.is_top() { ay } else { f64::from(frame.h) - ay };
    let min = f64::from(MIN_CROP_SIZE);
    let min_w = min.max(min * a);
    let limit = max_w.min(max_h * a);
    let w = clamp(w, min_w.min(limit), limit);
    let hgt = w / a;
    let x = if h.is_left() { ax - w } else { ax };
    let y = if h.is_top() { ay - hgt } else { ay };
    RectF::new(x, y, w, hgt)
}

fn resized_edge(s: RectF, h: Handle, d: (f64, f64), a: f64, frame: Size) -> RectF {
    let (fw, fh) = (f64::from(frame.w), f64::from(frame.h));
    let min = f64::from(MIN_CROP_SIZE);
    let min_w = min.max(min * a);
    if matches!(h, Handle::Left | Handle::Right) {
        let left = h == Handle::Left;
        let anchor_x = if left { s.right() } else { s.x };
        let max_w = if left { anchor_x } else { fw - anchor_x }.min(fh * a);
        let w = clamp(if left { s.w - d.0 } else { s.w + d.0 }, min_w.min(max_w), max_w);
        let hgt = w / a;
        let y = clamp(s.y + s.h / 2.0 - hgt / 2.0, 0.0, fh - hgt);
        return RectF::new(if left { anchor_x - w } else { anchor_x }, y, w, hgt);
    }
    let top = h == Handle::Top;
    let anchor_y = if top { s.bottom() } else { s.y };
    let max_h = if top { anchor_y } else { fh - anchor_y }.min(fw / a);
    let min_h = min_w / a;
    let hgt = clamp(if top { s.h - d.1 } else { s.h + d.1 }, min_h.min(max_h), max_h);
    let w = hgt * a;
    let x = clamp(s.x + s.w / 2.0 - w / 2.0, 0.0, fw - w);
    RectF::new(x, if top { anchor_y - hgt } else { anchor_y }, w, hgt)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Size = Size::new(1920, 1080);

    /// 与 QCOMPARE(double) 相同的模糊比较
    #[track_caller]
    fn close(a: f64, b: f64) {
        assert!((a - b).abs() * 1e12 <= a.abs().min(b.abs()), "{a} != {b}");
    }

    fn rf(x: f64, y: f64, w: f64, h: f64) -> RectF {
        RectF::new(x, y, w, h)
    }

    #[test]
    fn aspect_ratios() {
        close(aspect_ratio(CropAspect::Square, FRAME).unwrap(), 1.0);
        assert!(aspect_ratio(CropAspect::Free, FRAME).is_none());
        close(aspect_ratio(CropAspect::Original, FRAME).unwrap(), 1920.0 / 1080.0);
        close(aspect_ratio(CropAspect::Portrait9x16, FRAME).unwrap(), 9.0 / 16.0);
    }

    #[test]
    fn centered_max_crop() {
        assert_eq!(centered_max(FRAME, Some(1.0)), Rect::new(420, 0, 1080, 1080));
        assert_eq!(centered_max(FRAME, None), Rect::new(0, 0, 1920, 1080));
        let p = centered_max(FRAME, Some(9.0 / 16.0));
        assert_eq!(p.h, 1080);
        assert!((p.w - 607).abs() <= 2);
        assert!([p.x, p.y, p.w, p.h].iter().all(|v| v % 2 == 0));
        assert!(p.x >= 0 && p.y >= 0 && p.x + p.w <= FRAME.w && p.y + p.h <= FRAME.h);
    }

    #[test]
    fn even_align_and_clamp() {
        assert_eq!(even_aligned(rf(101.7, 3.2, 513.9, 511.1), FRAME), Rect::new(100, 2, 512, 510));
        assert_eq!(even_aligned(rf(1800.0, 1000.0, 512.0, 512.0), FRAME), Rect::new(1408, 568, 512, 512));
        assert_eq!(even_aligned(rf(0.0, 0.0, 3.0, 3.0), FRAME), Rect::new(0, 0, 16, 16));
        assert_eq!(even_aligned(rf(-50.0, -50.0, 5000.0, 5000.0), FRAME), Rect::new(0, 0, 1920, 1080));
    }

    #[test]
    fn mirror_keeps_same_content() {
        // 镜像后框住的仍是同一块内容：x' = W - x - w
        let r = Rect::new(100, 20, 512, 512);
        assert_eq!(mirrored(r, FRAME), Rect::new(1308, 20, 512, 512));
        assert_eq!(mirrored(mirrored(r, FRAME), FRAME), r);
    }

    #[test]
    fn with_size_keeps_position_and_clamps() {
        let s = Size::new(512, 512);
        assert_eq!(with_size(Rect::new(100, 100, 200, 200), s, FRAME), Rect::new(100, 100, 512, 512));
        assert_eq!(with_size(Rect::new(1800, 900, 100, 100), s, FRAME), Rect::new(1408, 568, 512, 512));
    }

    #[test]
    fn move_stays_inside() {
        assert_eq!(moved(rf(100.0, 100.0, 500.0, 500.0), (-300.0, 5000.0), FRAME), rf(0.0, 580.0, 500.0, 500.0));
    }

    #[test]
    fn resize_free() {
        let start = rf(100.0, 100.0, 400.0, 300.0);
        let r = resized(start, Handle::BottomRight, (50.0, -20.0), None, FRAME);
        assert_eq!(r, rf(100.0, 100.0, 450.0, 280.0));
        // 不能小于 16，不能越过对边
        let tiny = resized(start, Handle::Left, (1000.0, 0.0), None, FRAME);
        close(tiny.w, 16.0);
        close(tiny.right(), 500.0);
        // 不能超出画面
        let edge = resized(start, Handle::Top, (0.0, -500.0), None, FRAME);
        assert_eq!(edge.y, 0.0);
    }

    #[test]
    fn resize_corner_keeps_aspect() {
        let start = rf(100.0, 100.0, 400.0, 400.0);
        let r = resized(start, Handle::BottomRight, (100.0, 20.0), Some(1.0), FRAME);
        assert_eq!((r.x, r.y), (100.0, 100.0));
        close(r.w, r.h);
        close(r.w, 500.0);
        // 往画面外拖：受高度限制
        let big = resized(start, Handle::BottomRight, (5000.0, 5000.0), Some(1.0), FRAME);
        close(big.bottom(), 1080.0);
        close(big.w, 980.0);
        // 左上角：右下角固定
        let tl = resized(rf(400.0, 400.0, 400.0, 400.0), Handle::TopLeft, (-100.0, -50.0), Some(1.0), FRAME);
        assert_eq!((tl.right(), tl.bottom()), (800.0, 800.0));
        close(tl.w, 500.0);
    }

    #[test]
    fn resize_edge_keeps_aspect() {
        let r = resized(rf(100.0, 100.0, 320.0, 180.0), Handle::Right, (160.0, 0.0), Some(16.0 / 9.0), FRAME);
        close(r.x, 100.0);
        close(r.w, 480.0);
        close(r.h, 270.0);
        close(r.y + r.h / 2.0, 190.0); // 垂直方向以原中心扩展
        let b = resized(rf(100.0, 100.0, 400.0, 400.0), Handle::Bottom, (0.0, 2000.0), Some(1.0), FRAME);
        close(b.y, 100.0);
        close(b.h, 980.0);
        assert!(b.x >= 0.0 && b.right() <= 1920.0);
    }
}
