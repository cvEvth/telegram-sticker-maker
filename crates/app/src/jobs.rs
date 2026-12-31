//! 添加素材、恢复上次的列表、导入、导出、AI 识别、检查更新。都在后台线程做，界面不等。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use csm_core::media_kinds::{MediaKind, classify, is_import_file, is_supported_media, open_file_filter};
use csm_core::model::StickerTask;
use csm_core::output_naming::sticker_file_name;
use csm_core::tr;
use csm_media::{Cancel, cancel_flag, export, probe, stills};
use csm_services::ai::{self, AiConfig, AiEvent};
use csm_services::exporter::{self, ExportEvent, ExportJob, ExportSettings, ExportSummary, TrimOutput};
use csm_services::import_source;
use csm_services::links;
use csm_services::list_loader::{self, LoadError};
use csm_services::paths;
use csm_services::sticker_list::Entry;
use csm_services::update;
use slint::ComponentHandle;

use crate::app::{Activity, App, ToastAction, post, spawn, with};
use crate::results::stamp_of;
use crate::*;

/// 等着添加的文件；一次只处理一批，后来的排队
#[derive(Default)]
pub struct Inbox {
    paths: Vec<PathBuf>,
    timer: slint::Timer,
}

#[derive(Clone, Copy, PartialEq)]
enum Purpose {
    Add,
    Import,
    Restore,
}

/// 载入好的一张：贴纸、素材文件的修改时间和大小
type Loaded = (StickerTask, Option<(i64, u64)>);

#[derive(Default)]
struct Tally {
    /// 每个打不开的文件和原因
    failed: Vec<String>,
    last_bad: String,
    missing: usize,
}

impl App {
    /// 占用后台事项的位置；已有别的在做时返回 None
    pub fn begin(&mut self, text: String) -> Option<Cancel> {
        if let Some(a) = &self.activity {
            let text = tr!("{what}，请稍后再试", what = a.text.trim_end_matches('…'));
            self.toast(text);
            return None;
        }
        let cancel = cancel_flag();
        self.activity = Some(Activity { text, progress: 0.0, cancel: cancel.clone() });
        self.touch();
        Some(cancel)
    }

    pub fn report(&mut self, text: Option<String>, progress: f32) {
        if let Some(a) = &mut self.activity {
            if let Some(text) = text {
                a.text = text;
            }
            a.progress = progress;
            let m = self.ui.global::<Main>();
            m.set_activity(a.text.as_str().into());
            m.set_activity_progress(progress);
        }
    }

    pub fn finish(&mut self) {
        self.activity = None;
        self.touch();
        self.next_in_inbox();
    }

    pub fn stop_activity(&mut self) {
        if let Some(a) = &self.activity {
            a.cancel.store(true, Ordering::Relaxed);
            self.report(Some(tr!("正在停止…")), 0.0);
        }
    }

    // ------------------------------------------------------------ 添加

    fn dialog(&self) -> rfd::AsyncFileDialog {
        let mut d = rfd::AsyncFileDialog::new().set_parent(&self.ui.window().window_handle());
        if let Some(dir) = &self.last_dir {
            d = d.set_directory(dir);
        }
        d
    }

    pub fn pick_files(&mut self) {
        let mut all = open_file_filter();
        all.extend(["zip", "json"]);
        let dialog =
            self.dialog().set_title(tr!("添加视频、动图或图片")).add_filter(tr!("支持的文件"), &all).add_filter(tr!("所有文件"), &["*"]);
        slint::spawn_local(async move {
            if let Some(files) = dialog.pick_files().await {
                let paths: Vec<PathBuf> = files.iter().map(|f| f.path().to_path_buf()).collect();
                with(move |a| {
                    a.last_dir = paths.first().and_then(|p| p.parent()).map(Path::to_path_buf);
                    a.add_paths(paths);
                });
            }
        })
        .expect("事件循环未运行");
    }

    /// 选一个文件夹，然后在界面线程上继续
    pub fn choose_folder(&mut self, title: String, start: Option<PathBuf>, then: impl FnOnce(&mut App, PathBuf) + 'static) {
        if let Some(dir) = scripted_choice() {
            return then(self, dir);
        }
        let mut dialog = self.dialog().set_title(title);
        if let Some(dir) = start.filter(|d| d.is_dir()) {
            dialog = dialog.set_directory(dir);
        }
        slint::spawn_local(async move {
            if let Some(dir) = dialog.pick_folder().await {
                with(move |a| then(a, dir.path().to_path_buf()));
            }
        })
        .expect("事件循环未运行");
    }

    pub fn pick_folder(&mut self) {
        self.choose_folder(tr!("添加文件夹"), None, |a, dir| {
            a.last_dir = Some(dir.clone());
            a.add_paths(vec![dir]);
        });
    }

    /// 粘贴复制的文件、剪贴板里的图片，或文字里的链接
    pub fn paste(&mut self) {
        let Ok(mut board) = arboard::Clipboard::new() else { return };
        if let Ok(files) = board.get().file_list()
            && !files.is_empty()
        {
            self.add_paths(files);
            return;
        }
        let Ok(image) = board.get_image() else {
            let links = board.get_text().map(|t| links::extract(&t)).unwrap_or_default();
            if links.is_empty() {
                self.toast(tr!("剪贴板中没有文件、图片或链接"));
            } else {
                self.paste_links(links);
            }
            return;
        };
        self.paste_picture(stills::Picture { width: image.width as u32, height: image.height as u32, rgba: image.bytes.into_owned() });
    }

    pub fn paste_picture(&mut self, picture: stills::Picture) {
        let dir = self.data_dir.join(crate::prefs::PASTED_DIR);
        spawn("粘贴图片", move || {
            let file = dir.join(format!("{}.png", tr!("粘贴的图片 {time}", time = csm_services::now_stamp())));
            let saved = std::fs::create_dir_all(&dir).map_err(|e| e.to_string()).and_then(|()| picture.save_png(&file));
            post(move |a| match saved {
                Ok(()) => a.add_paths(vec![file]),
                Err(e) => a.warn(tr!("无法保存图片: {error}", error = e)),
            });
        });
    }

    /// 拖进来的文件：系统逐个报告，稍等一下凑齐
    pub fn dropped(&mut self, path: PathBuf) {
        self.inbox.paths.push(path);
        self.inbox.timer.start(slint::TimerMode::SingleShot, Duration::from_millis(40), || with(App::next_in_inbox));
    }

    pub fn add_paths(&mut self, paths: Vec<PathBuf>) {
        self.inbox.paths.extend(paths.into_iter().map(|p| std::path::absolute(&p).unwrap_or(p)));
        self.next_in_inbox();
    }

    fn next_in_inbox(&mut self) {
        if self.activity.is_some() || !self.session_ready || self.inbox.paths.is_empty() {
            return;
        }
        // 清单要单独导入，其余的合并成一批
        let is_list = |p: &PathBuf| is_import_file(p) || (p.is_dir() && import_source::find_manifest_in(p).is_some());
        if let Some(i) = self.inbox.paths.iter().position(is_list) {
            let path = self.inbox.paths.remove(i);
            self.import(path);
            return;
        }
        let paths = std::mem::take(&mut self.inbox.paths);
        let Some(cancel) = self.begin(tr!("正在添加…")) else { return };
        spawn("扫描素材", move || {
            let (mut files, mut skipped) = (Vec::new(), 0);
            for path in &paths {
                if path.is_dir() {
                    scan(path, &mut files, &cancel);
                } else if is_supported_media(path) {
                    files.push(path.clone());
                } else {
                    skipped += 1;
                }
            }
            let entries = files
                .iter()
                .map(|f| Entry {
                    task: StickerTask { input_path: f.to_string_lossy().into_owned(), ..Default::default() },
                    ..Default::default()
                })
                .collect();
            load(entries, None, Purpose::Add, skipped, &cancel);
        });
    }

    fn import(&mut self, path: PathBuf) {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let Some(cancel) = self.begin(tr!("正在导入 {name}", name = name)) else { return };
        let cache = paths::import_cache_dir(&self.data_dir);
        spawn("导入", move || {
            let mut progress = |f: f64| post(move |a| a.report(None, f as f32));
            match import_source::prepare(&path, &cache, &cancel, &mut progress) {
                Ok(p) if p.list.entries.is_empty() => post(|a| {
                    a.warn(tr!("列表中没有贴纸"));
                    a.finish();
                }),
                Ok(p) => load(p.list.entries, Some(p.base_dir), Purpose::Import, 0, &cancel),
                Err(e) => {
                    let stopped = cancel.load(Ordering::Relaxed);
                    post(move |a| {
                        if !stopped {
                            a.warn(tr!("无法导入 {name}: {error}", name = name, error = e));
                        }
                        a.finish();
                    });
                }
            }
        });
    }

    /// 启动时恢复上次的列表
    pub fn restore(&mut self) {
        let session = self.session();
        let Some(cancel) = self.begin(tr!("正在打开上次的列表…")) else { return };
        spawn("恢复列表", move || {
            let entries = session.lock().load();
            match entries {
                Ok(entries) => load(entries, None, Purpose::Restore, 0, &cancel),
                Err(e) => {
                    post(move |a| a.warn(e));
                    load(Vec::new(), None, Purpose::Restore, 0, &cancel);
                }
            }
        });
    }

    fn receive(&mut self, batch: Vec<Loaded>, purpose: Purpose, group: &str) {
        let fresh = self.doc.tasks().is_empty();
        let mut tasks = Vec::with_capacity(batch.len());
        for (task, stamp) in batch {
            self.stamps.insert(task.input_path.clone(), stamp);
            tasks.push(Arc::new(task));
        }
        let first = tasks.first().map(|t| t.id.clone());
        match purpose {
            // 恢复上次的列表不算一步操作
            Purpose::Restore => self.doc.replace_silently(|list| list.extend(tasks)),
            _ => drop(self.doc.edit(tr!("添加贴纸"), Some(group), |list| list.extend(tasks))),
        }
        if fresh || self.select.ids.is_empty() {
            self.select.set_single(first);
        }
        self.changed();
    }

    fn loaded(&mut self, count: usize, tally: Tally, purpose: Purpose, skipped: usize, stopped: bool) {
        self.doc.end_group();
        self.session_ready = true;
        for f in &tally.failed {
            self.note(f);
        }
        let mut problems = Vec::new();
        match tally.failed.len() {
            0 => {}
            1 => problems.push(tr!("“{name}”无法打开", name = tally.last_bad)),
            n => problems.push(tr!("{n} 个无法打开", n = n)),
        }
        if tally.missing > 0 {
            problems.push(tr!("{n} 个找不到原文件", n = tally.missing));
        }
        if skipped > 0 {
            problems.push(tr!("{n} 个格式不受支持", n = skipped));
        }
        let detail = problems.join(&tr!("，"));
        match purpose {
            Purpose::Restore => {
                if !detail.is_empty() {
                    self.warn(tr!("上次的列表中，{detail}", detail = detail));
                }
            }
            _ if stopped => self.toast(tr!("已停止，添加了 {n} 张", n = count)),
            _ if count == 0 && detail.is_empty() => self.toast(tr!("未找到视频或图片")),
            _ if count == 0 => self.explain(tr!("未添加：{detail}", detail = detail)),
            _ if detail.is_empty() => self.undoable(tr!("已添加 {n} 张", n = count)),
            _ => self.explain(tr!("已添加 {n} 张；{detail}", n = count, detail = detail)),
        }
        if purpose != Purpose::Restore && count > 0 {
            // 看得见刚加进来的
            if let Some(t) = self.doc.tasks().get(self.doc.tasks().len() - count) {
                self.select.set_single(Some(t.id.clone()));
            }
            self.filter = 0;
            slint::Timer::single_shot(Duration::from_millis(60), || {
                with(|a| {
                    if let Some(id) = a.select.current.clone() {
                        a.reveal_id(&id);
                    }
                })
            });
        }
        self.finish();
    }

    /// 给找不到原文件的贴纸重新指定文件，同一个文件的其他片段一起改
    pub fn relink(&mut self, id: &str) {
        let Some(old) = self.doc.get(id).map(|t| t.input_path.clone()) else { return };
        if let Some(path) = scripted_choice() {
            return relink_to(old, path);
        }
        let dialog = self.dialog().set_title(tr!("选择原文件")).add_filter(tr!("支持的文件"), &open_file_filter());
        slint::spawn_local(async move {
            if let Some(file) = dialog.pick_file().await {
                relink_to(old, file.path().to_path_buf());
            }
        })
        .expect("事件循环未运行");
    }

    // ------------------------------------------------------------ 导出

    /// 导出素材本身，给别人或以后继续编辑用。`trimmed`：按片段和裁切切好
    pub fn export(&mut self, trimmed: bool) {
        if self.doc.tasks().is_empty() {
            return;
        }
        let dir = self.settings.output_root();
        if !trimmed && !self.settings.output_as_zip {
            self.choose_folder(tr!("选择导出位置"), Some(dir), move |a, dir| a.export_to(trimmed, dir));
        } else {
            self.export_to(trimmed, dir);
        }
    }

    fn export_to(&mut self, trimmed: bool, dest_dir: PathBuf) {
        let Some(cancel) = self.begin(tr!("正在导出…")) else { return };
        let settings = ExportSettings { as_zip: self.settings.output_as_zip, dest_dir, work_root: self.data_dir.join("work") };
        let jobs: Vec<ExportJob> = self
            .doc
            .tasks()
            .iter()
            .enumerate()
            .map(|(i, t)| ExportJob {
                task: (**t).clone(),
                file_name: sticker_file_name(i + 1, &t.emoji, t.output_extension(self.settings.output_mode)),
                target_dir: self.target_dir(t),
            })
            .collect();
        spawn("导出", move || {
            let (total, done) = (jobs.len(), AtomicUsize::new(0));
            let on_event = |e: ExportEvent| match e {
                ExportEvent::Finished { .. } => {
                    let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                    let text = tr!("正在导出 {done} / {total}", done = n, total = total);
                    post(move |a| a.report(Some(text), n as f32 / total as f32));
                }
                ExportEvent::Progress { percent, .. } => {
                    let at = (done.load(Ordering::Relaxed) as f32 + f32::from(percent) / 100.0) / total as f32;
                    post(move |a| a.report(None, at));
                }
                ExportEvent::Packaging { text } => post(move |a| a.report(Some(text), 1.0)),
                ExportEvent::Started { .. } => {}
            };
            let summary = if trimmed {
                let flag = cancel.clone();
                let trim = move |t: &StickerTask, work: &Path, base: &Path, progress: &dyn Fn(u8, &str)| {
                    let r = export::trim(t, work, base, &flag, progress).map_err(|e| e.to_string())?;
                    Ok(TrimOutput { file: r.file, extension: r.extension, is_source_copy: r.is_source_copy, note: r.note })
                };
                exporter::export_trimmed(&jobs, &settings, &trim, &cancel, &on_event)
            } else {
                exporter::export_sources(&jobs, &settings, &cancel, &on_event)
            };
            post(move |a| a.exported(summary));
        });
    }

    fn exported(&mut self, s: ExportSummary) {
        s.log_lines.iter().for_each(|l| self.note(l));
        let bad = s.failed + s.missing;
        match s.locations.first().cloned() {
            Some(place) => {
                self.last_output = Some(place.clone());
                let text = if bad > 0 {
                    tr!("已导出 {n} 项，{bad} 项失败，详情见日志", n = s.exported, bad = bad)
                } else {
                    tr!("已导出 {n} 项", n = s.exported)
                };
                self.offer(text, tr!("打开位置"), ToastAction::Reveal(place));
            }
            None if s.cancelled > 0 => self.toast(tr!("已停止导出")),
            None => self.warn(s.log_lines.last().cloned().unwrap_or_else(|| tr!("导出失败"))),
        }
        self.finish();
    }

    // ------------------------------------------------------------ AI

    /// 顶栏按钮：给还没有表情的配上
    pub fn ai_missing(&mut self) {
        let ids: Vec<String> = self.doc.tasks().iter().filter(|t| t.emoji.is_empty()).map(|t| t.id.clone()).collect();
        if ids.is_empty() {
            self.offer(tr!("全部贴纸均已设置表情"), tr!("全部重选"), ToastAction::AiAll);
        } else {
            self.start_ai(ids);
        }
    }

    pub fn start_ai(&mut self, ids: Vec<String>) {
        let s = &self.settings;
        let config =
            AiConfig { base_url: s.ai_base_url.clone(), model: s.ai_model.clone(), prompt: s.ai_prompt.clone(), ..Default::default() };
        let tasks: Vec<StickerTask> = self.doc.tasks().iter().filter(|t| ids.contains(&t.id)).map(|t| (**t).clone()).collect();
        if tasks.is_empty() {
            return;
        }
        let total = tasks.len();
        let Some(cancel) = self.begin(tr!("正在识别 0 / {total}", total = total)) else { return };
        let secrets = self.secrets.clone();
        let group = format!("ai-{}", uuid::Uuid::new_v4());
        spawn("AI 识别", move || {
            let config = AiConfig { api_key: secrets.get().ok().flatten().unwrap_or_default(), ..config };
            if let Err(e) = ai::validate(&config) {
                post(move |a| {
                    a.finish();
                    a.open_settings(3);
                    a.ui.global::<Prefs>().set_ai_note(e.into());
                    a.ui.global::<Prefs>().set_ai_ok(false);
                });
                return;
            }
            let grab = |t: &StickerTask| stills::ai_image(t, &cancel).map_err(|e| e.to_string());
            let (mut done, mut problem) = (0, String::new());
            let summary = ai::match_batch(&tasks, &config, &grab, ai::DEFAULT_CONCURRENCY, &cancel, &mut |event| {
                let AiEvent::Finished { task_id, result } = event else { return };
                done += 1;
                let (n, group) = (done, group.clone());
                if let Err(e) = &result {
                    problem = e.clone();
                }
                post(move |a| {
                    a.report(Some(tr!("正在识别 {done} / {total}", done = n, total = total)), n as f32 / total as f32);
                    let name = a.doc.get(&task_id).map(|t| t.info.file_name.clone()).unwrap_or_default();
                    match result {
                        Ok(emoji) if !emoji.is_empty() => {
                            if a.doc.update(tr!("AI 选表情"), Some(&group), &[task_id], |t| t.emoji = emoji.clone()) {
                                a.changed();
                            }
                        }
                        Ok(_) => a.note(tr!("{name}: AI 未返回可用的表情", name = name)),
                        Err(e) => a.note(tr!("{name}: {error}", name = name, error = e)),
                    }
                });
            });
            post(move |a| {
                a.doc.end_group();
                if summary.matched == 0 && summary.failed > 0 {
                    a.show_ai_problem(problem);
                } else if summary.matched > 0 {
                    let rest = summary.failed + summary.empty;
                    a.undoable(if rest > 0 {
                        tr!("已设置 {n} 张，{rest} 张无结果", n = summary.matched, rest = rest)
                    } else {
                        tr!("已设置 {n} 张贴纸的表情", n = summary.matched)
                    });
                } else {
                    a.toast(if summary.cancelled { tr!("已停止") } else { tr!("AI 未返回可用的表情") });
                }
                a.finish();
            });
        });
    }

    fn show_ai_problem(&mut self, error: String) {
        self.offer(tr!("AI 识别失败: {error}", error = error), tr!("检查设置"), ToastAction::AiSettings);
    }

    // ------------------------------------------------------------ 更新

    /// `asked`：用户主动点的，没有新版本也要说一声
    pub fn check_update(&mut self, asked: bool) {
        let prefs = self.ui.global::<Prefs>();
        if asked {
            prefs.set_update_note(tr!("正在检查…").into());
        }
        spawn("检查更新", move || {
            let result = update::check(env!("CSM_VERSION"));
            post(move |a| {
                let text = match &result {
                    Ok(Some(r)) => {
                        a.update_url = r.page_url.clone();
                        a.main().set_update_text(tr!("新版本 {version}", version = r.version).into());
                        a.note(tr!("有新版本 {version}", version = r.version));
                        tr!("有新版本 {version}，可在主界面下载", version = r.version)
                    }
                    Ok(None) => tr!("已是最新版本"),
                    Err(e) => tr!("检查更新失败: {error}", error = e),
                };
                if asked {
                    a.ui.global::<Prefs>().set_update_note(text.into());
                }
            });
        });
    }
}

/// 按名称顺序找出文件夹里所有支持的文件
fn relink_to(old: String, path: PathBuf) {
    spawn("重新指定原文件", move || {
        let (info, stamp) = (probe::probe(&path), stamp_of(&path.to_string_lossy()));
        post(move |a| match info {
            Ok(info) => {
                let ids: Vec<String> = a.doc.tasks().iter().filter(|t| t.input_path == old).map(|t| t.id.clone()).collect();
                let new = path.to_string_lossy().into_owned();
                a.stamps.insert(new.clone(), stamp);
                if a.doc.update(tr!("重新指定原文件"), None, &ids, |t| (t.input_path, t.info) = (new.clone(), info.clone())) {
                    a.undoable(tr!("已更新 {n} 张贴纸的原文件位置", n = ids.len()));
                    a.changed();
                }
            }
            Err(e) => a.warn(tr!("无法打开该文件: {error}", error = e)),
        });
    });
}

/// 调试脚本预先给出的选择，代替系统的文件对话框
fn scripted_choice() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    return crate::script::take_answer();
    #[cfg(not(debug_assertions))]
    None
}

fn scan(dir: &Path, out: &mut Vec<PathBuf>, cancel: &Cancel) {
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    let mut items: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().collect();
    items.sort_by_key(|e| e.file_name().to_string_lossy().to_lowercase());
    for item in items {
        let path = item.path();
        // 不跟随目录链接，避免绕圈
        if item.file_type().is_ok_and(|t| t.is_dir()) {
            scan(&path, out, cancel);
        } else if is_supported_media(&path) {
            out.push(path);
        }
    }
}

/// 并行解析，按原来的先后一批批交给界面
fn load(entries: Vec<Entry>, base: Option<PathBuf>, purpose: Purpose, skipped: usize, cancel: &Cancel) {
    let total = entries.len();
    let group = format!("load-{}", uuid::Uuid::new_v4());
    let (send, receive) = mpsc::channel::<(usize, Result<Loaded, LoadError>)>();
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 6);
    let (mut count, mut tally) = (0, Tally::default());
    std::thread::scope(|scope| {
        for _ in 0..workers.min(total) {
            let (send, entries, base, next) = (send.clone(), &entries, base.as_deref(), &next);
            scope.spawn(move || {
                while !cancel.load(Ordering::Relaxed) {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(entry) = entries.get(i) else { break };
                    let _ = send.send((i, load_one(entry, base, purpose)));
                }
            });
        }
        drop(send);
        let (mut early, mut expected) = (BTreeMap::new(), 0);
        let (mut batch, mut last) = (Vec::new(), Instant::now());
        let flush = |batch: &mut Vec<Loaded>, at: usize| {
            let (batch, group) = (std::mem::take(batch), group.clone());
            let text = (purpose != Purpose::Restore).then(|| tr!("正在添加 {done} / {total}", done = at, total = total));
            post(move |a| {
                a.report(text, at as f32 / total.max(1) as f32);
                if !batch.is_empty() {
                    a.receive(batch, purpose, &group);
                }
            });
        };
        for (i, result) in receive {
            early.insert(i, result);
            while let Some(result) = early.remove(&expected) {
                expected += 1;
                match result {
                    Ok(item) => {
                        count += 1;
                        tally.missing += usize::from(item.1.is_none());
                        batch.push(item);
                    }
                    Err(LoadError::Missing(_)) => tally.missing += 1,
                    Err(LoadError::Failed(e)) => {
                        let path = &entries[expected - 1].task.input_path;
                        tally.last_bad = std::path::Path::new(path).file_name().unwrap_or_default().to_string_lossy().into_owned();
                        tally.failed.push(tr!("无法打开 {name}: {error}", name = path, error = e));
                    }
                }
            }
            if last.elapsed() > Duration::from_millis(70) {
                last = Instant::now();
                flush(&mut batch, expected);
            }
        }
        flush(&mut batch, expected);
    });
    let stopped = cancel.load(Ordering::Relaxed);
    post(move |a| a.loaded(count, tally, purpose, skipped, stopped));
}

fn load_one(entry: &Entry, base: Option<&Path>, purpose: Purpose) -> Result<Loaded, LoadError> {
    match list_loader::load(entry, base, &probe::probe) {
        Ok(task) => {
            let stamp = stamp_of(&task.input_path);
            Ok((task, stamp))
        }
        // 上次的贴纸找不到原文件（移动硬盘没插等）时留在列表里，不丢掉编辑成果
        Err(LoadError::Missing(_)) if purpose == Purpose::Restore && entry.has_media => {
            let mut task = entry.task.clone();
            task.id = StickerTask::new_id();
            let path = Path::new(&task.input_path);
            task.info.file_name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            task.info.file_size = entry.media_file_size;
            task.info.is_video = matches!(classify(path), MediaKind::Video | MediaKind::AnimatedImage) || task.info.duration > 0.0;
            Ok((task, None))
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use csm_services::session::SessionStore;

    #[test]
    fn missing_originals_survive_every_restart() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("clip.mp4");
        let mut task = StickerTask { input_path: file.to_string_lossy().into_owned(), emoji: "😀".into(), ..Default::default() };
        task.info.file_name = "clip.mp4".into();
        (task.info.width, task.info.height, task.info.duration) = (640, 480, 5.0);
        (task.info.is_video, task.info.file_size) = (true, 1000);
        let mut store = SessionStore::new(dir.path().join("session.json"));
        for _ in 0..3 {
            store.save(std::slice::from_ref(&task)).unwrap();
            let entries = store.load().unwrap();
            assert_eq!(entries.len(), 1);
            let (loaded, stamp) = load_one(&entries[0], None, Purpose::Restore).expect("应该留在列表里");
            assert!(stamp.is_none() && loaded.info.is_video);
            assert_eq!((loaded.emoji.as_str(), loaded.info.duration), ("😀", 5.0));
            task = loaded;
        }
    }
}
