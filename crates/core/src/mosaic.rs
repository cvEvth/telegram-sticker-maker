//! 把一幅画面切成表情拼图：若干个一样大、互相紧挨的正方形，按行发出来就拼回原图。

use crate::crop_math::{Handle, MIN_CROP_SIZE};
use crate::filter_graph::even_crop;
use crate::model::{Rect, Size, StickerTask};

/// Telegram 一条消息最多 100 个自定义表情，再多就没法一次拼完
pub const MAX_TILES: i32 = 100;
pub const MAX_COLUMNS: i32 = 12;
/// 上传时每个表情都要配一个普通 Emoji
pub const TILE_EMOJI: &str = "🧩";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mosaic {
    pub cols: i32,
    pub rows: i32,
    /// 每块在原图上的边长（偶数）
    pub side: i32,
    /// 第一块的左上角
    pub x: i32,
    pub y: i32,
}

/// 画面里要用的那一块：裁切框，没裁切就是整幅
pub fn area_of(t: &StickerTask) -> Rect {
    let frame = t.info.size();
    t.crop.map_or(Rect::new(0, 0, frame.w, frame.h), |c| even_crop(c, frame))
}

pub fn max_columns(area: Size) -> i32 {
    (area.w / MIN_CROP_SIZE).min(MAX_COLUMNS)
}

pub fn max_rows(area: Size, cols: i32) -> i32 {
    (area.h / MIN_CROP_SIZE).min(MAX_TILES / cols.max(1))
}

impl Mosaic {
    /// 在 `area`（画面里要用的那一块）正中排 `cols` 列；`rows` 为 None 时取最接近原比例的行数。
    /// 行列数会收进允许范围；画面太小、切不出两块时返回 None
    pub fn fit(area: Rect, cols: i32, rows: Option<i32>) -> Option<Self> {
        let size = area.size();
        let most = max_columns(size);
        if most < 1 || max_rows(size, 1) < 1 {
            return None;
        }
        let cols = cols.clamp(1, most);
        let natural = (f64::from(cols) * f64::from(area.h) / f64::from(area.w)).round() as i32;
        let rows = rows.unwrap_or(natural).clamp(1, max_rows(size, cols));
        // 裁切框只能落在偶数像素上；边长也取偶数，相邻两块才不会错开或重叠
        let side = (area.w / cols).min(area.h / rows) & !1;
        let start = |from: i32, room: i32, n: i32| ((from + (room - side * n) / 2) & !1).max(from + (from & 1));
        let m = Self { cols, rows, side, x: start(area.x, area.w, cols), y: start(area.y, area.h, rows) };
        (cols * rows > 1).then_some(m)
    }

    /// 这张贴纸设定的切法；没设或画面太小时为 None
    pub fn of(t: &StickerTask) -> Option<Self> {
        let (cols, rows) = t.mosaic?;
        Self::fit(area_of(t), cols, Some(rows))
    }

    /// 把裁切框收成正好 `cols`×`rows` 块，一点不浪费。拖的是左边、上边时，右边、下边不动。
    /// 每块小得没法切时返回 None
    pub fn snap(crop: Rect, handle: Handle, (cols, rows): (i32, i32)) -> Option<Rect> {
        let side = (crop.w / cols.max(1)).min(crop.h / rows.max(1)) & !1;
        let (w, h) = (side * cols, side * rows);
        let x = if handle.is_left() { crop.x + crop.w - w } else { crop.x };
        let y = if handle.is_top() { crop.y + crop.h - h } else { crop.y };
        (side >= MIN_CROP_SIZE).then_some(Rect::new(x, y, w, h))
    }

    /// 所有块合起来的范围
    pub fn bounds(&self) -> Rect {
        Rect::new(self.x, self.y, self.side * self.cols, self.side * self.rows)
    }

    /// 拼好的样子：整个拼图范围作为一张。留着 `mosaic`，加了白边时成品仍按“列:行”的比例
    pub fn whole(&self, t: &StickerTask) -> StickerTask {
        StickerTask { crop: Some(self.bounds()), mosaic: Some((self.cols, self.rows)), ..t.clone() }
    }

    pub fn count(&self) -> usize {
        (self.cols * self.rows) as usize
    }

    /// 从左到右、从上到下
    pub fn tiles(&self) -> impl Iterator<Item = Rect> + '_ {
        let at = |i: i32| Rect::new(self.x + i % self.cols * self.side, self.y + i / self.cols * self.side, self.side, self.side);
        (0..self.cols * self.rows).map(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locked_crop_is_used_completely() {
        let crop = Rect::new(100, 60, 611, 407);
        for (handle, corner) in [(Handle::BottomRight, (100, 60)), (Handle::TopLeft, (711 - 600, 467 - 400))] {
            let r = Mosaic::snap(crop, handle, (6, 4)).unwrap();
            assert_eq!((r.x, r.y, r.w, r.h), (corner.0, corner.1, 600, 400));
        }
        let even = Mosaic::snap(Rect::new(100, 60, 610, 406), Handle::TopLeft, (6, 4)).unwrap();
        assert_eq!(Mosaic::fit(even, 6, Some(4)).unwrap().bounds(), even);
        assert_eq!(Mosaic::snap(Rect::new(0, 0, 90, 60), Handle::Move, (6, 4)), None, "每块只剩 15 像素");
    }

    #[test]
    fn tiles_touch_and_survive_cropping() {
        for (w, h) in [(1920, 1080), (501, 333), (720, 1281), (100, 100), (33, 900), (2000, 40)] {
            let frame = Size::new(w, h);
            for cols in 1..=MAX_COLUMNS {
                for rows in [None, Some(1), Some(3), Some(99)] {
                    let Some(m) = Mosaic::fit(Rect::new(0, 0, w, h), cols, rows) else { continue };
                    let tiles: Vec<Rect> = m.tiles().collect();
                    assert!(tiles.len() == m.count() && tiles.len() <= MAX_TILES as usize);
                    for (i, t) in tiles.iter().enumerate() {
                        // 转换时会再收成偶数并限制在画面内，不能因此移位
                        assert_eq!(even_crop(*t, frame), *t, "{w}x{h} {m:?}");
                        let (c, r) = (i as i32 % m.cols, i as i32 / m.cols);
                        assert_eq!((t.x, t.y), (tiles[0].x + c * m.side, tiles[0].y + r * m.side));
                    }
                }
            }
        }
    }

    #[test]
    fn follows_the_sticker() {
        let mut t = StickerTask { crop_radius: 0.5, mirror: true, start_time: Some(1.0), ..Default::default() };
        (t.info.width, t.info.height) = (600, 400);
        assert!(Mosaic::of(&t).is_none());
        t.mosaic = Some((3, 2));
        let m = Mosaic::of(&t).unwrap();
        assert_eq!(m.bounds(), Rect::new(0, 0, 600, 400));
        // 圆角、镜像、时间段都照旧，只是范围收到正好切得开
        let whole = m.whole(&t);
        assert_eq!((whole.crop, whole.mosaic), (Some(m.bounds()), Some((3, 2))));
        assert_eq!((whole.crop_radius, whole.mirror, whole.start_time), (0.5, true, Some(1.0)));
        // 改了裁切，切法跟着走
        t.crop = Some(Rect::new(100, 100, 300, 200));
        assert_eq!(Mosaic::of(&t).unwrap().bounds(), Rect::new(100, 100, 300, 200));
    }

    #[test]
    fn picks_natural_rows_and_stays_centred() {
        let m = Mosaic::fit(Rect::new(0, 0, 1000, 500), 6, None).unwrap();
        assert_eq!(m, Mosaic { cols: 6, rows: 3, side: 166, x: 2, y: 0 });
        // 只用裁切框里的部分
        let m = Mosaic::fit(Rect::new(200, 100, 400, 400), 4, None).unwrap();
        assert_eq!(m, Mosaic { cols: 4, rows: 4, side: 100, x: 200, y: 100 });
        assert_eq!(Mosaic::fit(Rect::new(0, 0, 3000, 3000), 12, None).unwrap().rows, 8);
        assert!(Mosaic::fit(Rect::new(0, 0, 10, 10), 4, None).is_none());
        assert!(Mosaic::fit(Rect::new(0, 0, 20, 20), 4, None).is_none());
    }
}
