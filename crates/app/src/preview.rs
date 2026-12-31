//! 属性栏：选中贴纸的详情，以及原片 / 成品的循环预览（静音）；两者对比见 `compare`。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use csm_core::ai_emoji;
use csm_core::format::{format_bytes, format_fps};
use csm_core::model::{Rect, Size, StickerTask};
use csm_core::mosaic::{self, Mosaic};
use csm_core::spec::{MAX_KEYWORD_CHARS, MAX_KEYWORDS};
use csm_core::{keywords, tr};
use csm_media::av::Frame;
use csm_media::cancel_flag;
use csm_media::player::{Player, Update};
use csm_media::stills;
use parking_lot::Mutex;
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode};

use crate::app::{App, ask, post, spawn, strings, with};
use crate::compare::Comparing;
use crate::grid::{length_text, to_image};
use crate::*;

/// 预览框的边长（逻辑像素）
const BOX: f32 = 262.0;

/// 关键词输入框里打了一半的内容，和它是给哪些贴纸、在哪一页打的
#[derive(Default)]
pub struct Typing {
    text: String,
    place: (Vec<String>, i32, i32),
}

/// 正在预览的内容；变了才重新打开
#[derive(Clone, PartialEq)]
struct Source {
    id: String,
    path: PathBuf,
    size: Size,
    bounds: Size,
    span: Option<(f64, f64)>,
    /// 是和原片对比着看
    compare: bool,
}

/// 只保留最新一帧，界面来不及画时直接跳过旧的
type Latest = Arc<Mutex<Option<(Frame, u64)>>>;

pub struct Preview {
    player: Option<Player>,
    latest: Latest,
    opened: u64,
    source: Option<Source>,
    timer: Timer,
    pub comparing: Option<Comparing>,
}

impl Preview {
    pub fn new() -> Self {
        Self { player: None, latest: Latest::default(), opened: 0, source: None, timer: Timer::default(), comparing: None }
    }

    pub fn close(&mut self) {
        self.timer.stop();
        self.source = None;
        self.opened = 0;
        self.comparing = None;
        if let Some(p) = &self.player {
            p.close();
        }
    }

    fn player(&mut self) -> &Player {
        let latest = self.latest.clone();
        self.player.get_or_insert_with(|| {
            Player::new(false, move |update| match update {
                Update::Frame(frame, _, opened) => {
                    if latest.lock().replace((frame, opened)).is_none() {
                        post(App::preview_frame);
                    }
                }
                Update::Stopped => {}
                Update::Failed(e) => log::warn!("预览失败: {e}"),
            })
        })
    }
}

pub fn frame_to_image(f: &Frame) -> Image {
    let (w, h) = (f.width() as u32, f.height() as u32);
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
    for (to, from) in buffer.make_mut_bytes().chunks_exact_mut(w as usize * 4).zip(f.rows(4)) {
        to.copy_from_slice(&from[..w as usize * 4]);
    }
    Image::from_rgba8(buffer)
}

/// 裁切框在未镜像原片上的位置
fn source_rect(t: &StickerTask, tiling: Option<Mosaic>) -> Rect {
    let frame = t.info.size();
    let r = tiling.map_or_else(|| mosaic::area_of(t), |m| m.bounds());
    if t.mirror { Rect { x: frame.w - r.x - r.w, ..r } } else { r }
}

impl App {
    fn preview_frame(&mut self) {
        let Some((frame, opened)) = self.preview.latest.lock().take() else { return };
        if opened == self.preview.opened && self.preview.source.is_some() {
            self.show_picture(frame_to_image(&frame), frame.width());
        }
    }

    /// 显示一幅未裁切的画面；`width` 是缩放后的宽度，据此换算裁切框
    fn show_picture(&self, image: Image, width: i32) {
        let ui = self.ui.global::<Inspector>();
        if ui.get_side() == 0
            && let Some(t) = self.current_task()
        {
            let tiling = self.tiling(&t);
            let r = source_rect(&t, tiling);
            let k = f64::from(width) / f64::from(t.info.width.max(1));
            let scaled = |v: i32| (f64::from(v) * k).round() as i32;
            ui.set_clip_x(scaled(r.x));
            ui.set_clip_y(scaled(r.y));
            ui.set_clip_w(scaled(r.w).max(1));
            ui.set_clip_h(scaled(r.h).max(1));
            ui.set_radius(t.crop_radius as f32);
            ui.set_mirror(t.mirror);
        }
        ui.set_preview(image);
        ui.set_has_preview(true);
    }

    pub fn current_task(&self) -> Option<Arc<StickerTask>> {
        self.doc.get(self.select.current.as_ref()?).cloned()
    }

    /// 让预览跟上当前选中的贴纸
    fn sync_preview(&mut self) {
        let ui = self.ui.global::<Inspector>();
        let visible = self.main().get_page() == 0;
        let Some(t) = self.current_task().filter(|_| visible) else {
            self.preview.close();
            ui.set_has_preview(false);
            return;
        };
        let result = self.status_of(&t.id).and_then(|s| self.results.get(&s.key));
        ui.set_is_video(t.info.is_video);
        let side = BOX * self.ui.window().scale_factor();
        let compare = ui.get_side() == 2;
        let (path, size, bounds, span) = if ui.get_side() != 0 {
            let Some(e) = result else {
                self.preview.close();
                self.clear_compare();
                ui.set_has_preview(false);
                return;
            };
            let size = Size::new(e.width, e.height);
            (self.results.file_of(e), size, size, None)
        } else {
            let (frame, r) = (t.info.size(), source_rect(&t, self.tiling(&t)));
            let k = (f64::from(side) / f64::from(r.w.max(r.h).max(1))).min(1.0);
            let bounds = Size::new((f64::from(frame.w) * k).ceil() as i32, (f64::from(frame.h) * k).ceil() as i32);
            let span = t.info.is_video.then(|| (t.start(), t.start() + t.effective_duration()));
            (PathBuf::from(&t.input_path), frame, bounds, span)
        };
        let source = Source { id: t.id.clone(), path, size, bounds, span, compare };
        if self.preview.source.as_ref() == Some(&source) {
            return;
        }
        // 先放缩略图顶着，画面一来就换掉
        let same = self.preview.source.as_ref().is_some_and(|s| s.id == source.id && s.path == source.path && s.compare == compare);
        if !same {
            match self.thumb_of(&t) {
                Some(thumb) if self.ui.global::<Inspector>().get_side() == 0 => self.placeholder(thumb),
                _ => {}
            }
        }
        self.preview.comparing = None;
        self.clear_compare();
        if compare {
            self.ui.global::<Inspector>().set_has_preview(false);
        }
        self.preview.source = Some(source);
        self.preview.opened = 0;
        // 连续按方向键时不必每张都打开
        self.preview.timer.start(TimerMode::SingleShot, Duration::from_millis(if same { 30 } else { 110 }), || with(App::open_preview));
    }

    /// 缩略图已经裁好，按整幅显示
    fn placeholder(&self, thumb: Image) {
        let ui = self.ui.global::<Inspector>();
        let size = thumb.size();
        ui.set_clip_x(0);
        ui.set_clip_y(0);
        ui.set_clip_w(size.width as i32);
        ui.set_clip_h(size.height as i32);
        ui.set_radius(0.0);
        ui.set_mirror(false);
        ui.set_preview(thumb);
        ui.set_has_preview(true);
    }

    fn open_preview(&mut self) {
        let Some(s) = self.preview.source.clone() else { return };
        let Some(t) = self.current_task() else { return };
        if s.compare {
            if let Some(p) = &self.preview.player {
                p.close();
            }
            self.start_compare(&t, s.path, s.size);
            return;
        }
        if t.info.is_video {
            let player = self.preview.player();
            player.set_bounds(s.bounds);
            // 成品没有区间：给一个覆盖全长的，好让它循环
            let span = s.span.or(Some((0.0, t.effective_duration().max(0.05))));
            let opened = player.open(&s.path, s.size, span.map_or(0.0, |r| r.0), span);
            player.set_playing(true);
            self.preview.opened = opened;
            self.ui.global::<Inspector>().set_playing(true);
            return;
        }
        if let Some(p) = &self.preview.player {
            p.close();
        }
        self.preview.opened = 0;
        // 静态图：借缩略图的流程取整幅画面
        let whole = StickerTask {
            input_path: s.path.to_string_lossy().into_owned(),
            info: csm_core::model::MediaInfo { width: s.size.w, height: s.size.h, has_alpha: true, ..t.info.clone() },
            ..Default::default()
        };
        let side = s.bounds.w.max(s.bounds.h);
        spawn("静态预览", move || {
            let picture = stills::thumbnail(&whole, side, &cancel_flag());
            post(move |a| {
                if a.preview.source.as_ref() == Some(&s)
                    && let Ok(p) = picture
                {
                    a.show_picture(to_image(&p), p.width as i32);
                }
            });
        });
    }

    pub fn toggle_preview(&mut self) {
        let ui = self.ui.global::<Inspector>();
        if self.preview.comparing.is_some() {
            ui.set_playing(!ui.get_playing());
            self.play_compare(ui.get_playing());
        } else if let Some(p) = &self.preview.player {
            p.set_playing(!p.is_playing());
            ui.set_playing(p.is_playing());
        }
    }

    pub fn pause_preview(&mut self, paused: bool) {
        self.play_compare(!paused && self.ui.global::<Inspector>().get_playing());
        if let Some(p) = &self.preview.player
            && self.preview.opened != 0
        {
            p.set_playing(!paused && self.ui.global::<Inspector>().get_playing());
        }
    }

    // ------------------------------------------------------------ 详情

    pub fn selected_tasks(&self) -> Vec<Arc<StickerTask>> {
        self.doc.tasks().iter().filter(|t| self.select.ids.contains(&t.id)).cloned().collect()
    }

    /// 原文件被移走或删掉了
    pub fn is_missing(&self, task: &StickerTask) -> bool {
        matches!(self.stamps.get(&task.input_path), Some(None))
    }

    pub fn sync_inspector(&mut self) {
        if !self.typing.text.is_empty() && self.typing.place != self.typing_place() {
            self.flush_words();
        }
        let tasks = self.selected_tasks();
        let ui = self.ui.global::<Inspector>();
        ui.set_count(tasks.len() as i32);
        if tasks.len() != 1 && ui.get_side() != 0 {
            ui.set_side(0);
        }
        let Some(t) = self.current_task() else {
            ui.set_summary(tr!("共 {n} 张贴纸", n = self.doc.tasks().len()).into());
            ui.set_page(0);
            self.sync_preview();
            return;
        };
        let many = tasks.len() > 1;
        // 拼图的成品是一堆小块，只看拼好的样子
        let tiling = self.tiling(&t);
        if tiling.is_some() && ui.get_side() != 0 {
            ui.set_side(0);
        }
        ui.set_tile_cols(tiling.map_or(0, |m| m.cols));
        ui.set_tile_rows(tiling.map_or(0, |m| m.rows));

        let title = if many { tr!("已选中 {n} 张", n = tasks.len()) } else { t.info.file_name.clone() };
        ui.set_title(title.into());
        ui.set_spec(if many { tr!("更改将应用于全部选中项") } else { spec_text(&t) }.into());

        let emoji = if tasks.iter().all(|x| x.emoji == t.emoji) { t.emoji.clone() } else { String::new() };
        let mixed = emoji.is_empty() && !t.emoji.is_empty() || tasks.iter().any(|x| x.emoji != t.emoji);
        ui.set_emoji_hint(if mixed { tr!("各不相同") } else { tr!("选择表情") }.into());
        ui.set_emoji(emoji.as_str().into());
        self.sync_picked(&emoji);

        self.sync_words();
        let common = common_keywords(&tasks);
        let ui = self.ui.global::<Inspector>();
        let chars = keywords::total_chars(&common);
        ui.set_keywords_full(!many && keywords::is_full(&common));
        ui.set_keyword_count(
            if common.is_empty() { String::new() } else { format!("{}/{MAX_KEYWORDS} · {chars}/{MAX_KEYWORD_CHARS}", common.len()) }.into(),
        );
        if let Some(model) = strings(ui.get_keywords(), common) {
            ui.set_keywords(model);
        }

        if let Some(s) = self.status_of(&t.id).cloned() {
            let result = self.results.get(&s.parts[0]).filter(|_| s.state == CardState::Done);
            ui.set_has_result(result.is_some());
            ui.set_making(s.state == CardState::Running || (s.is_todo() && ui.get_side() != 0));
            ui.set_making_progress(s.progress);
            ui.set_problem(s.note.as_str().into());
            ui.set_missing(self.is_missing(&t));
            if let Some(e) = result {
                let limit = self.settings.output_mode.size_limit(t.info.is_video);
                let mut spec = format!("{}×{}", e.width, e.height);
                if t.info.is_video && e.fps > 0.0 {
                    spec.push_str(&format!(" · {} fps", format_fps(e.fps)));
                }
                if tiling.is_some() {
                    spec = tr!("{n} 个 {spec}", n = s.parts.len(), spec = spec);
                }
                ui.set_result_spec(spec.into());
                let size = format!("{} / {}", format_bytes(s.largest), format_bytes(limit));
                ui.set_size_text(if tiling.is_some() { tr!("最大 {size}", size = size) } else { size }.into());
                ui.set_fill(s.largest as f32 / limit as f32);
            }
            if ui.get_side() != 0 && !many {
                self.want_result(&t.id);
            }
        }
        self.sync_shape_page();
        self.sync_preview();
    }

    pub fn set_side(&mut self, side: i32) {
        self.ui.global::<Inspector>().set_side(side);
        self.focus();
        self.touch();
    }

    fn add_keywords(&mut self, text: &str) -> bool {
        let ui = self.ui.global::<Inspector>();
        let ids = self.selected_ids();
        let mut problem = String::new();
        for t in self.selected_tasks() {
            let result = keywords::add(&mut t.keywords.clone(), text);
            if !result.error.is_empty() {
                problem = result.error;
            }
        }
        let changed = self.doc.update(tr!("添加关键词"), None, &ids, |t| {
            keywords::add(&mut t.keywords, text);
        });
        ui.set_keyword_note(problem.as_str().into());
        if changed {
            self.changed();
        }
        changed || problem.is_empty()
    }

    fn typing_place(&self) -> (Vec<String>, i32, i32) {
        (self.selected_ids(), self.main().get_page(), self.ui.global::<Inspector>().get_page())
    }

    /// 换了贴纸或换了页，打了一半的词仍加给原来那几张
    fn flush_words(&mut self) {
        let Typing { text, place: (ids, ..) } = std::mem::take(&mut self.typing);
        let w = self.ui.global::<Words>();
        w.set_flushes(w.get_flushes() + 1);
        self.ui.global::<Inspector>().set_keyword_note("".into());
        let added = self.doc.update(tr!("添加关键词"), None, &ids, |t| {
            keywords::add(&mut t.keywords, &text);
        });
        if added {
            self.changed();
        }
    }

    fn leave_words(&mut self) -> bool {
        if self.typing.text.is_empty() {
            return true;
        }
        if self.typing.place != self.typing_place() {
            self.flush_words();
            return true;
        }
        let text = self.typing.text.clone();
        let done = self.add_keywords(&text);
        if done {
            self.typing = Typing::default();
        }
        done
    }

    /// 关键词候选：列表里用过、选中的贴纸还没有的词
    fn sync_words(&mut self) {
        let taken = common_keywords(&self.selected_tasks());
        let find = |text: &str| keywords::suggest(self.doc.tasks().iter().map(|t| t.keywords.as_slice()), &taken, text);
        let w = self.ui.global::<Words>();
        w.set_any(!find("").is_empty());
        if let Some(model) = strings(w.get_options(), find(&self.typing.text)) {
            w.set_options(model);
        }
    }

    fn remove_keyword(&mut self, index: i32) {
        use slint::Model;
        let Some(word) = self.ui.global::<Inspector>().get_keywords().row_data(index as usize) else { return };
        let ids = self.selected_ids();
        self.ui.global::<Inspector>().set_keyword_note("".into());
        if self.doc.update(tr!("删除关键词"), None, &ids, |t| t.keywords.retain(|k| *k != word.as_str())) {
            self.changed();
        }
    }

    pub fn set_emoji(&mut self, ids: &[String], emoji: &str) {
        let emoji = ai_emoji::extract_emoji(emoji, false);
        if self.doc.update(tr!("设置表情"), None, ids, |t| t.emoji = emoji.clone()) {
            self.changed();
        }
    }
}

/// 选中的贴纸共有的关键词
fn common_keywords(tasks: &[Arc<StickerTask>]) -> Vec<String> {
    let Some((first, rest)) = tasks.split_first() else { return Vec::new() };
    first.keywords.iter().filter(|k| rest.iter().all(|t| t.keywords.contains(k))).cloned().collect()
}

fn spec_text(t: &StickerTask) -> String {
    let i = &t.info;
    let mut parts = vec![format!("{}×{}", i.width, i.height)];
    if i.is_video {
        parts.push(if t.is_trimmed() {
            tr!("截取 {length}", length = length_text(t.effective_duration()))
        } else {
            length_text(i.duration)
        });
        if i.fps > 0.0 {
            parts.push(format!("{} fps", format_fps(i.fps)));
        }
    }
    if let Some(c) = t.crop {
        parts.push(tr!("裁切 {size}", size = format!("{}×{}", c.w, c.h)));
    }
    if t.crop_radius > 0.0 {
        parts.push(csm_core::model::shape_label(t.crop_radius));
    }
    if t.mirror {
        parts.push(tr!("镜像"));
    }
    if t.upscale {
        parts.push(tr!("AI 超分"));
    }
    parts.join(" · ")
}

pub fn connect(ui: &AppWindow) {
    let i = ui.global::<Inspector>();
    i.on_set_side(|side| with(move |a| a.set_side(side)));
    i.on_toggle_play(|| with(App::toggle_preview));
    i.on_edit(|| with(App::edit_current));
    i.on_open_emoji(|| with(App::open_emoji));
    i.on_add_keywords(|text| ask(|a| a.add_keywords(&text)));
    i.on_remove_keyword(|n| with(move |a| a.remove_keyword(n)));
    let w = ui.global::<Words>();
    w.on_filter(|text| {
        with(move |a| {
            a.typing = Typing { text: text.into(), place: a.typing_place() };
            a.sync_words();
        })
    });
    w.on_leave(|| ask(App::leave_words));
    w.on_complete(|text, word| keywords::complete(&text, &word).into());
    i.on_retry(|| {
        with(|a| {
            if let Some(id) = a.select.current.clone() {
                a.retry(&id);
            }
        })
    });
    i.on_locate(|| {
        with(|a| {
            if let Some(id) = a.select.current.clone() {
                a.relink(&id);
            }
        })
    });
    i.on_reveal(|| {
        with(|a| {
            let key = a.select.current.as_deref().and_then(|id| a.status_of(id)).map(|s| s.parts[0].clone());
            if let Some((file, _)) = key.and_then(|k| a.results.verify(&k)) {
                platform::reveal(&file);
            }
        })
    });
    i.on_remove(|| with(|a| a.remove(&a.selected_ids())));
    i.on_ai(|| with(|a| a.start_ai(a.selected_ids())));
}
