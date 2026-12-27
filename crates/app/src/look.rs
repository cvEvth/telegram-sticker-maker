//! 外观：白边、阴影。改动对选中的每一张都生效；剪辑页里选中的就是当前片段。

use slint::ComponentHandle;
use tsm_core::look::OUTLINES;
use tsm_core::model::StickerTask;
use tsm_core::tr;

use crate::app::{App, with};
use crate::*;

/// 每一张都一样时给出这个值
fn common<T: PartialEq>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.all(|v| v == first).then_some(first)
}

/// 最接近的一档
fn outline_step(px: i32) -> i32 {
    (0..OUTLINES.len()).min_by_key(|i| (OUTLINES[*i] - px).abs()).unwrap_or(0) as i32
}

impl App {
    fn open_look(&mut self) {
        self.ui.global::<Inspector>().set_page(2);
        self.set_side(0);
    }

    pub fn sync_look(&self) {
        let tasks = self.selected_tasks();
        let ui = self.ui.global::<LookView>();
        ui.set_outline(common(tasks.iter().map(|t| outline_step(t.look.outline))).unwrap_or(-1));
        let shadow = common(tasks.iter().map(|t| t.look.shadow));
        ui.set_shadow(shadow == Some(true));
        ui.set_shadow_mixed(shadow.is_none() && !tasks.is_empty());
    }

    /// 改选中的每一张；`group` 相同的连续改动合并成一步撤销
    fn restyle(&mut self, label: String, group: Option<&str>, change: impl Fn(&mut StickerTask)) {
        let ids = self.selected_ids();
        if self.doc.update(label, group, &ids, change) {
            self.changed();
        }
    }
}

pub fn connect(ui: &AppWindow) {
    let v = ui.global::<LookView>();
    v.on_open(|| with(App::open_look));
    v.on_set_outline(|i| {
        with(move |a| {
            let px = OUTLINES[(i as usize).min(OUTLINES.len() - 1)];
            a.restyle(tr!("白边"), None, |t| t.look.outline = px);
        })
    });
    v.on_set_shadow(|on| with(move |a| a.restyle(tr!("阴影"), None, |t| t.look.shadow = on)));
}
