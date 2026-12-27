//! 贴纸网格：每张的状态、选择、缩略图，以及只渲染可见部分的卡片回收。

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use slint::{ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode, VecModel};
use tsm_core::format::format_bytes;
use tsm_core::model::StickerTask;
use tsm_core::mosaic::Mosaic;
use tsm_core::spec::{self, OutputMode};
use tsm_core::tr;
use tsm_media::cancel_flag;
use tsm_media::stills::{self, Picture};

use crate::app::{App, post, with};
use crate::pool::Pool;
use crate::results::result_key;
use crate::*;

// ---------------------------------------------------------------- 状态

#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    /// 参数的指纹，改了什么就会变
    pub key: String,
    /// 每个输出文件的结果；拼图有多个，按发送顺序
    pub parts: Vec<String>,
    pub state: CardState,
    /// 失败原因
    pub note: String,
    pub size: u64,
    /// 最大的一个文件，看有没有接近上限
    pub largest: u64,
    pub progress: f32,
}

impl Status {
    pub fn is_failed(&self) -> bool {
        self.state == CardState::Failed
    }
    pub fn is_todo(&self) -> bool {
        !matches!(self.state, CardState::Failed | CardState::Done)
    }
}

/// 这张贴纸的体积上限
pub fn size_limit(t: &StickerTask, mode: OutputMode) -> u64 {
    match mode {
        OutputMode::Emoji => spec::EMOJI_LIMIT,
        OutputMode::Sticker if t.info.is_video => spec::STICKER_VIDEO_LIMIT,
        OutputMode::Sticker => spec::STICKER_STATIC_LIMIT,
    }
}

/// "2.3 秒"、"1:05"
pub fn length_text(seconds: f64) -> String {
    if seconds >= 60.0 {
        let whole = seconds.round() as i64;
        return format!("{}:{:02}", whole / 60, whole % 60);
    }
    let text = format!("{seconds:.1}");
    tr!("{seconds} 秒", seconds = text.strip_suffix(".0").unwrap_or(&text))
}

pub fn to_image(p: &Picture) -> Image {
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&p.rgba, p.width, p.height))
}

// ---------------------------------------------------------------- 选择

#[derive(Default)]
pub struct Selection {
    pub ids: HashSet<String>,
    /// Shift 连选的起点
    anchor: Option<String>,
    /// 最近操作的一张，属性栏显示它
    pub current: Option<String>,
    /// 按在已选中的卡片上：松开时若没有拖动，就只留这一张
    collapse: Option<String>,
}

impl Selection {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn set_single(&mut self, id: Option<String>) {
        self.clear();
        self.ids.extend(id.clone());
        self.anchor = id.clone();
        self.current = id;
    }

    pub fn set(&mut self, ids: impl IntoIterator<Item = String>) {
        let ids: Vec<String> = ids.into_iter().collect();
        self.current = self.current.take().filter(|c| ids.contains(c)).or_else(|| ids.first().cloned());
        self.anchor = self.current.clone();
        self.ids = ids.into_iter().collect();
    }
}

// ---------------------------------------------------------------- 缩略图

const THUMBS_KEPT: usize = 160;

pub struct Thumbs {
    pool: Pool,
    ready: HashMap<String, (Image, u64)>,
    waiting: HashSet<String>,
    broken: HashSet<String>,
    /// 每张贴纸最近一次的画面；改了裁切后，新图出来前先显示旧的
    last: HashMap<String, Image>,
    clock: u64,
}

impl Thumbs {
    pub fn new() -> Self {
        Self {
            pool: Pool::new("缩略图", 3),
            ready: HashMap::new(),
            waiting: HashSet::new(),
            broken: HashSet::new(),
            last: HashMap::new(),
            clock: 0,
        }
    }

    pub fn get(&mut self, t: &Arc<StickerTask>, stamp: (i64, u64), side: i32) -> Option<Image> {
        let look = t.look.key();
        let key =
            format!("{}|{stamp:?}|{:.3}|{:?}|{:.3}|{}{look}|{:?}", t.input_path, t.start(), t.crop, t.crop_radius, t.mirror, t.mosaic);
        self.clock += 1;
        if let Some((image, used)) = self.ready.get_mut(&key) {
            *used = self.clock;
            return Some(image.clone());
        }
        if !self.broken.contains(&key) && self.waiting.insert(key.clone()) {
            let t = t.clone();
            self.pool.run(move || {
                let picture = stills::thumbnail(&t, side, &cancel_flag());
                post(move |a| a.thumb_ready(key, &t.id, picture));
            });
        }
        self.last.get(&t.id).cloned()
    }

    fn trim(&mut self) {
        if self.ready.len() > THUMBS_KEPT + 40 {
            let mut ages: Vec<u64> = self.ready.values().map(|v| v.1).collect();
            ages.sort_unstable();
            let oldest = ages[ages.len() - THUMBS_KEPT];
            self.ready.retain(|_, v| v.1 >= oldest);
        }
    }
}

// ---------------------------------------------------------------- 网格

pub struct GridView {
    cards: Rc<VecModel<Card>>,
    /// 贴纸 → 卡片位。同一张贴纸一直用同一个卡片，重新排列时才能平滑移动
    slots: HashMap<String, usize>,
    pub top: f32,
    height: f32,
    pub cols: i32,
    row: f32,
    settle: Timer,
    ui: slint::Weak<AppWindow>,
}

impl GridView {
    pub fn new(ui: &AppWindow) -> Self {
        let cards = Rc::new(VecModel::default());
        ui.global::<Grid>().set_cards(ModelRc::from(cards.clone()));
        Self { cards, slots: HashMap::new(), top: 0.0, height: 800.0, cols: 4, row: 260.0, settle: Timer::default(), ui: ui.as_weak() }
    }

    /// 接下来的位置变化用动画过渡
    pub fn animate(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        ui.global::<Grid>().set_moving(true);
        let weak = self.ui.clone();
        self.settle.start(TimerMode::SingleShot, Duration::from_millis(320), move || {
            if let Some(ui) = weak.upgrade() {
                ui.global::<Grid>().set_moving(false);
            }
        });
    }
}

impl App {
    fn thumb_ready(&mut self, key: String, id: &str, picture: tsm_media::Result<Picture>) {
        self.thumbs.waiting.remove(&key);
        match picture {
            Ok(p) => {
                let image = to_image(&p);
                self.thumbs.last.insert(id.to_owned(), image.clone());
                self.thumbs.clock += 1;
                self.thumbs.ready.insert(key, (image, self.thumbs.clock));
                self.thumbs.trim();
            }
            Err(e) => {
                log::warn!("缩略图失败: {e}");
                self.thumbs.broken.insert(key);
            }
        }
        self.sync_grid();
        self.sync_inspector();
        self.editor_thumb_ready();
    }

    pub fn thumb_of(&mut self, t: &Arc<StickerTask>) -> Option<Image> {
        let stamp = (*self.stamps.get(&t.input_path)?)?;
        let side = (232.0 * self.ui.window().scale_factor()).clamp(200.0, 480.0) as i32;
        match self.tiling(t) {
            Some(m) => self.thumbs.get(&Arc::new(m.whole(t)), stamp, side),
            None if t.mosaic.is_some() => self.thumbs.get(&Arc::new(StickerTask { mosaic: None, ..(**t).clone() }), stamp, side),
            None => self.thumbs.get(t, stamp, side),
        }
    }

    pub fn viewport_changed(&mut self, top: f32, height: f32, cols: i32, row: f32) {
        let g = &mut self.grid;
        (g.top, g.height, g.cols, g.row) = (top, height, cols, row.max(1.0));
        self.sync_grid();
    }

    /// 切成拼图时的切法。拼图要用自定义表情来拼，输出普通贴纸时不切
    pub fn tiling(&self, t: &StickerTask) -> Option<Mosaic> {
        Mosaic::of(t).filter(|_| self.settings.output_mode == OutputMode::Emoji)
    }

    /// 这张会输出的每个文件对应的结果
    pub fn parts_of(&self, t: &StickerTask) -> Vec<String> {
        let stamp = self.stamps.get(&t.input_path).copied().flatten().unwrap_or_default();
        let key = |t: &StickerTask| result_key(t, stamp, self.settings.output_mode, self.settings.encode_preset);
        match self.tiling(t) {
            // 各块的画面来自同一张，改了什么都要一起重来
            Some(m) => {
                let whole = key(&m.whole(t));
                (0..m.count()).map(|i| format!("{whole}-{}x{}-{i}", m.cols, m.rows)).collect()
            }
            None => vec![key(t)],
        }
    }

    pub fn refresh_status(&mut self) {
        let status = self
            .doc
            .tasks()
            .iter()
            .map(|t| {
                let parts = self.parts_of(t);
                let key = parts[0].clone();
                let sizes: Vec<u64> = parts.iter().filter_map(|k| self.results.get(k)).map(|e| e.size).collect();
                let missing = self.is_missing(t);
                let mut s = Status { state: CardState::Pending, note: String::new(), size: 0, largest: 0, progress: 0.0, key, parts };
                if let Some(p) = self.progress_of(&s.parts) {
                    (s.state, s.progress) = (CardState::Running, p);
                } else if sizes.len() == s.parts.len() {
                    (s.state, s.size) = (CardState::Done, sizes.iter().sum());
                    s.largest = sizes.into_iter().max().unwrap_or(0);
                } else if missing {
                    (s.state, s.note) = (CardState::Failed, tr!("找不到原文件。右键可以重新指定它的位置。"));
                } else if let Some(error) = self.converter.failure(&s.parts) {
                    (s.state, s.note) = (CardState::Failed, error.to_owned());
                } else if self.converter.is_queued(&t.id) {
                    s.state = CardState::Queued;
                } else if self.converter.was_done(&t.id) {
                    s.state = CardState::Stale;
                }
                s
            })
            .collect();
        self.status = status;
    }

    pub fn status_of(&self, id: &str) -> Option<&Status> {
        self.status.get(self.doc.index_of(id)?)
    }

    pub fn refresh_shown(&mut self) {
        let filter = self.filter;
        let keep = |s: &Status| match filter {
            1 => s.is_todo(),
            2 => s.is_failed(),
            _ => true,
        };
        self.shown = self.status.iter().enumerate().filter(|(_, s)| keep(s)).map(|(i, _)| i).collect();
        // 撤销等操作可能让选中的贴纸消失
        let doc = &self.doc;
        self.select.ids.retain(|id| doc.index_of(id).is_some());
        if self.select.current.as_ref().is_none_or(|c| !self.select.ids.contains(c)) {
            let first = doc.tasks().iter().find(|t| self.select.ids.contains(&t.id));
            self.select.current = first.map(|t| t.id.clone());
        }
    }

    pub fn set_filter(&mut self, filter: i32) {
        self.filter = filter;
        self.grid.animate();
        self.ui.global::<Grid>().set_scroll(0.0);
        self.touch();
        self.focus();
    }

    fn card(&mut self, index: usize) -> Card {
        let at = self.shown[index];
        let (t, s) = (self.doc.tasks()[at].clone(), self.status[at].clone());
        let thumb = self.thumb_of(&t);
        let tiling = self.tiling(&t);
        // 编号就是输出文件的编号，拼图占一段
        let first = self.status[..at].iter().map(|s| s.parts.len()).sum::<usize>() + 1;
        let number = match s.parts.len() {
            1 => format!("{first:03}"),
            n => format!("{first:03}–{:03}", first + n - 1),
        };
        let limit = size_limit(&t, self.settings.output_mode);
        let size_text = match s.state {
            CardState::Done => format_bytes(s.size),
            CardState::Failed => tr!("失败"),
            CardState::Queued => tr!("排队中"),
            CardState::Stale => tr!("已改动"),
            CardState::Pending => tr!("待转换"),
            CardState::Running => String::new(),
        };
        Card {
            used: true,
            index: index as i32,
            number: number.into(),
            cols: tiling.map_or(0, |m| m.cols),
            rows: tiling.map_or(0, |m| m.rows),
            name: t.info.file_name.as_str().into(),
            has_thumb: thumb.is_some(),
            thumb: thumb.unwrap_or_default(),
            emoji: t.emoji.as_str().into(),
            keywords: t.keywords.join(&tr!("、")).into(),
            length: if t.info.is_video { length_text(t.effective_duration()) } else { String::new() }.into(),
            is_video: t.info.is_video,
            state: s.state,
            note: s.note.into(),
            size_text: size_text.into(),
            fill: s.largest as f32 / limit as f32,
            progress: s.progress,
            selected: self.select.ids.contains(&t.id),
        }
    }

    /// 更新可见范围内的卡片；没变的不动
    pub fn sync_grid(&mut self) {
        let ui = self.ui.global::<Grid>();
        ui.set_total(self.shown.len() as i32);
        ui.set_can_drag(self.filter == 0 && self.shown.len() > 1);

        let cols = self.grid.cols.max(1) as usize;
        let first = ((self.grid.top / self.grid.row).floor() as i64 - 1).max(0) as usize * cols;
        let rows = (self.grid.height / self.grid.row).ceil() as usize + 3;
        let range = first.min(self.shown.len())..(first + rows * cols).min(self.shown.len());

        let ids: HashMap<String, usize> = range.map(|i| (self.doc.tasks()[self.shown[i]].id.clone(), i)).collect();
        self.grid.slots.retain(|id, _| ids.contains_key(id));
        let mut free: Vec<bool> = vec![true; self.grid.cards.row_count().max(ids.len())];
        self.grid.slots.values().for_each(|&s| free[s] = false);
        let mut spare = (0..free.len()).filter(|&s| free[s]).collect::<Vec<_>>().into_iter();
        let mut wanted: Vec<(usize, usize)> = Vec::with_capacity(ids.len());
        // 按显示顺序分配，避免卡片位的次序随机
        let mut ordered: Vec<_> = ids.into_iter().collect();
        ordered.sort_unstable_by_key(|x| x.1);
        for (id, index) in ordered {
            let slot = *self.grid.slots.entry(id).or_insert_with(|| spare.next().expect("卡片位不够"));
            wanted.push((slot, index));
        }
        while self.grid.cards.row_count() < free.len() {
            self.grid.cards.push(Card::default());
        }
        let mut used = vec![false; free.len()];
        for (slot, index) in wanted {
            used[slot] = true;
            let card = self.card(index);
            if self.grid.cards.row_data(slot).as_ref() != Some(&card) {
                self.grid.cards.set_row_data(slot, card);
            }
        }
        for (slot, _) in used.iter().enumerate().filter(|(_, u)| !**u) {
            if self.grid.cards.row_data(slot).is_some_and(|c| c.used) {
                self.grid.cards.set_row_data(slot, Card::default());
            }
        }
    }

    // ------------------------------------------------------------ 选择

    pub fn id_at(&self, index: i32) -> Option<String> {
        self.shown.get(index as usize).map(|&i| self.doc.tasks()[i].id.clone())
    }

    /// 选中的贴纸，按列表顺序
    pub fn selected_ids(&self) -> Vec<String> {
        self.doc.tasks().iter().filter(|t| self.select.ids.contains(&t.id)).map(|t| t.id.clone()).collect()
    }

    fn shown_index(&self, id: &str) -> Option<usize> {
        let at = self.doc.index_of(id)?;
        self.shown.binary_search(&at).ok()
    }

    pub fn press(&mut self, index: i32, ctrl: bool, shift: bool) {
        self.focus();
        let Some(id) = self.id_at(index) else { return };
        self.select.collapse = None;
        if shift {
            self.extend_to(index as usize, ctrl);
        } else if ctrl {
            if !self.select.ids.remove(&id) {
                self.select.ids.insert(id.clone());
                self.select.current = Some(id.clone());
            }
            self.select.anchor = Some(id);
        } else if self.select.ids.contains(&id) && self.select.ids.len() > 1 {
            self.select.collapse = Some(id);
        } else {
            self.select.set_single(Some(id));
        }
        self.touch();
    }

    pub fn release(&mut self, index: i32) {
        let Some(id) = self.id_at(index) else { return };
        if self.select.collapse.take().as_ref() == Some(&id) {
            self.select.set_single(Some(id));
            self.touch();
        }
    }

    fn extend_to(&mut self, index: usize, keep: bool) {
        let from = self.select.anchor.as_deref().and_then(|a| self.shown_index(a)).unwrap_or(index);
        if !keep {
            self.select.ids.clear();
        }
        let range = from.min(index)..=from.max(index);
        let ids: Vec<String> = range.filter_map(|i| self.id_at(i as i32)).collect();
        self.select.ids.extend(ids);
        self.select.current = self.id_at(index as i32);
        self.select.anchor = self.id_at(from as i32);
    }

    pub fn select_all(&mut self) {
        let ids: Vec<String> = (0..self.shown.len()).filter_map(|i| self.id_at(i as i32)).collect();
        self.select.set(ids);
        self.touch();
    }

    pub fn invert_selection(&mut self) {
        let ids: Vec<String> =
            (0..self.shown.len()).filter_map(|i| self.id_at(i as i32)).filter(|id| !self.select.ids.contains(id)).collect();
        self.select.set(ids);
        self.touch();
    }

    pub fn move_selection(&mut self, by: i64, extend: bool) {
        if self.shown.is_empty() {
            return;
        }
        let last = self.shown.len() as i64 - 1;
        let to = match self.select.current.as_deref().and_then(|c| self.shown_index(c)) {
            // 向下到不了底时停在最后一张
            Some(at) => (at as i64).saturating_add(by).clamp(0, last),
            None => 0,
        };
        if extend {
            self.extend_to(to as usize, false);
        } else {
            self.select.set_single(self.id_at(to as i32));
        }
        self.reveal_card(to as usize);
        self.touch();
    }

    /// 滚动到看得见这张
    pub fn reveal_card(&self, index: usize) {
        let g = &self.grid;
        let y = (index / g.cols.max(1) as usize) as f32 * g.row;
        let ui = self.ui.global::<Grid>();
        if y < g.top {
            ui.set_scroll(y);
        } else if y + g.row + 14.0 > g.top + g.height {
            ui.set_scroll(y + g.row + 14.0 - g.height);
        }
    }

    pub fn reveal_id(&self, id: &str) {
        if let Some(i) = self.shown_index(id) {
            self.reveal_card(i);
        }
    }

    pub fn neighbour_after_removal(&self, ids: &[String]) -> Option<String> {
        let last = self.shown.iter().rposition(|&i| ids.contains(&self.doc.tasks()[i].id))?;
        let kept = |&i: &usize| (!ids.contains(&self.doc.tasks()[i].id)).then(|| self.doc.tasks()[i].id.clone());
        self.shown[last..].iter().find_map(kept).or_else(|| self.shown[..last].iter().rev().find_map(kept))
    }

    // ------------------------------------------------------------ 拖动排序

    pub fn begin_drag(&mut self, index: i32) {
        let Some(id) = self.id_at(index) else { return };
        self.select.collapse = None;
        if !self.select.ids.contains(&id) {
            self.select.set_single(Some(id.clone()));
        }
        let task = self.doc.get(&id).cloned();
        let image = task.and_then(|t| self.thumb_of(&t)).unwrap_or_default();
        let g = self.ui.global::<Grid>();
        g.set_drag_image(image);
        g.set_drag_count(self.select.ids.len() as i32);
        g.set_dragging(true);
        self.touch();
    }

    pub fn drop_at(&mut self, to: i32) {
        if self.doc.move_to(&self.selected_ids(), to.max(0) as usize) {
            self.grid.animate();
            self.changed();
        }
    }

    /// 已就绪贴纸的总体积
    pub fn ready_bytes(&self) -> u64 {
        self.status.iter().map(|s| s.size).sum()
    }
}

pub fn connect(ui: &AppWindow) {
    let g = ui.global::<Grid>();
    g.on_viewport(|top, height, cols, row| with(move |a| a.viewport_changed(top, height, cols, row)));
    g.on_press(|i, ctrl, shift| with(move |a| a.press(i, ctrl, shift)));
    g.on_release(|i| with(move |a| a.release(i)));
    g.on_begin_drag(|i| with(move |a| a.begin_drag(i)));
    g.on_drop(|to| with(move |a| a.drop_at(to)));
    g.on_open(|i| with(move |a| a.edit_at(i)));
    g.on_pick_emoji(|i| {
        with(move |a| {
            // 点了多选里的一张时，给整组选表情
            if a.id_at(i).is_some_and(|id| !a.select.ids.contains(&id)) {
                a.select.set_single(a.id_at(i));
            }
            a.open_emoji();
        })
    });
    g.on_remove(|i| with(move |a| a.remove(&a.id_at(i).into_iter().collect::<Vec<_>>())));
    g.on_context(|_, x, y| with(move |a| a.card_menu(x, y)));
    g.on_clear_selection(|| {
        with(|a| {
            a.focus();
            a.select.clear();
            a.touch();
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_keeps_current_inside() {
        let mut s = Selection::default();
        s.set(["a", "b"].map(String::from));
        assert_eq!(s.current.as_deref(), Some("a"));
        s.set(["b", "c"].map(String::from));
        assert_eq!(s.current.as_deref(), Some("b"));
        s.set_single(None);
        assert!(s.ids.is_empty() && s.current.is_none());
    }
}
