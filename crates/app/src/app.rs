//! 应用状态。所有状态只在界面线程上读写；后台线程做完事用 [`post`] 把结果送回来。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use csm_core::i18n::{self, Lang};
use csm_core::model::StickerTask;
use csm_core::output_naming::split_into_sets;
use csm_core::spec::OutputMode;
use csm_core::tr;
use csm_media::Cancel;
use csm_services::paths;
use csm_services::secrets::SecretStore;
use csm_services::session::SessionStore;
use csm_services::settings::Settings;
use parking_lot::Mutex;
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::convert::Converter;
use crate::doc::Document;
use crate::grid::{GridView, Selection, Status, Thumbs};
use crate::jobs::Inbox;
use crate::menu::Action;
use crate::preview::Preview;
use crate::results::ResultCache;
use crate::*;

pub const SITE_URL: &str = "https://sticker.cvevth.top/new";
pub const BOT_URL: &str = "https://t.me/cvEvth_sticker_bot";

/// 导入、导出、AI 识别这类一次只跑一件的后台事项
pub struct Activity {
    pub text: String,
    pub progress: f32,
    pub cancel: Cancel,
}

/// 提示条上按钮的作用
#[derive(Clone)]
pub enum ToastAction {
    Undo,
    Reveal(PathBuf),
    RetryFailed,
    AiSettings,
    AiAll,
    UpdateTool,
    Update,
    Log,
}

pub struct App {
    pub ui: AppWindow,
    pub doc: Document,
    pub settings: Settings,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub secrets: Arc<dyn SecretStore>,

    pub select: Selection,
    /// 0 全部  1 待转换  2 失败
    pub filter: i32,
    /// 当前筛选下显示的贴纸在列表里的位置
    pub shown: Vec<usize>,
    /// 与列表一一对应
    pub status: Vec<Status>,
    /// 素材文件的修改时间和大小；None 表示文件不见了
    pub stamps: HashMap<String, Option<(i64, u64)>>,
    pub grid: GridView,
    pub thumbs: Thumbs,
    pub results: ResultCache,
    pub converter: Converter,
    pub preview: Preview,
    pub editor: editor::Editor,
    pub inbox: Inbox,

    session: Arc<Mutex<SessionStore>>,
    /// 上次的列表恢复完之前不能保存，否则会把它冲掉
    pub session_ready: bool,
    save_timer: Timer,
    settings_timer: Timer,

    pub activity: Option<Activity>,
    toasts: Rc<VecModel<Toast>>,
    toast_actions: HashMap<i32, ToastAction>,
    next_toast: i32,
    log: Rc<VecModel<SharedString>>,
    pub menu: Vec<Action>,
    pub last_output: Option<PathBuf>,
    pub last_dir: Option<PathBuf>,
    pub updates: crate::updates::Updates,
    pub models: prefs::ModelList,
    /// 关键词输入框里还没添加的内容
    pub typing: crate::preview::Typing,
    /// 正在切成拼图的
    pub mosaic: crate::mosaic::Cutting,
    dirty: bool,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

/// 在界面线程上使用应用状态；正被占用时排到下一轮
pub fn with(f: impl FnOnce(&mut App) + 'static) {
    APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut app) => {
            if let Some(app) = app.as_mut() {
                f(app);
            }
        }
        Err(_) => Timer::single_shot(Duration::ZERO, move || with(f)),
    });
}

/// 需要立刻得到返回值的场合
pub fn ask<R: Default>(f: impl FnOnce(&mut App) -> R) -> R {
    APP.with(|cell| cell.try_borrow_mut().ok().and_then(|mut app| app.as_mut().map(f)).unwrap_or_default())
}

/// 从后台线程回到界面线程
pub fn post(f: impl FnOnce(&mut App) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with(f));
}

pub fn install(app: App) {
    APP.with(|cell| *cell.borrow_mut() = Some(app));
}

pub fn uninstall() -> Option<App> {
    APP.with(|cell| cell.borrow_mut().take())
}

/// 后台线程；出错退出也不影响界面
pub fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().name(name.into()).spawn(f).expect("无法创建线程");
}

impl App {
    pub fn new(ui: AppWindow, mut settings: Settings, config_dir: PathBuf, secrets: Arc<dyn SecretStore>) -> Self {
        let data_dir = settings.open_data_dir(&config_dir);
        let toasts = Rc::new(VecModel::default());
        let log = Rc::new(VecModel::default());
        ui.global::<Toasts>().set_items(ModelRc::from(toasts.clone()));
        ui.global::<Main>().set_log(ModelRc::from(log.clone()));
        Self {
            grid: GridView::new(&ui),
            thumbs: Thumbs::new(),
            results: ResultCache::open(data_dir.join("results")),
            converter: Converter::new(),
            preview: Preview::new(),
            editor: editor::Editor::default(),
            inbox: Inbox::default(),
            session: Arc::new(Mutex::new(SessionStore::new(paths::session_file(&data_dir)))),
            session_ready: false,
            save_timer: Timer::default(),
            settings_timer: Timer::default(),
            doc: Document::default(),
            select: Selection::default(),
            filter: 0,
            shown: Vec::new(),
            status: Vec::new(),
            stamps: HashMap::new(),
            activity: None,
            toasts,
            toast_actions: HashMap::new(),
            next_toast: 0,
            log,
            menu: Vec::new(),
            last_output: None,
            last_dir: None,
            updates: Default::default(),
            models: prefs::ModelList::default(),
            typing: Default::default(),
            mosaic: Default::default(),
            dirty: false,
            ui,
            settings,
            config_dir,
            data_dir,
            secrets,
        }
    }

    pub fn main(&self) -> Main<'_> {
        self.ui.global::<Main>()
    }

    // ------------------------------------------------------------ 刷新

    /// 状态变了；本轮事件处理完后统一刷新一次界面
    pub fn touch(&mut self) {
        if !self.dirty {
            self.dirty = true;
            Timer::single_shot(Duration::ZERO, || with(App::flush));
        }
    }

    pub fn flush(&mut self) {
        self.dirty = false;
        self.refresh_status();
        self.refresh_shown();
        self.sync_grid();
        self.sync_editor();
        self.sync_inspector();
        self.sync_bars();
        self.pump();
    }

    /// 列表内容变了：刷新并安排保存
    pub fn changed(&mut self) {
        self.touch();
        if self.session_ready {
            self.save_timer.start(TimerMode::SingleShot, Duration::from_millis(800), || with(|a| a.save_session(false)));
        }
    }

    pub fn save_session(&mut self, wait: bool) {
        if !self.session_ready {
            return;
        }
        let tasks: Vec<StickerTask> = self.doc.tasks().iter().map(|t| (**t).clone()).collect();
        let store = self.session.clone();
        let save = move || store.lock().save(&tasks).err();
        if wait {
            if let Some(e) = save() {
                log::warn!("会话保存失败: {e}");
            }
        } else {
            spawn("会话保存", move || {
                if let Some(e) = save() {
                    post(move |a| a.warn(tr!("无法自动保存列表: {error}", error = e)));
                }
            });
        }
    }

    pub fn session(&self) -> Arc<Mutex<SessionStore>> {
        self.session.clone()
    }

    /// 设置变了：稍后写盘
    pub fn save_settings(&mut self) {
        self.settings_timer.start(TimerMode::SingleShot, Duration::from_millis(300), || with(App::write_settings));
    }

    pub fn write_settings(&mut self) {
        self.settings_timer.stop();
        if let Err(e) = self.settings.save(&self.config_dir) {
            self.warn(e);
        }
    }

    // ------------------------------------------------------------ 提示与日志

    pub fn note(&mut self, line: impl AsRef<str>) {
        let line = line.as_ref();
        log::info!("{line}");
        self.log.push(format!("{}  {line}", chrono::Local::now().format("%H:%M:%S")).into());
        if self.log.row_count() > 2000 {
            self.log.remove(0);
        }
    }

    pub fn log_text(&self) -> String {
        self.log.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")
    }

    /// 普通提示，几秒后自己消失
    pub fn toast(&mut self, text: impl Into<String>) {
        self.show_toast(text.into(), None, false);
    }

    pub fn warn(&mut self, text: impl Into<String>) {
        self.show_toast(text.into(), None, true);
    }

    /// 出了问题，按钮打开日志看详细原因
    pub fn explain(&mut self, text: impl Into<String>) {
        self.show_toast(text.into(), Some((tr!("详情"), ToastAction::Log)), true);
    }

    pub fn offer(&mut self, text: impl Into<String>, label: String, action: ToastAction) {
        self.show_toast(text.into(), Some((label, action)), false);
    }

    /// 带“撤销”按钮的提示
    pub fn undoable(&mut self, text: impl Into<String>) {
        self.offer(text, tr!("撤销"), ToastAction::Undo);
    }

    fn show_toast(&mut self, text: String, action: Option<(String, ToastAction)>, bad: bool) {
        self.note(&text);
        self.next_toast += 1;
        let id = self.next_toast;
        // 之前的“撤销”已经对不上最新的操作了
        for i in (0..self.toasts.row_count()).rev() {
            let t = self.toasts.row_data(i).unwrap();
            let stale_undo = matches!(self.toast_actions.get(&t.id), Some(ToastAction::Undo));
            if stale_undo || i + 3 <= self.toasts.row_count() {
                self.toasts.remove(i);
            }
        }
        let label = action.as_ref().map(|a| a.0.clone()).unwrap_or_default();
        if let Some((_, a)) = action {
            self.toast_actions.insert(id, a);
        }
        let seconds = if bad || !label.is_empty() { 7 } else { 3 };
        self.toasts.push(Toast { id, text: text.into(), action: label.into(), bad, leaving: false });
        Timer::single_shot(Duration::from_secs(seconds), move || with(move |a| a.close_toast(id)));
    }

    pub fn close_toast(&mut self, id: i32) {
        self.toast_actions.remove(&id);
        let Some(i) = self.toasts.iter().position(|t| t.id == id) else { return };
        let mut t = self.toasts.row_data(i).unwrap();
        if t.leaving {
            self.toasts.remove(i);
            return;
        }
        t.leaving = true;
        self.toasts.set_row_data(i, t);
        Timer::single_shot(Duration::from_millis(240), move || with(move |a| a.close_toast(id)));
    }

    pub fn act_toast(&mut self, id: i32) {
        let action = self.toast_actions.get(&id).cloned();
        self.close_toast(id);
        match action {
            Some(ToastAction::Undo) => self.undo(),
            Some(ToastAction::Reveal(path)) => platform::reveal(&path),
            Some(ToastAction::RetryFailed) => self.start_batch(None),
            Some(ToastAction::Log) => self.open_layer(Layer::Log),
            Some(ToastAction::AiSettings) => self.open_settings(3),
            Some(ToastAction::UpdateTool) => self.update_tool(),
            Some(ToastAction::Update) => self.open_update(),
            Some(ToastAction::AiAll) => self.start_ai(self.doc.tasks().iter().map(|t| t.id.clone()).collect()),
            None => {}
        }
    }

    // ------------------------------------------------------------ 编辑

    pub fn undo(&mut self) {
        if let Some(label) = self.doc.undo() {
            self.toast(tr!("已撤销：{what}", what = label));
            self.grid.animate();
            self.changed();
        }
    }

    pub fn redo(&mut self) {
        if let Some(label) = self.doc.redo() {
            self.toast(tr!("已重做：{what}", what = label));
            self.grid.animate();
            self.changed();
        }
    }

    pub fn remove(&mut self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        // 移除后选中旁边的一张，方便连续操作
        let next = self.neighbour_after_removal(ids);
        if self.doc.edit(tr!("移除贴纸"), None, |tasks| tasks.retain(|t| !ids.contains(&t.id))) {
            self.select.set_single(next);
            self.grid.animate();
            self.undoable(tr!("已移除 {n} 张", n = ids.len()));
            self.changed();
        }
    }

    // ------------------------------------------------------------ 顶栏与底栏

    fn sync_bars(&mut self) {
        let m = self.main();
        let count = |f: fn(&Status) -> bool| self.status.iter().filter(|s| f(s)).count() as i32;
        let (all, failed) = (self.status.len() as i32, count(Status::is_failed));
        let todo = count(Status::is_todo);
        m.set_n_all(all);
        m.set_n_todo(todo);
        m.set_n_failed(failed);
        m.set_filter(self.filter);
        m.set_can_undo(self.doc.can_undo());
        m.set_can_redo(self.doc.can_redo());
        m.set_undo_tip(self.doc.undo_label().map_or(tr!("撤销 (Ctrl+Z)"), |l| tr!("撤销：{what} (Ctrl+Z)", what = l)).into());
        m.set_redo_tip(self.doc.redo_label().map_or(tr!("重做 (Ctrl+Y)"), |l| tr!("重做：{what} (Ctrl+Y)", what = l)).into());
        let mode = self.settings.output_mode;
        m.set_mode(mode as i32);
        m.set_telegram(mode.target().is_none());
        m.set_mode_text(mode.name().into());
        m.set_mode_tip(tr!("输出平台：{name}（{size}）", name = mode.name(), size = mode.size_label()).into());
        let output = match (self.settings.output_as_zip, self.settings.save_beside_source) {
            (true, _) => tr!("压缩包"),
            (false, true) => tr!("原文件位置"),
            (false, false) => tr!("文件夹"),
        };
        m.set_output_text(output.into());

        let batch = self.batch_progress();
        m.set_converting(batch.is_some());
        m.set_progress(batch.as_ref().map_or(0.0, |b| b.fraction));
        let ready = all - todo - failed;
        m.set_action(if todo + failed > 0 { tr!("转换 {n} 张", n = todo + failed) } else { tr!("输出 {n} 张", n = all) }.into());
        m.set_action_enabled(batch.is_some() || (all > 0 && !self.converter.packaging));
        m.set_status(
            match batch {
                Some(b) => b.text,
                None if self.converter.packaging => tr!("正在打包…"),
                None if failed > 0 => tr!("{n} 张失败", n = failed),
                None if todo > 0 && ready > 0 => tr!("{ready} 张已就绪", ready = ready),
                None if todo > 0 => String::new(),
                None => tr!("全部就绪，共 {size}", size = csm_core::format::format_bytes(self.ready_bytes())),
            }
            .into(),
        );
        // 离一个包的上限还有多远
        let sizes: Vec<usize> = self.status.iter().map(|s| s.parts.len()).collect();
        let (total, limit) = (sizes.iter().sum::<usize>(), mode.set_limit());
        let limit = limit.filter(|_| self.one_place());
        let over = limit.is_some_and(|l| total > l);
        let count = match limit {
            Some(l) if over => tr!("{n} 个，将拆分为 {sets} 包", n = total, sets = split_into_sets(&sizes, l).len()),
            Some(l) if total > 0 => format!("{total} / {l}"),
            _ => String::new(),
        };
        m.set_count_text(count.into());
        m.set_count_over(over);
        m.set_count_tip(
            match (mode, limit) {
                (_, None) => String::new(),
                (OutputMode::Emoji, Some(l)) => tr!("单个表情包上限 {max} 个，拼图每格计为一个", max = l),
                (_, Some(l)) => tr!("单个贴纸包上限 {max} 张", max = l),
            }
            .into(),
        );
        let (text, progress) = self.activity.as_ref().map_or((String::new(), 0.0), |a| (a.text.clone(), a.progress));
        m.set_activity(text.into());
        m.set_activity_progress(progress);
    }

    pub fn open_layer(&mut self, layer: Layer) {
        self.main().set_layer(layer);
        self.focus();
    }

    pub fn close_layer(&mut self) {
        let m = self.main();
        if m.get_layer() == Layer::Done && m.get_done_quiet() == self.settings.show_done_dialog {
            self.settings.show_done_dialog = !m.get_done_quiet();
            self.sync_prefs();
            self.save_settings();
        }
        self.main().set_layer(Layer::None);
        self.sync_compare();
        self.focus();
    }

    /// 把键盘焦点还给主界面
    pub fn focus(&self) {
        let m = self.main();
        m.set_focus_tick(m.get_focus_tick() + 1);
    }

    /// 键盘操作；返回是否处理了
    pub fn key(&mut self, key: &str, ctrl: bool, shift: bool) -> bool {
        use slint::platform::Key;
        let is = |k: Key| key == SharedString::from(k).as_str();
        let menu = self.ui.global::<Menu>();
        if self.editor.is_open() && self.main().get_layer() == Layer::None && !menu.get_open() {
            return self.editor_key(key, ctrl, shift);
        }
        if is(Key::Escape) {
            if menu.get_open() {
                menu.set_open(false);
            } else if self.main().get_layer() != Layer::None {
                self.close_layer();
            } else if self.ui.global::<Grid>().get_dragging() {
                self.ui.global::<Grid>().set_cancelled(true);
                self.ui.global::<Grid>().set_dragging(false);
            } else if self.ui.global::<Inspector>().get_page() != 0 {
                self.ui.global::<Inspector>().set_page(0);
                self.focus();
            } else {
                self.select.clear();
                self.touch();
            }
            return true;
        }
        if self.main().get_layer() == Layer::Compare && key == " " {
            self.toggle_preview();
            return true;
        }
        if self.main().get_layer() != Layer::None || menu.get_open() {
            return false;
        }
        if ctrl {
            match key.to_ascii_lowercase().as_str() {
                "z" if shift => self.redo(),
                "z" => self.undo(),
                "y" => self.redo(),
                "a" => self.select_all(),
                "o" if shift => self.pick_folder(),
                "o" => self.pick_files(),
                "d" => self.duplicate(),
                "v" => self.paste(),
                "l" => self.open_links(),
                "," => self.open_settings(0),
                _ if is(Key::Return) => self.start_or_stop(),
                _ => return false,
            }
            return true;
        }
        let cols = self.grid.cols.max(1) as i64;
        if is(Key::LeftArrow) {
            self.move_selection(-1, shift);
        } else if is(Key::RightArrow) {
            self.move_selection(1, shift);
        } else if is(Key::UpArrow) {
            self.move_selection(-cols, shift);
        } else if is(Key::DownArrow) {
            self.move_selection(cols, shift);
        } else if is(Key::Home) {
            self.move_selection(i64::MIN / 2, shift);
        } else if is(Key::End) {
            self.move_selection(i64::MAX / 2, shift);
        } else if is(Key::Delete) || is(Key::Backspace) {
            self.remove(&self.selected_ids());
        } else if is(Key::Return) {
            self.edit_current();
        } else if key == " " {
            self.toggle_preview();
        } else if key.eq_ignore_ascii_case("e") {
            self.open_emoji();
        } else {
            return false;
        }
        true
    }

    // ------------------------------------------------------------ 语言与主题

    pub fn apply_language(&mut self) {
        let lang = set_language(&self.settings);
        let t = self.ui.global::<T>();
        t.set_rev(t.get_rev() + 1);
        let font = match lang {
            Lang::Zh if cfg!(windows) => "Microsoft YaHei UI",
            _ if cfg!(windows) => "Segoe UI",
            Lang::Zh if cfg!(target_os = "macos") => "PingFang SC",
            _ => "",
        };
        self.ui.global::<Theme>().set_font(font.into());
        self.translate_editor();
        self.translate_shape();
        self.sync_prefs();
        self.touch();
    }

    pub fn apply_theme(&mut self) {
        use slint::winit_030::{WinitWindowAccessor, winit::window::Theme as WinTheme};
        // 跟随系统时标题栏也交给系统，这样系统切换时能收到通知
        let (dark, title_bar) = match self.settings.theme.as_str() {
            "light" => (false, Some(WinTheme::Light)),
            "dark" => (true, Some(WinTheme::Dark)),
            _ => (platform::system_is_dark(), None),
        };
        self.ui.global::<Theme>().set_dark(dark);
        self.ui.window().with_winit_window(|w| w.set_theme(title_bar));
    }

    // ------------------------------------------------------------ 退出

    pub fn shut_down(mut self) {
        self.stop_everything();
        self.save_session(true);
        self.results.save();
        self.write_settings();
        csm_services::links::wait_for_cleanup(Duration::from_secs(2));
    }

    fn stop_everything(&mut self) {
        if let Some(a) = &self.activity {
            a.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.converter.stop();
        self.preview.close();
        self.close_editor();
    }

    /// 切换数据目录：带上当前列表，结果缓存从新目录重新读
    pub fn switch_data_dir(&mut self, choice: String) {
        let mut next = self.settings.clone();
        next.data_dir = choice;
        let dir = next.resolved_data_dir(&self.config_dir);
        if dir == self.data_dir {
            return;
        }
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.warn(tr!("无法使用该文件夹: {error}", error = e));
            return;
        }
        self.save_session(true);
        let moved = self.session.lock().move_to(paths::session_file(&dir));
        if let Err(e) = moved {
            self.warn(tr!("无法将列表复制到新目录: {error}", error = e));
        }
        self.results.save();
        self.results = ResultCache::open(dir.join("results"));
        next.last_data_dir = dir.to_string_lossy().into_owned();
        self.settings = next;
        self.data_dir = dir;
        self.changed();
        self.sync_prefs();
        self.save_settings();
        self.toast(tr!("数据目录已更改"));
    }
}

pub fn set_language(settings: &Settings) -> Lang {
    let lang = Lang::from_code(&settings.language).unwrap_or_else(platform::system_language);
    i18n::set_lang(lang);
    lang
}

/// 内容有变化才换模型，避免界面无谓重建
pub fn strings(current: ModelRc<SharedString>, next: Vec<String>) -> Option<ModelRc<SharedString>> {
    let same = current.row_count() == next.len() && current.iter().zip(&next).all(|(a, b)| a.as_str() == b);
    (!same).then(|| ModelRc::new(VecModel::from(next.into_iter().map(SharedString::from).collect::<Vec<_>>())))
}
