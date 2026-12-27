//! 贴纸的外观：白边、阴影、文字。尺寸都按成品长边 512 来定，成品更小时按比例缩。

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

/// 贴纸上的一段文字
#[derive(Clone, Debug, PartialEq)]
pub struct Caption {
    pub text: String,
    /// 字体名，空 = 默认
    pub font: String,
    /// 字高 ÷ 画面（连同白边）的长边
    pub size: f64,
    pub color: [u8; 3],
    /// 描边：0 无、1 细、2 粗
    pub stroke: i32,
    /// 文字正中在画面（连同白边）上的位置，0~1
    pub x: f64,
    pub y: f64,
}

pub const CAPTION_SIZES: std::ops::RangeInclusive<f64> = 0.05..=0.4;
const STROKES: [f64; 3] = [0.0, 0.07, 0.14];

impl Default for Caption {
    fn default() -> Self {
        Self { text: String::new(), font: String::new(), size: 0.16, color: [255; 3], stroke: 1, x: 0.5, y: 0.88 }
    }
}

impl Caption {
    /// 描边宽度 ÷ 字高
    pub fn stroke_ratio(&self) -> f64 {
        STROKES[self.stroke.clamp(0, 2) as usize]
    }

    /// 描边颜色和字的颜色反着来：浅色字配黑边，深色字配白边
    pub fn stroke_color(&self) -> [u8; 3] {
        let [r, g, b] = self.color.map(f64::from);
        if 0.299 * r + 0.587 * g + 0.114 * b > 110.0 { [20, 18, 22] } else { [255; 3] }
    }

    /// 尺寸为 `ink` 的文字放在 `area` 的哪里（左上角）。整段都留在画面里，离边一点点
    pub fn place(&self, area: Size, ink: Size) -> (i32, i32) {
        let at = |center: f64, room: i32, size: i32| {
            let (free, edge) = (room - size, (f64::from(room) * 0.02).round() as i32);
            if free <= 2 * edge {
                free / 2
            } else {
                ((center * f64::from(room) - f64::from(size) / 2.0).round() as i32).clamp(edge, free - edge)
            }
        };
        (at(self.x, area.w, ink.w), at(self.y, area.h, ink.h))
    }

    /// 拖动文字：正中移到 (x, y)，靠近竖直中线时吸过去，拖出画面的部分不算
    pub fn moved_to(&mut self, (x, y): (f64, f64), area: Size, ink: Size) {
        self.x = if (x - 0.5).abs() < 0.015 { 0.5 } else { x };
        self.y = y;
        let (left, top) = self.place(area, ink);
        let center = |at: i32, size: i32, room: i32| (f64::from(at) + f64::from(size) / 2.0) / f64::from(room.max(1));
        if self.x != 0.5 {
            self.x = center(left, ink.w, area.w).clamp(0.0, 1.0);
        }
        self.y = center(top, ink.h, area.h).clamp(0.0, 1.0);
    }

    fn sane(mut self) -> Option<Self> {
        self.size = self.size.clamp(*CAPTION_SIZES.start(), *CAPTION_SIZES.end());
        self.stroke = self.stroke.clamp(0, 2);
        (self.x, self.y) = (self.x.clamp(0.0, 1.0), self.y.clamp(0.0, 1.0));
        (!self.text.trim().is_empty()).then_some(self)
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Look {
    /// 白边粗细，0 = 没有
    pub outline: i32,
    pub shadow: bool,
    pub caption: Option<Caption>,
}

impl Look {
    /// 什么都没加
    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }

    /// 把读进来的值收进允许范围
    pub fn sane(mut self) -> Self {
        self.outline = self.outline.clamp(0, MAX_OUTLINE);
        self.caption = self.caption.and_then(Caption::sane);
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
        let look = Look { outline: 10, ..Default::default() };
        assert_eq!((look.margin(512), look.margin(100)), (11, 3));
        assert_eq!(Look { shadow: true, ..look.clone() }.margin(512), 20);
        assert_eq!(Look { outline: 999, ..Default::default() }.sane().outline, MAX_OUTLINE);
        assert!(Look::default().key().is_empty() && !look.key().is_empty());
    }

    #[test]
    fn captions_stay_on_the_picture() {
        let c = Caption::default();
        let canvas = Size::new(512, 288);
        assert_eq!(c.place(canvas, Size::new(200, 60)), (156, 222));
        assert_eq!(Caption { y: 0.0, ..c.clone() }.place(canvas, Size::new(200, 60)), (156, 6), "收回到画面里");
        assert_eq!(c.place(canvas, Size::new(600, 60)).0, -44, "放不下就居中");
        let mut dragged = c.clone();
        dragged.moved_to((0.507, 3.0), canvas, Size::new(200, 60));
        assert_eq!((dragged.x, dragged.y), (0.5, 0.875), "吸到中线，停在边上");
        dragged.moved_to((0.0, 0.5), canvas, Size::new(200, 60));
        assert_eq!((dragged.x * 512.0, dragged.y), (110.0, 0.5));
        assert_eq!((c.stroke_color(), Caption { color: [40, 0, 90], ..c.clone() }.stroke_color()), ([20, 18, 22], [255; 3]));
        let look = |text: &str| Look { caption: Some(Caption { text: text.into(), size: 9.0, ..c.clone() }), ..Default::default() }.sane();
        assert_eq!(look(" ").caption, None);
        assert_eq!(look("好").caption.unwrap().size, 0.4);
        assert_eq!(look("好").margin(512), 0, "文字不占边距");
    }

    #[test]
    fn content_keeps_its_shape() {
        assert_eq!(fit_inside(Size::new(1920, 1080), Size::new(512, 512), 0), Size::new(512, 288));
        assert_eq!(fit_inside(Size::new(50, 50), Size::new(100, 100), 3), Size::new(94, 94));
        assert_eq!(fit_inside(Size::new(10, 4000), Size::new(100, 100), 3), Size::new(1, 94));
    }
}
