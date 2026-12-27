//! 切成表情拼图：选行列数、看切法。列表里仍是一张，转换时才切开。选中多张时一起切。

use std::sync::Arc;

use slint::ComponentHandle;
use tsm_core::model::StickerTask;
use tsm_core::mosaic::{self, Mosaic, TILE_EMOJI, area_of};
use tsm_core::spec::{EMOJI_SIDE, OutputMode};
use tsm_core::tr;
use tsm_media::{cancel_flag, stills};

use crate::app::{App, post, spawn, with};
use crate::grid::to_image;
use crate::*;

const DEFAULT_COLUMNS: i32 = 6;
const PREVIEW_SIDE: i32 = 900;

/// 正在切的几张
#[derive(Default)]
pub struct Cutting {
    ids: Vec<String>,
    /// 对话框里显示的是哪一张
    shown: String,
    cols: i32,
    /// None 是按每张自己的比例来定
    rows: Option<i32>,
}

impl Cutting {
    fn cut(&self, t: &StickerTask) -> Option<Mosaic> {
        Mosaic::fit(area_of(t), self.cols, self.rows)
    }
}

impl App {
    pub fn open_mosaic(&mut self) {
        let able =
            |t: &Arc<StickerTask>| t.info.is_valid() && !self.is_missing(t) && Mosaic::fit(area_of(t), DEFAULT_COLUMNS, None).is_some();
        let tasks: Vec<_> = self.selected_tasks().into_iter().filter(able).collect();
        let Some(t) = self.current_task().filter(able).or_else(|| tasks.first().cloned()) else {
            self.warn(tr!("画面太小，切不成拼图"));
            return;
        };
        let (cols, rows) = t.mosaic.unwrap_or((DEFAULT_COLUMNS, 0));
        let natural = Mosaic::fit(area_of(&t), cols, None).map_or(0, |m| m.rows);
        self.mosaic = Cutting {
            ids: tasks.iter().map(|t| t.id.clone()).collect(),
            shown: t.id.clone(),
            cols,
            rows: (rows > 0 && rows != natural).then_some(rows),
        };
        // 圆角由对话框按拼图的范围来画
        let whole = Arc::new(StickerTask { crop_radius: 0.0, mosaic: None, look: Default::default(), ..(*t).clone() });
        let rough = self.thumb_of(&whole).unwrap_or_default();
        let area = area_of(&t);
        let ui = self.ui.global::<MosaicView>();
        ui.set_picture(rough);
        ui.set_aspect(area.w as f32 / area.h as f32);
        ui.set_radius(t.crop_radius as f32);
        ui.set_editing(tasks.iter().any(|t| t.mosaic.is_some()));
        ui.set_note(
            if tasks.len() > 1 {
                tr!("选中的 {n} 张都这样切。没改行数的话，各自按自己的比例来定", n = tasks.len())
            } else {
                String::new()
            }
            .into(),
        );
        self.show_cut();
        self.open_layer(Layer::Mosaic);
        spawn("拼图预览", move || {
            let picture = stills::thumbnail(&whole, PREVIEW_SIDE, &cancel_flag());
            post(move |a| {
                if a.mosaic.shown == whole.id
                    && let Ok(p) = picture
                {
                    a.ui.global::<MosaicView>().set_picture(to_image(&p));
                }
            });
        });
    }

    /// `rows` 为 0 时按原比例决定
    fn lay_mosaic(&mut self, cols: i32, rows: i32) {
        (self.mosaic.cols, self.mosaic.rows) = (cols, (rows > 0).then_some(rows));
        self.show_cut();
    }

    fn show_cut(&self) {
        let Some(t) = self.doc.get(&self.mosaic.shown) else { return };
        let area = area_of(t);
        let Some(m) = self.mosaic.cut(t) else { return };
        let all = self.mosaic.ids.iter().filter_map(|id| self.mosaic.cut(self.doc.get(id)?));
        let ui = self.ui.global::<MosaicView>();
        ui.set_cols(m.cols);
        ui.set_rows(m.rows);
        ui.set_max_cols(mosaic::max_columns(area.size()));
        ui.set_max_rows(mosaic::max_rows(area.size(), m.cols));
        ui.set_left((m.x - area.x) as f32 / area.w as f32);
        ui.set_top((m.y - area.y) as f32 / area.h as f32);
        ui.set_cell_w(m.side as f32 / area.w as f32);
        ui.set_cell_h(m.side as f32 / area.h as f32);
        ui.set_count(all.map(|m| m.count() as i32).sum());
        ui.set_small(m.side < EMOJI_SIDE);
    }

    fn apply_mosaic(&mut self) {
        let ui = self.ui.global::<MosaicView>();
        let (cols, count) = (ui.get_cols(), ui.get_count());
        let cutting = std::mem::take(&mut self.mosaic);
        self.close_layer();
        self.doc.update(tr!("切成表情拼图"), None, &cutting.ids, |t| {
            let Some(m) = cutting.cut(t) else { return };
            t.mosaic = Some((m.cols, m.rows));
            if t.emoji.is_empty() {
                t.emoji = TILE_EMOJI.into();
            }
        });
        // 拼图只能用自定义表情来拼
        self.set(|s| s.output_mode = OutputMode::Emoji);
        self.changed();
        self.undoable(tr!("转换时会切成 {n} 个表情。发送时按编号来，每行 {cols} 个", n = count, cols = cols));
    }

    fn clear_mosaic(&mut self) {
        let cutting = std::mem::take(&mut self.mosaic);
        self.close_layer();
        self.doc.update(tr!("取消拼图"), None, &cutting.ids, |t| {
            t.mosaic = None;
            if t.emoji == TILE_EMOJI {
                t.emoji.clear();
            }
        });
        self.changed();
        self.undoable(tr!("不切了，会作为一整张输出"));
    }
}

pub fn connect(ui: &AppWindow) {
    let v = ui.global::<MosaicView>();
    v.on_open(|| with(App::open_mosaic));
    v.on_lay(|cols, rows| with(move |a| a.lay_mosaic(cols, rows)));
    v.on_apply(|| with(App::apply_mosaic));
    v.on_clear(|| with(App::clear_mosaic));
}

#[cfg(test)]
mod tests {
    use super::*;
    use tsm_core::model::MediaInfo;

    #[test]
    fn rows_follow_each_picture_unless_chosen() {
        let task = |w, h| StickerTask { info: MediaInfo { width: w, height: h, ..Default::default() }, ..Default::default() };
        let (wide, tall) = (task(1200, 600), task(600, 1200));
        let mut c = Cutting { cols: 4, ..Default::default() };
        let rows = |c: &Cutting| (c.cut(&wide).unwrap().rows, c.cut(&tall).unwrap().rows);
        assert_eq!(rows(&c), (2, 8));
        c.rows = Some(3);
        assert_eq!(rows(&c), (3, 3));
    }
}
