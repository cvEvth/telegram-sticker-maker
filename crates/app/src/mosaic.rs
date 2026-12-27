//! 切成表情拼图：选行列数、看切法。列表里仍是一张，转换时才切开。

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

impl App {
    pub fn open_mosaic(&mut self) {
        let Some(t) = self.current_task().filter(|t| t.info.is_valid() && !self.is_missing(t)) else { return };
        let area = area_of(&t);
        if Mosaic::fit(area, DEFAULT_COLUMNS, None).is_none() {
            self.warn(tr!("画面太小，切不成拼图"));
            return;
        }
        self.mosaic = Some(t.id.clone());
        // 圆角由对话框按拼图的范围来画
        let whole = Arc::new(StickerTask { crop_radius: 0.0, mosaic: None, look: Default::default(), ..(*t).clone() });
        let rough = self.thumb_of(&whole).unwrap_or_default();
        let ui = self.ui.global::<MosaicView>();
        ui.set_picture(rough);
        ui.set_aspect(area.w as f32 / area.h as f32);
        ui.set_radius(t.crop_radius as f32);
        ui.set_editing(t.mosaic.is_some());
        let (cols, rows) = t.mosaic.unwrap_or((DEFAULT_COLUMNS, 0));
        self.lay_mosaic(cols, rows);
        self.open_layer(Layer::Mosaic);
        spawn("拼图预览", move || {
            let picture = stills::thumbnail(&whole, PREVIEW_SIDE, &cancel_flag());
            post(move |a| {
                if a.mosaic.as_ref() == Some(&whole.id)
                    && let Ok(p) = picture
                {
                    a.ui.global::<MosaicView>().set_picture(to_image(&p));
                }
            });
        });
    }

    /// `rows` 为 0 时按原比例决定
    fn lay_mosaic(&mut self, cols: i32, rows: i32) {
        let Some(t) = self.mosaic.as_ref().and_then(|id| self.doc.get(id)) else { return };
        let area = area_of(t);
        let Some(m) = Mosaic::fit(area, cols, (rows > 0).then_some(rows)) else { return };
        let ui = self.ui.global::<MosaicView>();
        ui.set_cols(m.cols);
        ui.set_rows(m.rows);
        ui.set_max_cols(mosaic::max_columns(area.size()));
        ui.set_max_rows(mosaic::max_rows(area.size(), m.cols));
        ui.set_left((m.x - area.x) as f32 / area.w as f32);
        ui.set_top((m.y - area.y) as f32 / area.h as f32);
        ui.set_cell_w(m.side as f32 / area.w as f32);
        ui.set_cell_h(m.side as f32 / area.h as f32);
        ui.set_count(m.count() as i32);
        ui.set_small(m.side < EMOJI_SIDE);
    }

    fn apply_mosaic(&mut self) {
        let ui = self.ui.global::<MosaicView>();
        let (cols, rows, count) = (ui.get_cols(), ui.get_rows(), ui.get_count());
        let Some(id) = self.mosaic.take() else { return };
        self.close_layer();
        self.doc.update(tr!("切成表情拼图"), None, &[id], |t| {
            t.mosaic = Some((cols, rows));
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
        let Some(id) = self.mosaic.take() else { return };
        self.close_layer();
        self.doc.update(tr!("取消拼图"), None, &[id], |t| {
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
