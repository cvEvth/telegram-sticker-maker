//! 切成表情拼图：选行列数、看切法、把一张换成一组。

use std::sync::Arc;

use slint::ComponentHandle;
use tsm_core::filter_graph::even_crop;
use tsm_core::model::{Rect, StickerTask};
use tsm_core::mosaic::{self, Mosaic, TILE_EMOJI};
use tsm_core::spec::{EMOJI_SIDE, OutputMode};
use tsm_core::tr;
use tsm_media::cancel_flag;
use tsm_media::stills;

use crate::app::{App, post, spawn, with};
use crate::grid::to_image;
use crate::*;

const DEFAULT_COLUMNS: i32 = 6;
const PREVIEW_SIDE: i32 = 900;

fn area_of(t: &StickerTask) -> Rect {
    let frame = t.info.size();
    t.crop.map_or(Rect::new(0, 0, frame.w, frame.h), |c| even_crop(c, frame))
}

/// 一张 → 一组，从左到右、从上到下
fn split(task: &StickerTask, m: &Mosaic) -> Vec<Arc<StickerTask>> {
    let tile = |crop| StickerTask {
        id: StickerTask::new_id(),
        crop: Some(crop),
        crop_radius: 0.0,
        emoji: if task.emoji.is_empty() { TILE_EMOJI.into() } else { task.emoji.clone() },
        clip_group_id: String::new(),
        clip_id: String::new(),
        ..task.clone()
    };
    m.tiles().map(|crop| Arc::new(tile(crop))).collect()
}

impl App {
    pub fn open_mosaic(&mut self) {
        let Some(t) = self.current_task().filter(|t| t.info.is_valid() && !self.is_missing(t)) else { return };
        if Mosaic::fit(area_of(&t), DEFAULT_COLUMNS, None).is_none() {
            self.warn(tr!("画面太小，切不成拼图"));
            return;
        }
        self.mosaic = Some(t.id.clone());
        let area = area_of(&t);
        let rough = self.thumb_of(&t).unwrap_or_default();
        let ui = self.ui.global::<MosaicView>();
        ui.set_picture(rough);
        ui.set_aspect(area.w as f32 / area.h as f32);
        self.lay_mosaic(DEFAULT_COLUMNS, 0);
        self.open_layer(Layer::Mosaic);
        // 切开后不带圆角，预览也不带
        let whole = StickerTask { crop_radius: 0.0, ..(*t).clone() };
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
        let (cols, rows) = (ui.get_cols(), ui.get_rows());
        let Some(t) = self.mosaic.take().and_then(|id| self.doc.get(&id).cloned()) else { return };
        let Some(m) = Mosaic::fit(area_of(&t), cols, Some(rows)) else { return };
        self.close_layer();
        let tiles = split(&t, &m);
        let ids: Vec<String> = tiles.iter().map(|t| t.id.clone()).collect();
        self.doc.edit(tr!("切成表情拼图"), None, |tasks| {
            if let Some(i) = tasks.iter().position(|x| x.id == t.id) {
                tasks.splice(i..=i, tiles);
            }
        });
        // 拼图只能用自定义表情来拼
        self.set(|s| s.output_mode = OutputMode::Emoji);
        let first = ids[0].clone();
        self.select.set(ids);
        self.grid.animate();
        self.changed();
        self.flush();
        self.reveal_id(&first);
        self.undoable(tr!("切成了 {n} 个表情。发送时按编号来，每行 {cols} 个", n = m.count(), cols = m.cols));
    }
}

pub fn connect(ui: &AppWindow) {
    let v = ui.global::<MosaicView>();
    v.on_open(|| with(App::open_mosaic));
    v.on_lay(|cols, rows| with(move |a| a.lay_mosaic(cols, rows)));
    v.on_apply(|| with(App::apply_mosaic));
}

#[cfg(test)]
mod tests {
    use super::*;
    use tsm_core::model::MediaInfo;

    #[test]
    fn tiles_keep_everything_but_the_crop() {
        let info = MediaInfo { width: 600, height: 400, is_video: true, duration: 5.0, ..Default::default() };
        let t = StickerTask {
            start_time: Some(1.0),
            end_time: Some(3.0),
            mirror: true,
            crop_radius: 0.5,
            ..StickerTask::from_media("a.mp4", info)
        };
        let tiles = split(&t, &Mosaic::fit(area_of(&t), 3, None).unwrap());
        assert_eq!(tiles.len(), 6);
        assert_eq!(tiles[4].crop, Some(Rect::new(200, 200, 200, 200)));
        // 每块播放同一段，动起来才对得上
        assert!(tiles.iter().all(|x| (x.start_time, x.end_time, x.mirror) == (Some(1.0), Some(3.0), true)));
        assert!(tiles.iter().all(|x| x.crop_radius == 0.0 && x.emoji == TILE_EMOJI && x.id != t.id));
    }
}
