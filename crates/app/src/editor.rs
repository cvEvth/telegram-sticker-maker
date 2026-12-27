//! 剪辑页：截取片段、裁切、圆角、镜像。
//!
//! 没有“确定 / 取消”：每一步都直接改在列表里，跟主界面共用一套撤销。
//! 同一个视频截出的几段共享 `clip_group_id`，在这里一起显示。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use parking_lot::Mutex;
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use tsm_core::crop_math::{self, Handle};
use tsm_core::format::{format_bytes, format_fps, format_seconds_short, format_timecode, parse_timecode};
use tsm_core::look::Caption;
use tsm_core::model::{Rect, RectF, Size, StickerTask, shape_label};
use tsm_core::mosaic::Mosaic;
use tsm_core::spec::CropAspect;
use tsm_core::timeline::{TimelineState, tick_step};
use tsm_core::tr;
use tsm_media::av::Frame;
use tsm_media::player::{Player, Update};
use tsm_media::{Cancel, cancel_flag, stills};

use crate::app::{App, post, spawn, with};
use crate::grid::{length_text, to_image};
use crate::preview::frame_to_image;
use crate::*;

const SPEEDS: [f64; 9] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0];
/// 新片段的默认长度，也是 Telegram 的时长上限
const CLIP_LENGTH: f64 = 3.0;
/// 片段最短长度
const MIN_CLIP: f64 = 0.1;
/// 比这长的片段打开时不自动播放
const AUTOPLAY_LIMIT: f64 = 12.0;
/// 拖动时吸附的距离（逻辑像素）
const SNAP: f64 = 6.0;
const MAX_TILES: usize = 900;

const ASPECTS: [CropAspect; 6] = [
    CropAspect::Square,
    CropAspect::Free,
    CropAspect::Original,
    CropAspect::Landscape16x9,
    CropAspect::Classic4x3,
    CropAspect::Portrait9x16,
];

/// 只保留最新一帧
type Latest = Arc<Mutex<Option<(Frame, u64)>>>;
/// 缩略图条上的一格：整段视频分成 2^level 份中的第几份
type TileKey = (u32, i64);

struct CropDrag {
    handle: Handle,
    start: RectF,
    aspect: Option<f64>,
    moved: bool,
}

enum StripDrag {
    Scrub,
    Start,
    End,
    /// 整段移动：按下处离起点多远
    Move(f64),
}

#[derive(Default)]
pub struct Editor {
    /// 正在编辑的贴纸；None 表示没有打开
    current: Option<String>,
    /// 同一视频的全部片段，按列表里的顺序
    ids: Vec<String>,
    path: PathBuf,
    size: Size,
    fps: f64,

    player: Option<Player>,
    latest: Latest,
    opened: u64,
    ticker: Timer,
    canvas: Size,
    /// 静态图已经载入的边长
    still_side: i32,
    /// 用户想循环播放片段；播放头在片段外面时 `looping` 暂时关着
    want_loop: bool,
    looping: bool,
    speed: usize,

    aspect: CropAspect,
    crop_drag: Option<CropDrag>,
    /// 裁切框锁定成拼图的“列:行”，拖动时正好容下整数块
    tile_lock: bool,
    pub overlay: crate::look::Overlay,

    line: TimelineState,
    strip: (f64, f64),
    strip_drag: Option<StripDrag>,
    resume: bool,
    tiles: HashMap<TileKey, Image>,
    tile_timer: Timer,
    tile_cancel: Option<Cancel>,
}

impl Editor {
    pub fn is_open(&self) -> bool {
        self.current.is_some()
    }

    /// 画面区域有多大，屏幕像素
    pub fn canvas_size(&self) -> Size {
        self.canvas
    }

    fn player(&mut self) -> &Player {
        let latest = self.latest.clone();
        self.player.get_or_insert_with(|| {
            Player::new(true, move |update| match update {
                Update::Frame(frame, _, opened) => {
                    if latest.lock().replace((frame, opened)).is_none() {
                        post(App::editor_frame);
                    }
                }
                Update::Stopped => post(App::editor_tick),
                Update::Failed(e) => post(move |a| a.editor_failed(e)),
            })
        })
    }

    fn tile_level(&self) -> u32 {
        let whole = self.strip.0 * self.line.duration() / self.line.view_span().max(1e-6);
        (whole / self.min_tile()).log2().floor().clamp(0.0, 30.0) as u32
    }

    fn min_tile(&self) -> f64 {
        let ratio = f64::from(self.size.w.max(1)) / f64::from(self.size.h.max(1));
        (self.strip.1 * ratio * 0.62).clamp(24.0, 90.0)
    }

    fn visible_tiles(&self) -> Vec<TileKey> {
        let level = self.tile_level();
        let step = self.line.duration() / f64::from(level).exp2();
        let last = (1_i64 << level) - 1;
        let from = (self.line.view_start() / step).floor() as i64;
        let to = (self.line.view_end() / step).floor() as i64;
        (from.max(0)..=to.min(last)).map(|i| (level, i)).collect()
    }

    /// 没载入时先用更粗一级的画面顶着
    fn tile_picture(&self, (level, index): TileKey) -> Option<Image> {
        (0..=level).find_map(|up| self.tiles.get(&(level - up, index >> up))).cloned()
    }
}

/// 片段的起止时间；旧列表里可能没有终点
fn span_of(t: &StickerTask) -> (f64, f64) {
    let start = t.start();
    (start, t.end_time.unwrap_or(t.info.duration).max(start))
}

fn ms(seconds: f64) -> f64 {
    (seconds * 1000.0).round() / 1000.0
}

/// 起点取整到毫秒后仍落在画面内
fn fitted(start: f64, length: f64, duration: f64) -> (f64, f64) {
    let length = length.clamp(MIN_CLIP.min(duration), duration);
    let start = ms(start.clamp(0.0, duration - length));
    (start, ms(start + length).min(duration))
}

fn crop_of(t: &StickerTask) -> Rect {
    let frame = t.info.size();
    t.crop.unwrap_or(Rect::new(0, 0, frame.w, frame.h))
}

/// 裁切框是不是这个比例。取偶数会差一点点
pub fn is_aspect(crop: Rect, aspect: CropAspect, frame: Size) -> bool {
    let ratio = f64::from(crop.w) / f64::from(crop.h.max(1));
    crop_math::aspect_ratio(aspect, frame).is_some_and(|r| (ratio - r).abs() / r < 0.02)
}

/// 由裁切框反推是哪种比例
fn infer_aspect(crop: Rect, frame: Size) -> CropAspect {
    ASPECTS.into_iter().find(|a| is_aspect(crop, *a, frame)).unwrap_or(CropAspect::Free)
}

fn handle_of(index: i32) -> Handle {
    match index {
        0 => Handle::Move,
        1 => Handle::TopLeft,
        2 => Handle::Top,
        3 => Handle::TopRight,
        4 => Handle::Right,
        5 => Handle::BottomRight,
        6 => Handle::Bottom,
        7 => Handle::BottomLeft,
        8 => Handle::Left,
        _ => Handle::None,
    }
}

/// 刻度文字，精度跟着刻度间隔走
fn tick_text(t: f64, step: f64) -> String {
    let digits = if step < 0.1 { 2 } else { usize::from(step < 1.0) };
    if t < 60.0 {
        return format!("{t:.digits$}");
    }
    let minutes = (t / 60.0).floor();
    let width = if digits > 0 { digits + 3 } else { 2 };
    format!("{minutes}:{:0width$.digits$}", t - minutes * 60.0)
}

impl App {
    pub fn translate_editor(&self) {
        let names = ["1:1".to_owned(), tr!("自由"), tr!("原比例"), "16:9".to_owned(), "4:3".to_owned(), "9:16".to_owned()];
        self.ed().set_aspects(ModelRc::new(VecModel::from(names.map(SharedString::from).to_vec())));
    }

    fn ed(&self) -> crate::Editor<'_> {
        self.ui.global::<crate::Editor>()
    }

    /// 正在剪辑的那一张
    pub fn editing(&self) -> Option<Arc<StickerTask>> {
        self.clip()
    }

    fn clip(&self) -> Option<Arc<StickerTask>> {
        self.doc.get(self.editor.current.as_ref()?).cloned()
    }

    pub fn edit_at(&mut self, index: i32) {
        if let Some(id) = self.id_at(index) {
            self.select.set_single(Some(id));
            self.edit_current();
        }
    }

    /// 打开选中的贴纸
    pub fn edit_current(&mut self) {
        let Some(t) = self.current_task() else { return };
        if !PathBuf::from(&t.input_path).exists() {
            self.warn(tr!("找不到原文件：{path}", path = t.input_path));
            return;
        }
        let ed = &mut self.editor;
        ed.current = Some(t.id.clone());
        ed.path = PathBuf::from(&t.input_path);
        ed.size = t.info.size();
        ed.fps = t.info.fps;
        (ed.want_loop, ed.looping) = (true, true);
        ed.speed = SPEEDS.iter().position(|s| (s - self.settings.playback_rate).abs() < 1e-6).unwrap_or(3);
        ed.still_side = 0;
        ed.tiles.clear();
        ed.crop_drag = None;
        ed.tile_lock = true;
        ed.strip_drag = None;
        ed.line = TimelineState::new();
        ed.line.set_duration(if t.info.is_video { t.info.duration } else { 0.0 });
        self.preview.close();

        let ui = self.ed();
        ui.set_title(t.info.file_name.as_str().into());
        let mut info = vec![format!("{}×{}", t.info.width, t.info.height)];
        if t.info.is_video {
            info.push(format_timecode(t.info.duration));
            if t.info.fps > 0.0 {
                info.push(format!("{} fps", format_fps(t.info.fps)));
            }
        }
        info.push(format_bytes(t.info.file_size));
        ui.set_info(info.join(" · ").into());
        ui.set_is_video(t.info.is_video);
        ui.set_frame_w(t.info.width as f32);
        ui.set_frame_h(t.info.height as f32);
        ui.set_has_picture(false);
        ui.set_problem("".into());
        ui.set_total_text(tick_text(t.info.duration, 0.1).into());
        ui.set_hover_text("".into());
        self.ui.global::<Inspector>().set_page(0);
        self.main().set_page(1);
        self.focus();

        if t.info.is_video {
            let (start, end) = span_of(&t);
            // 从长视频里截出来的短片段：时间轴直接放大到它附近
            if t.is_trimmed() && end - start < t.info.duration * 0.25 {
                let pad = (end - start) * 1.2;
                self.editor.line.set_view(start - pad, end + pad);
            }
            let auto = end - start <= AUTOPLAY_LIMIT;
            let sound = self.settings.editor_sound;
            let ed = &mut self.editor;
            let (path, size, speed) = (ed.path.clone(), ed.size, SPEEDS[ed.speed]);
            let bounds = ed.canvas;
            let player = ed.player();
            if bounds.is_valid() {
                player.set_bounds(bounds);
            }
            player.set_speed(speed);
            player.set_volume(if sound { 1.0 } else { 0.0 });
            let opened = player.open(&path, size, start, Some((start, end)));
            player.set_playing(auto);
            ed.opened = opened;
            ed.line.set_playhead(start);
        } else {
            self.load_still();
        }
        self.touch();
        self.sync_editor();
    }

    pub fn close_editor(&mut self) {
        if !self.editor.is_open() {
            return;
        }
        let ed = &mut self.editor;
        ed.ticker.stop();
        ed.tile_timer.stop();
        if let Some(c) = ed.tile_cancel.take() {
            c.store(true, Relaxed);
        }
        if let Some(p) = &ed.player {
            p.close();
        }
        ed.latest.lock().take();
        ed.opened = 0;
        ed.tiles.clear();
        let id = ed.current.take();
        self.doc.end_group();
        let ui = self.ed();
        ui.set_picture(Image::default());
        ui.set_tiles(ModelRc::default());
        self.ui.global::<Inspector>().set_page(0);
        self.main().set_page(0);
        self.focus();
        self.touch();
        if let Some(id) = id {
            Timer::single_shot(Duration::from_millis(30), move || with(move |a| a.reveal_id(&id)));
        }
    }

    // ------------------------------------------------------------ 画面

    fn editor_frame(&mut self) {
        let Some((frame, opened)) = self.editor.latest.lock().take() else { return };
        if opened == self.editor.opened && self.editor.is_open() {
            let ui = self.ed();
            ui.set_picture(frame_to_image(&frame));
            ui.set_has_picture(true);
            ui.set_problem("".into());
        }
    }

    fn editor_failed(&mut self, error: String) {
        if self.editor.is_open() {
            self.ed().set_problem(tr!("放不出画面：{error}", error = error).into());
        }
    }

    fn set_canvas(&mut self, w: f32, h: f32) {
        let scale = self.ui.window().scale_factor();
        let size = Size::new((w * scale).max(2.0) as i32, (h * scale).max(2.0) as i32);
        self.editor.canvas = size;
        if !self.editor.is_open() {
            return;
        }
        if let Some(t) = self.clip() {
            self.sync_caption(&t);
        }
        if self.ed().get_is_video() {
            self.editor.player().set_bounds(size);
        } else {
            self.load_still();
        }
    }

    fn load_still(&mut self) {
        let canvas = self.editor.canvas;
        let Some(t) = self.clip() else { return };
        let side = if canvas.is_valid() { canvas.w.max(canvas.h) } else { 900 }.min(t.info.width.max(t.info.height));
        // 稍微变大一点不值得重新载入
        if side <= self.editor.still_side + self.editor.still_side / 8 {
            return;
        }
        self.editor.still_side = side;
        let whole = StickerTask { input_path: t.input_path.clone(), info: t.info.clone(), ..Default::default() };
        let id = t.id.clone();
        spawn("静态画面", move || {
            let picture = stills::thumbnail(&whole, side, &cancel_flag());
            post(move |a| {
                if a.editor.current.as_deref() != Some(&id) {
                    return;
                }
                match picture {
                    Ok(p) => {
                        a.ed().set_picture(to_image(&p));
                        a.ed().set_has_picture(true);
                    }
                    Err(e) => a.editor_failed(e.to_string()),
                }
            });
        });
    }

    // ------------------------------------------------------------ 同步界面

    /// 贴纸列表变了之后刷新剪辑页。撤销可能让片段出现或消失
    pub fn sync_editor(&mut self) {
        let Some(id) = self.editor.current.clone() else { return };
        let base = self.doc.get(&id).or_else(|| self.editor.ids.iter().find_map(|i| self.doc.get(i))).cloned();
        let Some(base) = base else {
            self.close_editor();
            return;
        };
        let clips: Vec<Arc<StickerTask>> = if base.clip_group_id.is_empty() {
            vec![base.clone()]
        } else {
            self.doc.tasks().iter().filter(|t| t.clip_group_id == base.clip_group_id && t.input_path == base.input_path).cloned().collect()
        };
        self.editor.ids = clips.iter().map(|t| t.id.clone()).collect();
        let switched = base.id != id;
        if switched || self.select.current.as_ref() != Some(&base.id) || self.select.ids.len() != 1 {
            self.editor.current = Some(base.id.clone());
            self.select.set_single(Some(base.id.clone()));
            self.touch();
        }
        if self.editor.crop_drag.is_none() {
            let frame = base.info.size();
            let kept = self.editor.aspect;
            // 框恰好符合另一种比例时，保留用户选的“自由”
            self.editor.aspect = match base.crop {
                Some(c) if kept != CropAspect::Free || switched => infer_aspect(c, frame),
                _ => kept,
            };
        }
        // 框和拼图对不上（撤销、改了切法）就不算锁着；换到另一段时重新认一次
        let tiling = self.tiling(&base);
        if self.editor.crop_drag.is_none() {
            let exact = tiling.is_some_and(|m| base.crop == Some(m.bounds()));
            self.editor.tile_lock = exact && (self.editor.tile_lock || switched);
        }

        self.sync_result(&base);
        self.sync_look();
        self.sync_caption(&base);
        let ui = self.ed();
        let r = crop_of(&base);
        ui.set_crop_x(r.x as f32);
        ui.set_crop_y(r.y as f32);
        ui.set_crop_w(r.w as f32);
        ui.set_crop_h(r.h as f32);
        ui.set_cropped(base.crop.is_some());
        ui.set_radius(base.crop_radius as f32);
        ui.set_mirror(base.mirror);
        let shown = tiling.map_or(r, |m| m.bounds());
        ui.set_shown_x(shown.x as f32);
        ui.set_shown_y(shown.y as f32);
        ui.set_shown_w(shown.w as f32);
        ui.set_shown_h(shown.h as f32);
        ui.set_tile_cols(tiling.map_or(0, |m| m.cols));
        ui.set_tile_rows(tiling.map_or(0, |m| m.rows));
        ui.set_tile_text(
            tiling.map_or_else(String::new, |m| tr!("{cols}×{rows}，{n} 个表情", cols = m.cols, rows = m.rows, n = m.count())).into(),
        );
        ui.set_tile_locked(self.editor.tile_lock);
        ui.set_aspect(if base.crop.is_some() && !self.editor.tile_lock {
            ASPECTS.iter().position(|a| *a == self.editor.aspect).unwrap() as i32
        } else {
            -1
        });
        ui.set_crop_text(if base.crop.is_some() { format!("{} × {}", r.w, r.h) } else { tr!("整幅画面") }.into());
        ui.set_radius_text(shape_label(base.crop_radius).into());
        ui.set_clip_count(clips.len() as i32);
        if !base.info.is_video {
            return;
        }

        let (start, end) = span_of(&base);
        ui.set_start_text(format_timecode(start).into());
        ui.set_end_text(format_timecode(end).into());
        let length = end - start;
        ui.set_too_long(length > CLIP_LENGTH + 1e-3);
        ui.set_length_hint(
            if length > CLIP_LENGTH + 1e-3 {
                tr!("这一段 {length}，超过 3 秒也能用，但越长画质越低", length = length_text(length))
            } else {
                tr!("这一段 {length}", length = length_text(length))
            }
            .into(),
        );
        if self.editor.looping
            && let Some(p) = &self.editor.player
        {
            p.set_range(Some((start, end)));
        }
        self.sync_clips(&clips);
        self.sync_line();
    }

    /// 旁边那张小图：成品的样子
    fn sync_result(&mut self, t: &Arc<StickerTask>) {
        let picture = self.thumb_of(t);
        let ui = self.ed();
        ui.set_has_result(picture.is_some());
        ui.set_result(picture.unwrap_or_default());
    }

    /// 缩略图出来了
    pub fn editor_thumb_ready(&mut self) {
        if let Some(t) = self.clip() {
            self.sync_result(&t);
            let clips: Vec<_> = self.editor.ids.iter().filter_map(|id| self.doc.get(id)).cloned().collect();
            self.sync_clips(&clips);
        }
    }

    fn sync_clips(&mut self, clips: &[Arc<StickerTask>]) {
        let current = self.editor.current.clone();
        let next: Vec<Clip> = clips
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let (start, end) = span_of(t);
                let thumb = self.thumb_of(t);
                Clip {
                    label: (i + 1).to_string().into(),
                    length: length_text(end - start).into(),
                    emoji: t.emoji.as_str().into(),
                    has_thumb: thumb.is_some(),
                    thumb: thumb.unwrap_or_default(),
                    selected: current.as_ref() == Some(&t.id),
                    from: self.view_at(start),
                    to: self.view_at(end),
                    long: end - start > CLIP_LENGTH + 1e-3,
                }
            })
            .collect();
        let model = self.ed().get_clips();
        // 数量不变时逐个更新，正在拖动的抓手才不会被重建
        if model.row_count() == next.len() {
            for (i, clip) in next.into_iter().enumerate() {
                if model.row_data(i).as_ref() != Some(&clip) {
                    model.set_row_data(i, clip);
                }
            }
        } else {
            self.ed().set_clips(ModelRc::new(VecModel::from(next)));
        }
    }

    /// 时间 → 时间轴视图里的位置
    fn view_at(&self, t: f64) -> f32 {
        let l = &self.editor.line;
        ((t - l.view_start()) / l.view_span().max(1e-6)) as f32
    }

    fn time_at(&self, at: f32) -> f64 {
        let l = &self.editor.line;
        (l.view_start() + f64::from(at) * l.view_span()).clamp(0.0, l.duration())
    }

    /// 视图范围变了：刻度、缩略图、总览条
    fn sync_line(&mut self) {
        let l = &self.editor.line;
        if l.duration() <= 0.0 || self.editor.strip.0 <= 0.0 {
            return;
        }
        let ui = self.ed();
        let step = tick_step(l.view_span());
        let first = (l.view_start() / step).ceil() as i64;
        let ticks: Vec<Tick> = (first..)
            .map(|i| i as f64 * step)
            .take_while(|t| *t <= l.view_end() + 1e-9)
            .map(|t| Tick { at: self.view_at(t), text: tick_text(t, step).into() })
            .collect();
        ui.set_ticks(ModelRc::new(VecModel::from(ticks)));
        ui.set_zoomed(l.is_zoomed());
        ui.set_overview(self.settings.show_timeline_overview);
        ui.set_view_from((l.view_start() / l.duration()) as f32);
        ui.set_view_to((l.view_end() / l.duration()) as f32);
        self.sync_tiles();
        self.sync_playhead();
        // 稍等一下再取画面，连续缩放时不会白忙
        if self.editor.visible_tiles().iter().any(|k| !self.editor.tiles.contains_key(k)) {
            self.editor.tile_timer.start(TimerMode::SingleShot, Duration::from_millis(70), || with(App::load_tiles));
        }
    }

    fn sync_tiles(&mut self) {
        let ed = &self.editor;
        let keys = ed.visible_tiles();
        let step = ed.line.duration() / f64::from(ed.tile_level()).exp2();
        let tiles: Vec<Tile> = keys
            .into_iter()
            .map(|k| {
                let picture = ed.tile_picture(k);
                Tile { at: self.view_at(k.1 as f64 * step), ready: picture.is_some(), picture: picture.unwrap_or_default() }
            })
            .collect();
        let ui = self.ed();
        ui.set_tile_width((step / ed.line.view_span().max(1e-6)) as f32);
        ui.set_tiles(ModelRc::new(VecModel::from(tiles)));
    }

    fn load_tiles(&mut self) {
        let ed = &mut self.editor;
        if !ed.is_open() {
            return;
        }
        if let Some(c) = ed.tile_cancel.take() {
            c.store(true, Relaxed);
        }
        if ed.tiles.len() > MAX_TILES {
            let level = ed.tile_level();
            ed.tiles.retain(|k, _| k.0 == level || k.0 <= 4);
        }
        let wanted: Vec<TileKey> = ed.visible_tiles().into_iter().filter(|k| !ed.tiles.contains_key(k)).collect();
        if wanted.is_empty() {
            return;
        }
        let step = ed.line.duration() / f64::from(ed.tile_level()).exp2();
        let times: Vec<f64> = wanted.iter().map(|k| (k.1 as f64 + 0.5) * step).collect();
        let cancel = cancel_flag();
        ed.tile_cancel = Some(cancel.clone());
        let (path, size) = (ed.path.clone(), ed.size);
        let scale = f64::from(self.ui.window().scale_factor());
        let ed = &self.editor;
        let height = ed.strip.1 * scale * 1.2;
        let max = Size::new((height * f64::from(size.w) / f64::from(size.h.max(1))).ceil() as i32, height as i32);
        spawn("时间轴画面", move || {
            let result = stills::filmstrip(&path, &times, max, size, &cancel, |i, picture| {
                let (key, stop) = (wanted[i], cancel.clone());
                post(move |a| {
                    if !stop.load(Relaxed) && a.editor.is_open() {
                        a.editor.tiles.insert(key, to_image(&picture));
                        a.sync_tiles();
                    }
                });
                !cancel.load(Relaxed)
            });
            if let Err(e) = result
                && !cancel.load(Relaxed)
            {
                log::warn!("时间轴画面: {e}");
            }
        });
    }

    fn sync_playhead(&mut self) {
        let at = self.editor.line.playhead();
        let playing = self.editor.player.as_ref().is_some_and(Player::is_playing);
        let ui = self.ed();
        ui.set_playhead(self.view_at(at));
        ui.set_whole_playhead((at / self.editor.line.duration().max(1e-6)) as f32);
        ui.set_time_text(format_timecode(at).into());
        ui.set_playing(playing);
        ui.set_looping(self.editor.looping);
        ui.set_muted(!self.settings.editor_sound);
        ui.set_speed_text(format!("{}×", format_seconds_short(SPEEDS[self.editor.speed])).into());
        if playing && !self.editor.ticker.running() {
            self.editor.ticker.start(TimerMode::Repeated, Duration::from_millis(16), || with(App::editor_tick));
        }
    }

    /// 播放时每一屏刷新一次播放头
    fn editor_tick(&mut self) {
        if !self.editor.is_open() {
            self.editor.ticker.stop();
            return;
        }
        let Some((playing, at)) = self.editor.player.as_ref().map(|p| (p.is_playing(), p.position())) else { return };
        if !playing {
            self.editor.ticker.stop();
        }
        // 拖动时播放头由鼠标决定
        if self.editor.strip_drag.is_none() {
            self.editor.line.set_playhead(at);
            if playing && self.editor.line.follow_playhead() {
                self.view_changed();
                return;
            }
        }
        self.sync_playhead();
    }

    /// 只有视图范围变了，不必走整套刷新
    fn view_changed(&mut self) {
        let clips: Vec<_> = self.editor.ids.iter().filter_map(|id| self.doc.get(id)).cloned().collect();
        self.sync_clips(&clips);
        self.sync_line();
    }

    // ------------------------------------------------------------ 裁切

    /// 修改当前贴纸；连续拖动合并成一步撤销
    fn alter(&mut self, label: String, group: Option<&str>, change: impl Fn(&mut StickerTask)) -> bool {
        let Some(id) = self.editor.current.clone() else { return false };
        let done = self.doc.update(label, group, &[id], change);
        if done {
            self.changed();
        }
        done
    }

    /// 锁定成拼图比例时的列数和行数
    fn locked_tiles(&self) -> Option<(i32, i32)> {
        let t = self.clip().filter(|_| self.editor.tile_lock)?;
        self.tiling(&t).map(|m| (m.cols, m.rows))
    }

    /// 裁切框要保持的宽高比
    fn crop_ratio(&self, t: &StickerTask) -> Option<f64> {
        match self.locked_tiles() {
            Some((cols, rows)) => Some(f64::from(cols) / f64::from(rows)),
            None => crop_math::aspect_ratio(self.editor.aspect, t.info.size()),
        }
    }

    /// 裁切框收到拼图用得上的范围，之后拖动也保持“列:行”；再点一次解开
    fn lock_tiles(&mut self) {
        let Some(m) = self.clip().and_then(|t| self.tiling(&t)) else { return };
        self.editor.tile_lock = !self.editor.tile_lock;
        if self.editor.tile_lock {
            self.alter(tr!("裁切框对齐拼图"), None, |t| t.crop = Some(m.bounds()));
        } else {
            self.editor.aspect = CropAspect::Free;
        }
        self.touch();
        self.focus();
    }

    fn crop_press(&mut self, index: i32) {
        let Some(t) = self.clip() else { return };
        if t.crop.is_none() && index != 0 {
            self.editor.aspect = CropAspect::Free;
        }
        let aspect = self.crop_ratio(&t);
        let handle = if t.crop.is_none() && index == 0 { Handle::None } else { handle_of(index) };
        self.editor.crop_drag = Some(CropDrag { handle, start: crop_of(&t).into(), aspect, moved: false });
        self.focus();
    }

    fn crop_move(&mut self, dx: f32, dy: f32) {
        let frame = self.editor.size;
        let Some(d) = &mut self.editor.crop_drag else { return };
        // 手抖一两个像素不算拖动
        let c = self.editor.canvas;
        let slack = 3.0 * self.ui.window().scale_factor() * (frame.w as f32 / c.w.max(1) as f32).max(frame.h as f32 / c.h.max(1) as f32);
        if !d.moved && dx.abs().max(dy.abs()) < slack {
            return;
        }
        d.moved = true;
        if d.handle == Handle::None {
            return;
        }
        let handle = d.handle;
        let mut rect = crop_math::even_aligned(crop_math::resized(d.start, handle, (dx.into(), dy.into()), d.aspect, frame), frame);
        if let Some(cut) = self.locked_tiles() {
            let Some(snapped) = Mosaic::snap(rect, handle, cut) else { return };
            rect = snapped;
        }
        self.alter(tr!("调整裁切"), Some("crop"), |t| t.crop = Some(rect));
    }

    fn crop_release(&mut self) {
        let Some(d) = self.editor.crop_drag.take() else { return };
        self.doc.end_group();
        if !d.moved && matches!(d.handle, Handle::None | Handle::Move) {
            // 只是点了一下画面：播放 / 暂停
            self.toggle_editor_play();
        }
        self.sync_editor();
    }

    fn set_crop_aspect(&mut self, aspect: CropAspect) {
        let frame = self.editor.size;
        let default = f64::from(self.settings.default_crop_radius) / 100.0;
        self.editor.tile_lock = false;
        self.editor.aspect = aspect;
        let ratio = crop_math::aspect_ratio(aspect, frame);
        self.alter(tr!("裁切比例"), None, |t| {
            if t.crop.is_none() && t.crop_radius <= 0.0 {
                t.crop_radius = default;
            }
            // 换成“自由”时保留现有的框，只是解开比例
            if aspect != CropAspect::Free || t.crop.is_none() {
                t.crop = Some(crop_math::centered_max(frame, ratio));
            }
        });
        self.sync_editor();
        self.focus();
    }

    fn toggle_crop(&mut self) {
        if self.clip().is_some_and(|t| t.crop.is_some()) {
            self.alter(tr!("取消裁切"), None, |t| (t.crop, t.crop_radius) = (None, 0.0));
            self.focus();
        } else {
            self.set_crop_aspect(self.settings.default_crop_aspect);
        }
    }

    fn center_crop(&mut self) {
        let frame = self.editor.size;
        let Some(ratio) = self.clip().map(|t| self.crop_ratio(&t)) else { return };
        let rect = crop_math::centered_max(frame, ratio);
        let rect = self.locked_tiles().and_then(|(cols, rows)| Mosaic::fit(rect, cols, Some(rows))).map_or(rect, |m| m.bounds());
        self.alter(tr!("裁切居中"), None, |t| t.crop = Some(rect));
        self.focus();
    }

    fn toggle_mirror(&mut self) {
        self.alter(tr!("镜像"), None, crate::shape::flip);
        self.focus();
    }

    /// 当前片段的裁切大小和外观用到其余片段，各片段的位置不变
    fn sync_shape(&mut self) {
        let Some(from) = self.clip() else { return };
        let frame = self.editor.size;
        let ids = self.editor.ids.clone();
        let done = self.doc.update(tr!("统一裁切大小和外观"), None, &ids, |t| {
            if t.id == from.id {
                return;
            }
            // 各段写的字不一样，只统一样式
            let old = t.look.caption.take();
            (t.crop_radius, t.look) = (from.crop_radius, from.look.clone());
            t.look.caption = match (old, t.look.caption.take()) {
                (Some(old), Some(style)) => Some(Caption { text: old.text, ..style }),
                (old, style) => old.or(style),
            };
            t.crop = from.crop.map(|c| {
                let base = t.crop.unwrap_or(Rect::new((frame.w - c.w) / 2, (frame.h - c.h) / 2, 0, 0));
                crop_math::with_size(base, c.size(), frame)
            });
        });
        if done {
            self.changed();
            self.undoable(tr!("{n} 个片段的裁切大小和外观已统一", n = ids.len()));
        } else {
            self.toast(tr!("所有片段已经一样了"));
        }
        self.focus();
    }

    // ------------------------------------------------------------ 时间轴

    fn strip_size(&mut self, w: f32, h: f32) {
        self.editor.strip = (w.into(), h.into());
        if self.editor.is_open() && self.ed().get_is_video() {
            self.view_changed();
        }
    }

    /// 靠近播放头、其他片段的边、正好 3 秒的位置时吸过去
    fn snapped(&self, t: f64, other: Option<f64>) -> f64 {
        let reach = SNAP * self.editor.line.view_span() / self.editor.strip.0.max(1.0);
        let mut marks = vec![0.0, self.editor.line.duration()];
        if let Some(o) = other {
            marks.extend([o - CLIP_LENGTH, o + CLIP_LENGTH]);
        }
        for id in self.editor.ids.iter().filter(|id| Some(*id) != self.editor.current.as_ref()) {
            if let Some(c) = self.doc.get(id) {
                let (a, b) = span_of(c);
                marks.extend([a, b]);
            }
        }
        marks.into_iter().filter(|m| (m - t).abs() <= reach).min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs())).unwrap_or(t)
    }

    fn strip_press(&mut self, clip: i32, part: i32, at: f32) {
        let t = self.time_at(at);
        if clip >= 0 && self.clip_index() != Some(clip as usize) {
            return;
        }
        let Some(task) = self.clip() else { return };
        self.editor.resume = self.editor.player.as_ref().is_some_and(Player::is_playing);
        if let Some(p) = &self.editor.player {
            p.set_playing(false);
        }
        self.editor.strip_drag = Some(match part {
            1 => StripDrag::Start,
            2 => StripDrag::End,
            3 => StripDrag::Move(t - span_of(&task).0),
            _ => StripDrag::Scrub,
        });
        if part == 0 {
            self.scrub(t);
        }
        self.focus();
    }

    fn strip_move(&mut self, at: f32) {
        let t = self.time_at(at);
        let Some(task) = self.clip() else { return };
        let (start, end) = span_of(&task);
        let duration = self.editor.line.duration();
        match self.editor.strip_drag {
            Some(StripDrag::Scrub) => self.scrub(t),
            Some(StripDrag::Start) => {
                let to = ms(self.snapped(t, Some(end)).clamp(0.0, (end - MIN_CLIP).max(0.0)));
                self.set_span(to, end, "trim");
                self.show_at(to);
            }
            Some(StripDrag::End) => {
                let to = ms(self.snapped(t, Some(start)).clamp((start + MIN_CLIP).min(duration), duration)).min(duration);
                self.set_span(start, to, "trim");
                self.show_at(self.last_frame(start, to));
            }
            Some(StripDrag::Move(grab)) => {
                let (from, to) = fitted(self.snapped(t - grab, None), end - start, duration);
                self.set_span(from, to, "trim");
                self.show_at(from);
            }
            None => {}
        }
    }

    fn strip_release(&mut self) {
        let Some(drag) = self.editor.strip_drag.take() else { return };
        self.doc.end_group();
        let resume = std::mem::take(&mut self.editor.resume);
        if !matches!(drag, StripDrag::Scrub) {
            // 改完起止点后从头放一遍，马上看到效果
            let start = self.clip().map_or(0.0, |t| span_of(&t).0);
            self.editor.looping = self.editor.want_loop;
            self.sync_editor();
            self.show_at(start);
        }
        if resume && let Some(p) = &self.editor.player {
            p.set_playing(true);
        }
        self.sync_playhead();
    }

    /// 片段的最后一帧；终点那一刻已经不属于片段
    fn last_frame(&self, start: f64, end: f64) -> f64 {
        let frame = if self.editor.fps > 0.0 { 1.0 / self.editor.fps } else { 0.04 };
        (end - frame * 0.5).max(start)
    }

    /// 播放头移到 `t`，画面跟上
    fn show_at(&mut self, t: f64) {
        if let Some(p) = &self.editor.player {
            p.seek(t);
        }
        self.editor.line.set_playhead(t);
        self.sync_playhead();
    }

    /// 自由定位：跑到片段外面时解除循环，方便找下一段
    fn scrub(&mut self, t: f64) {
        if let Some(c) = self.clip() {
            let (start, end) = span_of(&c);
            let inside = t >= start - 1e-6 && t <= end + 1e-6;
            self.editor.looping = self.editor.want_loop && inside;
            if let Some(p) = &self.editor.player {
                p.set_range(self.editor.looping.then_some((start, end)));
            }
        }
        self.show_at(t);
    }

    fn strip_wheel(&mut self, at: f32, dx: f32, dy: f32, shift: bool) {
        let l = &mut self.editor.line;
        let changed = if shift || dx.abs() > dy.abs() {
            let by = if dx.abs() > dy.abs() { dx } else { dy };
            l.notify_manual_pan();
            l.pan_by(-f64::from(by) / 600.0 * l.view_span())
        } else {
            let anchor = l.view_start() + f64::from(at) * l.view_span();
            l.zoom_around(anchor, (-f64::from(dy) / 260.0).exp())
        };
        if changed {
            self.view_changed();
        }
    }

    fn set_span(&mut self, start: f64, end: f64, group: &str) {
        self.alter(tr!("调整片段时间"), Some(group), |t| (t.start_time, t.end_time) = (Some(start), Some(end)));
    }

    fn mark_start(&mut self) {
        let Some(t) = self.clip() else { return };
        let (_, end) = span_of(&t);
        let duration = self.editor.line.duration();
        let at = self.editor.line.playhead();
        // 标在终点之后说明想从这里重新截一段
        let (start, end) = if at <= end - MIN_CLIP { (ms(at), end) } else { fitted(at, CLIP_LENGTH.min(duration - at), duration) };
        self.set_span(start, end, "mark");
        self.doc.end_group();
        self.focus();
    }

    fn mark_end(&mut self) {
        let Some(t) = self.clip() else { return };
        let (start, _) = span_of(&t);
        let at = self.editor.line.playhead();
        let (start, end) = if at >= start + MIN_CLIP { (start, ms(at)) } else { (ms((at - CLIP_LENGTH).max(0.0)), ms(at.max(MIN_CLIP))) };
        self.set_span(start, end, "mark");
        self.doc.end_group();
        self.focus();
    }

    /// 手动输入的起点或终点
    fn type_time(&mut self, text: &str, is_start: bool) {
        let Some(t) = self.clip() else { return };
        let (start, end) = span_of(&t);
        let duration = self.editor.line.duration();
        match parse_timecode(text) {
            None => self.warn(tr!("看不懂“{text}”，可以写成 1:23.5 或 83.5", text = text)),
            Some(v) if v > duration + 1e-3 => self.warn(tr!("视频只有 {length}", length = length_text(duration))),
            Some(v) if is_start => {
                let v = ms(v).min(duration - MIN_CLIP).max(0.0);
                let end = if end - v < MIN_CLIP { ms((v + CLIP_LENGTH).min(duration)) } else { end };
                self.set_span(v, end, "type");
                self.scrub(v);
            }
            Some(v) if v < start + MIN_CLIP => self.warn(tr!("终点要在起点后面")),
            Some(v) => self.set_span(start, ms(v).min(duration), "type"),
        }
        self.doc.end_group();
        // 无论改没改成，输入框都显示实际生效的时间
        if let Some(t) = self.clip() {
            let (start, end) = span_of(&t);
            self.ed().set_start_text(format_timecode(start).into());
            self.ed().set_end_text(format_timecode(end).into());
        }
    }

    // ------------------------------------------------------------ 片段

    fn select_clip(&mut self, index: usize) {
        let Some(id) = self.editor.ids.get(index).cloned() else { return };
        let playing = self.editor.player.as_ref().is_some_and(Player::is_playing);
        self.editor.current = Some(id.clone());
        self.select.set_single(Some(id));
        (self.editor.want_loop, self.editor.looping) = (true, true);
        self.doc.end_group();
        if let Some(t) = self.clip() {
            let (start, end) = span_of(&t);
            self.editor.aspect = t.crop.map_or(self.editor.aspect, |c| infer_aspect(c, t.info.size()));
            let l = &mut self.editor.line;
            if start < l.view_start() || end > l.view_end() {
                let pad = (end - start) * 0.6;
                l.set_view(start - pad, end + pad);
            }
            if let Some(p) = &self.editor.player {
                p.set_range(Some((start, end)));
            }
            self.show_at(start);
            if let Some(p) = &self.editor.player {
                p.set_playing(playing || end - start <= AUTOPLAY_LIMIT);
            }
        }
        self.touch();
        self.sync_editor();
        self.focus();
    }

    /// 从播放头开始新截一段，沿用当前片段的裁切
    fn add_clip(&mut self) {
        let Some(base) = self.clip().filter(|t| t.info.is_video) else { return };
        let duration = self.editor.line.duration();
        let (first, last) = span_of(&base);
        let mut at = self.editor.line.playhead();
        // 播放头还在当前片段里：接在它后面，免得截出重复的
        if (self.editor.ids.len() > 1 || base.is_trimmed()) && at >= first - 1e-6 && at < last && duration - last > 0.3 {
            at = last;
        }
        let (start, end) = fitted(at, CLIP_LENGTH, duration);
        let group = if base.clip_group_id.is_empty() { StickerTask::new_id() } else { base.clip_group_id.clone() };
        let new = StickerTask {
            id: StickerTask::new_id(),
            clip_id: StickerTask::new_id(),
            clip_group_id: group.clone(),
            start_time: Some(start),
            end_time: Some(end),
            emoji: String::new(),
            keywords: Vec::new(),
            ..(*base).clone()
        };
        let id = new.id.clone();
        let after = self.editor.ids.last().cloned().unwrap_or_else(|| base.id.clone());
        self.doc.edit(tr!("新加片段"), None, |tasks| {
            for t in tasks.iter_mut().filter(|t| t.id == base.id && t.clip_group_id.is_empty()) {
                let t = Arc::make_mut(t);
                t.clip_group_id = group.clone();
                t.clip_id = StickerTask::new_id();
            }
            let i = tasks.iter().position(|t| t.id == after).map_or(tasks.len(), |i| i + 1);
            tasks.insert(i, Arc::new(new));
        });
        self.editor.current = Some(id.clone());
        self.changed();
        self.sync_editor();
        if let Some(i) = self.editor.ids.iter().position(|x| *x == id) {
            self.select_clip(i);
        }
    }

    fn remove_clip(&mut self, index: usize) {
        if self.editor.ids.len() < 2 {
            self.toast(tr!("至少要留一段。不要这张贴纸的话，返回列表再移除"));
            return;
        }
        let Some(id) = self.editor.ids.get(index).cloned() else { return };
        let was_current = self.editor.current.as_ref() == Some(&id);
        self.doc.edit(tr!("移除片段"), None, |tasks| tasks.retain(|t| t.id != id));
        self.editor.ids.remove(index);
        self.changed();
        self.undoable(tr!("已移除第 {n} 段", n = index + 1));
        if was_current {
            self.select_clip(index.min(self.editor.ids.len() - 1));
        } else {
            self.sync_editor();
        }
    }

    // ------------------------------------------------------------ 播放

    fn toggle_editor_play(&mut self) {
        if let Some(p) = &self.editor.player
            && self.ed().get_is_video()
        {
            p.set_playing(!p.is_playing());
            self.sync_playhead();
        }
        self.focus();
    }

    fn toggle_loop(&mut self) {
        let Some(t) = self.clip().filter(|t| t.info.is_video) else { return };
        let (start, end) = span_of(&t);
        self.editor.looping = !self.editor.looping;
        self.editor.want_loop = self.editor.looping;
        let at = self.editor.line.playhead();
        if let Some(p) = &self.editor.player {
            p.set_range(self.editor.looping.then_some((start, end)));
            if self.editor.looping {
                if at < start || at >= end {
                    p.seek(start);
                }
                p.set_playing(true);
            }
        }
        self.sync_playhead();
        self.focus();
    }

    fn toggle_mute(&mut self) {
        self.settings.editor_sound = !self.settings.editor_sound;
        if let Some(p) = &self.editor.player {
            p.set_volume(if self.settings.editor_sound { 1.0 } else { 0.0 });
        }
        self.save_settings();
        self.sync_playhead();
        self.focus();
    }

    /// 0 表示循环换到下一档，否则加减一档
    fn change_speed(&mut self, by: i32) {
        const CYCLE: [usize; 4] = [3, 5, 6, 1]; // 1× → 1.5× → 2× → 0.5×
        let now = self.editor.speed;
        let next = match by {
            0 => CYCLE[CYCLE.iter().position(|s| *s == now).map_or(0, |i| (i + 1) % CYCLE.len())],
            _ => now.saturating_add_signed(by as isize).min(SPEEDS.len() - 1),
        };
        self.editor.speed = next;
        self.settings.playback_rate = SPEEDS[next];
        if let Some(p) = &self.editor.player {
            p.set_speed(SPEEDS[next]);
        }
        self.save_settings();
        self.sync_playhead();
        self.focus();
    }

    fn step_by(&mut self, steps: i32) {
        let big = steps.abs() > 1;
        let length = if big { self.settings.big_step } else { self.settings.small_step };
        self.scrub(self.editor.line.playhead() + length * f64::from(steps.signum()));
        self.focus();
    }

    fn step_frame(&mut self, frames: i32) {
        if let Some(p) = &self.editor.player {
            p.set_playing(false);
            p.step(frames);
            let at = p.position();
            self.editor.line.set_playhead(at);
            self.sync_playhead();
        }
    }

    fn fit_clip(&mut self) {
        if let Some(t) = self.clip() {
            let (start, end) = span_of(&t);
            let pad = (end - start) * 0.15;
            self.editor.line.set_view(start - pad, end + pad);
            self.view_changed();
        }
        self.focus();
    }

    fn show_all(&mut self) {
        self.editor.line.show_all();
        self.view_changed();
        self.focus();
    }

    /// 剪辑页的按键；返回是否处理了
    pub fn editor_key(&mut self, key: &str, ctrl: bool, shift: bool) -> bool {
        use slint::platform::Key;
        let is = |k: Key| key == SharedString::from(k).as_str();
        if is(Key::Escape) {
            if self.ui.global::<Inspector>().get_page() != 0 {
                self.ui.global::<Inspector>().set_page(0);
                self.focus();
            } else {
                self.close_editor();
            }
            return true;
        }
        let video = self.ed().get_is_video();
        if ctrl {
            match key.to_ascii_lowercase().as_str() {
                "z" if shift => self.redo(),
                "z" => self.undo(),
                "y" => self.redo(),
                _ if is(Key::Return) => self.close_editor(),
                _ if video && is(Key::LeftArrow) => self.step_frame(-1),
                _ if video && is(Key::RightArrow) => self.step_frame(1),
                _ => return false,
            }
            return true;
        }
        match key.to_ascii_lowercase().as_str() {
            "m" => self.toggle_mirror(),
            "c" => self.toggle_crop(),
            "e" => self.open_emoji(),
            _ if !video => return false,
            " " => self.toggle_editor_play(),
            "[" => self.mark_start(),
            "]" => self.mark_end(),
            "l" => self.toggle_loop(),
            "n" => self.add_clip(),
            "f" => self.fit_clip(),
            "0" => self.show_all(),
            "," => self.change_speed(-1),
            "." => self.change_speed(1),
            "=" | "+" => self.zoom_line(0.8),
            "-" => self.zoom_line(1.25),
            _ if is(Key::LeftArrow) => self.step_by(if shift { -2 } else { -1 }),
            _ if is(Key::RightArrow) => self.step_by(if shift { 2 } else { 1 }),
            _ if is(Key::UpArrow) => self.neighbour_clip(-1),
            _ if is(Key::DownArrow) => self.neighbour_clip(1),
            _ if is(Key::Delete) => {
                if let Some(i) = self.clip_index() {
                    self.remove_clip(i);
                }
            }
            _ => return false,
        }
        true
    }

    fn clip_index(&self) -> Option<usize> {
        let current = self.editor.current.as_ref()?;
        self.editor.ids.iter().position(|id| id == current)
    }

    fn neighbour_clip(&mut self, by: isize) {
        if let Some(i) = self.clip_index().and_then(|i| i.checked_add_signed(by)).filter(|i| *i < self.editor.ids.len()) {
            self.select_clip(i);
        }
    }

    fn zoom_line(&mut self, factor: f64) {
        let l = &mut self.editor.line;
        // 播放头不在视野里时以视野中间为准
        let head = l.playhead();
        let anchor = if (l.view_start()..=l.view_end()).contains(&head) { head } else { (l.view_start() + l.view_end()) / 2.0 };
        if l.zoom_around(anchor, factor) {
            self.view_changed();
        }
    }
}

pub fn connect(ui: &AppWindow) {
    let e = ui.global::<crate::Editor>();
    e.on_done(|| with(App::close_editor));
    e.on_canvas_size(|w, h| with(move |a| a.set_canvas(w, h)));
    e.on_crop_press(|h| with(move |a| a.crop_press(h)));
    e.on_crop_move(|x, y| with(move |a| a.crop_move(x, y)));
    e.on_crop_release(|| with(App::crop_release));
    e.on_set_aspect(|i| with(move |a| a.set_crop_aspect(ASPECTS[i as usize])));
    e.on_set_radius(|v| {
        with(move |a| {
            a.alter(tr!("圆角"), Some("radius"), |t| t.crop_radius = f64::from(v));
        })
    });
    e.on_end_radius(|| {
        with(|a| {
            a.doc.end_group();
            a.focus();
        })
    });
    e.on_toggle_crop(|| with(App::toggle_crop));
    e.on_toggle_mirror(|| with(App::toggle_mirror));
    e.on_lock_tiles(|| with(App::lock_tiles));
    e.on_center_crop(|| with(App::center_crop));
    e.on_sync_shape(|| with(App::sync_shape));

    e.on_strip_size(|w, h| with(move |a| a.strip_size(w, h)));
    e.on_strip_press(|clip, part, at| with(move |a| a.strip_press(clip, part, at)));
    e.on_strip_move(|at| with(move |a| a.strip_move(at)));
    e.on_strip_release(|| with(App::strip_release));
    e.on_strip_hover(|at| with(move |a| a.ed().set_hover_text(format_timecode(a.time_at(at)).into())));
    e.on_strip_leave(|| with(|a| a.ed().set_hover_text("".into())));
    e.on_strip_wheel(|at, dx, dy, shift| with(move |a| a.strip_wheel(at, dx, dy, shift)));
    e.on_pan_to(|at| {
        with(move |a| {
            let l = &mut a.editor.line;
            l.notify_manual_pan();
            if l.center_on(f64::from(at) * l.duration()) {
                a.view_changed();
            }
        })
    });

    e.on_select(|i| with(move |a| a.select_clip(i as usize)));
    e.on_add_clip(|| with(App::add_clip));
    e.on_remove_clip(|i| with(move |a| a.remove_clip(i as usize)));
    e.on_typed(|| with(|a| a.focus()));
    e.on_set_start(|t| with(move |a| a.type_time(&t, true)));
    e.on_set_end(|t| with(move |a| a.type_time(&t, false)));
    e.on_mark_start(|| with(App::mark_start));
    e.on_mark_end(|| with(App::mark_end));
    e.on_toggle_play(|| with(App::toggle_editor_play));
    e.on_toggle_loop(|| with(App::toggle_loop));
    e.on_toggle_mute(|| with(App::toggle_mute));
    e.on_speed(|by| with(move |a| a.change_speed(by)));
    e.on_step(|n| with(move |a| a.step_by(n)));
    e.on_frame(|n| with(move |a| a.step_frame(n)));
    e.on_fit_clip(|| with(App::fit_clip));
    e.on_show_all(|| with(App::show_all));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_clips_stay_inside_the_video() {
        assert_eq!(fitted(2.0, 3.0, 10.0), (2.0, 5.0));
        assert_eq!(fitted(9.0, 3.0, 10.0), (7.0, 10.0), "靠近结尾时往前挪");
        assert_eq!(fitted(1.0, 3.0, 2.0), (0.0, 2.0), "视频比 3 秒短时取整段");
        assert_eq!(fitted(-1.0, 0.0, 10.0), (0.0, MIN_CLIP));
    }

    #[test]
    fn ticks_read_naturally() {
        let shown = [(5.0, 1.0), (12.5, 0.5), (0.25, 0.05), (65.0, 5.0), (65.5, 0.5), (3600.0, 600.0)].map(|(t, s)| tick_text(t, s));
        assert_eq!(shown, ["5", "12.5", "0.25", "1:05", "1:05.5", "60:00"]);
    }

    #[test]
    fn aspect_is_recognised() {
        let frame = Size::new(1920, 1080);
        for a in ASPECTS.into_iter().filter(|a| *a != CropAspect::Free && *a != CropAspect::Landscape16x9) {
            let crop = crop_math::centered_max(frame, crop_math::aspect_ratio(a, frame));
            assert_eq!(infer_aspect(crop, frame), a);
        }
        assert_eq!(infer_aspect(Rect::new(0, 0, 500, 330), frame), CropAspect::Free);
    }
}
