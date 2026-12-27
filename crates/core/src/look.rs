//! 贴纸的外观：白边、阴影。尺寸都按成品长边 512 来定，成品更小时按比例缩。

use crate::model::Size;

/// 外观尺寸的基准：成品长边
pub const BASE: f64 = 512.0;
/// 界面上可选的白边粗细：无、细、中、粗
pub const OUTLINES: [i32; 4] = [0, 6, 10, 16];
const MAX_OUTLINE: i32 = 32;
/// 阴影往下偏多少、模糊多宽、多深
pub const SHADOW_DROP: f64 = 3.0;
pub const SHADOW_BLUR: f64 = 6.0;
pub const SHADOW_ALPHA: f64 = 0.38;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Look {
    /// 白边粗细，0 = 没有
    pub outline: i32,
    pub shadow: bool,
}

impl Look {
    /// 什么都没加
    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }

    /// 把读进来的值收进允许范围
    pub fn sane(mut self) -> Self {
        self.outline = self.outline.clamp(0, MAX_OUTLINE);
        self
    }

    /// 长边为 `long` 的成品里，画面四周要给白边和阴影留多宽
    pub fn margin(&self, long: i32) -> i32 {
        let shadow = if self.shadow { SHADOW_DROP + SHADOW_BLUR } else { 0.0 };
        let wide = f64::from(self.outline) + shadow;
        if wide > 0.0 { ((wide + 1.0) * f64::from(long) / BASE).ceil() as i32 } else { 0 }
    }

    /// 拼进结果和缩略图的指纹；没加外观时是空的，以前的结果照样能用
    pub fn key(&self) -> String {
        if self.is_plain() { String::new() } else { format!("|{self:?}") }
    }
}

/// 四周留出 `margin` 之后，画面在 `canvas` 里能放多大（保持比例，可以放大）
pub fn fit_inside(source: Size, canvas: Size, margin: i32) -> Size {
    let room = Size::new((canvas.w - 2 * margin).max(1), (canvas.h - 2 * margin).max(1));
    if !source.is_valid() {
        return room;
    }
    let k = (f64::from(room.w) / f64::from(source.w)).min(f64::from(room.h) / f64::from(source.h));
    let side = |v: i32, most: i32| ((f64::from(v) * k).round() as i32).clamp(1, most);
    Size::new(side(source.w, room.w), side(source.h, room.h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn margins_scale_with_the_picture() {
        assert_eq!(Look::default().margin(512), 0);
        let look = Look { outline: 10, shadow: false };
        assert_eq!((look.margin(512), look.margin(100)), (11, 3));
        assert_eq!(Look { shadow: true, ..look.clone() }.margin(512), 20);
        assert_eq!(Look { outline: 999, shadow: false }.sane().outline, MAX_OUTLINE);
        assert!(Look::default().key().is_empty() && !look.key().is_empty());
    }

    #[test]
    fn content_keeps_its_shape() {
        assert_eq!(fit_inside(Size::new(1920, 1080), Size::new(512, 512), 0), Size::new(512, 288));
        assert_eq!(fit_inside(Size::new(50, 50), Size::new(100, 100), 3), Size::new(94, 94));
        assert_eq!(fit_inside(Size::new(10, 4000), Size::new(100, 100), 3), Size::new(1, 94));
    }
}
