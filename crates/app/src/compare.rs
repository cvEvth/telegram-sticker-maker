//! 原片和成品的对比：侧栏里是滑块，放大后有更多对比方式。画面由 `csm_media::compare` 成对取来。

use std::path::PathBuf;
use std::sync::Arc;

use csm_core::model::{Size, StickerTask};
use csm_media::compare::{Comparer, Pair, Request, Update};
use parking_lot::Mutex;
use slint::{ComponentHandle, Image, Model};

use crate::app::{App, post, with};
use crate::grid::to_image;
use crate::*;

const DIFFERENCE: i32 = 4;

/// 还没画到界面上的内容；界面来不及画时，新的盖掉旧的
#[derive(Default)]
struct Waiting {
    posted: bool,
    pair: Option<Box<Pair>>,
    at: f32,
    problem: Option<String>,
}

pub struct Comparing {
    comparer: Comparer,
    waiting: Arc<Mutex<Waiting>>,
}

impl App {
    pub fn start_compare(&mut self, task: &StickerTask, result: PathBuf, size: Size) {
        let request = Request { task: task.clone(), mode: self.settings.output_mode, result, size };
        let waiting = Arc::new(Mutex::new(Waiting::default()));
        let slot = waiting.clone();
        let comparer = Comparer::open(request, true, self.wants_difference(), move |update| {
            let mut w = slot.lock();
            match update {
                Update::Shown { pair, at } => {
                    w.at = at;
                    // 后来的没有新画面时，之前那幅还要画
                    w.pair = pair.or(w.pair.take());
                }
                Update::Failed(e) => {
                    log::warn!("对比失败: {e}");
                    w.problem = Some(e);
                }
            }
            if !std::mem::replace(&mut w.posted, true) {
                let slot = slot.clone();
                post(move |a| a.show_pair(&slot));
            }
        });
        self.preview.comparing = Some(Comparing { comparer, waiting });
        self.ui.global::<Inspector>().set_playing(true);
    }

    fn show_pair(&self, slot: &Arc<Mutex<Waiting>>) {
        // 已经换成别的贴纸了
        if self.preview.comparing.as_ref().is_none_or(|c| !Arc::ptr_eq(&c.waiting, slot)) {
            return;
        }
        let (pair, at, problem) = {
            let mut w = slot.lock();
            w.posted = false;
            (w.pair.take(), w.at, w.problem.take())
        };
        let ui = self.ui.global::<CompareView>();
        ui.set_at(at);
        if let Some(p) = pair {
            ui.set_before(to_image(&p.before));
            ui.set_after(to_image(&p.after));
            if let Some(d) = &p.difference {
                ui.set_difference(to_image(d));
            }
            ui.set_ready(true);
        }
        if let Some(e) = problem {
            ui.set_problem(e.into());
        }
    }

    pub fn clear_compare(&self) {
        let ui = self.ui.global::<CompareView>();
        ui.set_ready(false);
        ui.set_problem("".into());
        ui.set_at(0.0);
        for set in [CompareView::set_before, CompareView::set_after, CompareView::set_difference] {
            set(&ui, Image::default());
        }
    }

    /// 相减要逐点计算，看的时候才做
    fn wants_difference(&self) -> bool {
        self.main().get_layer() == Layer::Compare && self.ui.global::<CompareView>().get_mode() == DIFFERENCE
    }

    /// 对比方式、速度或弹层变了；侧栏里没有调速度的地方，总是原速
    pub fn sync_compare(&self) {
        if let Some(c) = &self.preview.comparing {
            c.comparer.set_difference(self.wants_difference());
            let ui = self.ui.global::<CompareView>();
            let chosen = ui.get_speeds().row_data(ui.get_speed() as usize);
            c.comparer.set_speed(chosen.filter(|_| self.main().get_layer() == Layer::Compare).unwrap_or(1.0));
        }
    }

    pub fn play_compare(&self, on: bool) {
        if let Some(c) = &self.preview.comparing {
            c.comparer.set_playing(on);
        }
    }

    fn open_compare(&mut self) {
        self.open_layer(Layer::Compare);
        self.sync_compare();
    }

    fn seek_compare(&self, at: f32) {
        if let Some(c) = &self.preview.comparing {
            c.comparer.seek(at);
        }
    }
}

pub fn connect(ui: &AppWindow) {
    let v = ui.global::<CompareView>();
    v.on_open(|| with(App::open_compare));
    v.on_set_mode(|mode| {
        with(move |a| {
            a.ui.global::<CompareView>().set_mode(mode);
            a.sync_compare();
        })
    });
    v.on_set_speed(|speed| {
        with(move |a| {
            a.ui.global::<CompareView>().set_speed(speed);
            a.sync_compare();
        })
    });
    v.on_seek(|at| with(move |a| a.seek_compare(at)));
}
