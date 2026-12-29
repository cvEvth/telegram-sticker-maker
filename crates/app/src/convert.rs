//! 转换队列。只转没有现成结果的；转换时可以继续编辑，改过的会用新参数补转。

use std::collections::{HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Timer, TimerMode};
use tsm_core::format::format_bytes;
use tsm_core::model::StickerTask;
use tsm_core::output_naming::{split_into_sets, sticker_file_name};
use tsm_core::spec::OutputMode;
use tsm_core::tr;
use tsm_media::encoder::{self, Encoded, Request};
use tsm_media::sheet::{Shared, Tile};
use tsm_media::{Cancel, Error, cancel_flag, upscale};
use tsm_services::packager::{self, Item, Packaged};
use tsm_services::upscaler;

use crate::app::{App, ToastAction, post, spawn, with};
use crate::grid::Status;
use crate::pool::Pool;
use crate::prefs::UPSCALED_DIR;
use crate::results::{stamp_of, upscale_key};
use crate::*;

/// 改完停手这么久才去转，拖动裁切框时不会反复重来
const SETTLE: Duration = Duration::from_millis(1200);

struct Job {
    /// 属于哪张贴纸
    id: String,
    cancel: Cancel,
    progress: f32,
    /// 占用的份额：拼图的一块只有 100 像素、不用解码，算一份，其他算两份
    weight: usize,
}

struct Batch {
    /// None 表示整个列表
    only: Option<Vec<String>>,
    started: Instant,
    done: usize,
    failed: usize,
    stopping: bool,
}

pub struct BatchProgress {
    pub fraction: f32,
    pub text: String,
}

pub struct Converter {
    pool: Pool,
    parallel: usize,
    threads: i32,
    /// 结果 → 正在转换它的任务；拼图的每一块各是一个
    jobs: HashMap<String, Job>,
    /// 正在转的拼图 → 各块共用的画面，转完就放掉
    sheets: HashMap<String, Arc<Shared>>,
    /// 参数 → 失败原因；改了参数自然就不算失败了
    failures: HashMap<String, String>,
    /// 本次运行中转换成功过的贴纸
    done_before: HashSet<String>,
    batch: Option<Batch>,
    /// 用户想看成品的那一张
    wanted: Option<String>,
    /// 贴纸最近一次参数变化的时刻
    edits: HashMap<String, (String, Option<Instant>)>,
    pub packaging: bool,
    retry: Timer,
}

impl Converter {
    pub fn new() -> Self {
        // 实测并行 4 个已接近最快，再多只会多占内存
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        let parallel = (cores / 4).clamp(1, 4);
        Self {
            pool: Pool::new("转换", parallel * 2),
            parallel,
            threads: (cores / parallel).clamp(1, 8) as i32,
            jobs: HashMap::new(),
            sheets: HashMap::new(),
            failures: HashMap::new(),
            done_before: HashSet::new(),
            batch: None,
            wanted: None,
            edits: HashMap::new(),
            packaging: false,
            retry: Timer::default(),
        }
    }

    pub fn failure(&self, parts: &[String]) -> Option<&str> {
        parts.iter().find_map(|k| self.failures.get(k)).map(String::as_str)
    }
    pub fn was_done(&self, id: &str) -> bool {
        self.done_before.contains(id)
    }
    pub fn is_queued(&self, id: &str) -> bool {
        self.batch.as_ref().is_some_and(|b| !b.stopping && b.covers(id))
    }
    pub fn is_busy(&self) -> bool {
        self.batch.is_some()
    }

    pub fn stop(&mut self) {
        self.batch = None;
        self.wanted = None;
        self.jobs.values().for_each(|j| j.cancel.store(true, Ordering::Relaxed));
    }

    /// 记下参数变化的时刻；刚改过的先不转
    fn settled(&mut self, id: &str, key: &str) -> bool {
        match self.edits.get_mut(id) {
            Some((known, at)) => {
                if known != key {
                    (*known, *at) = (key.to_owned(), Some(Instant::now()));
                }
                at.is_none_or(|t| t.elapsed() >= SETTLE)
            }
            None => {
                self.edits.insert(id.to_owned(), (key.to_owned(), None));
                true
            }
        }
    }
}

impl Batch {
    fn covers(&self, id: &str) -> bool {
        self.only.as_ref().is_none_or(|ids| ids.iter().any(|i| i == id))
    }
}

impl App {
    /// 主按钮：开始或停止
    pub fn start_or_stop(&mut self) {
        if self.converter.batch.is_some() { self.stop_batch() } else { self.start_batch(None) }
    }

    /// 转换并输出。`only` 为 None 时处理整个列表
    pub fn start_batch(&mut self, only: Option<Vec<String>>) {
        if self.converter.batch.is_some() || self.converter.packaging || self.doc.tasks().is_empty() {
            return;
        }
        let batch = Batch { only, started: Instant::now(), done: 0, failed: 0, stopping: false };
        // 重新开始时，之前失败的再试一次；素材文件也重新核对
        let paths: HashSet<String> = self.doc.tasks().iter().filter(|t| batch.covers(&t.id)).map(|t| t.input_path.clone()).collect();
        let keys: Vec<String> = self.doc.tasks().iter().filter(|t| batch.covers(&t.id)).flat_map(|t| self.parts_of(t)).collect();
        keys.iter().for_each(|k| drop(self.converter.failures.remove(k)));
        self.converter.batch = Some(batch);
        self.converter.edits.clear();
        platform::keep_awake(true);
        self.note(tr!("开始转换"));
        self.touch();
        spawn("核对素材", move || {
            let stamps: Vec<_> = paths.into_iter().map(|p| (stamp_of(&p), p)).map(|(s, p)| (p, s)).collect();
            post(move |a| {
                a.stamps.extend(stamps);
                a.touch();
            });
        });
    }

    pub fn stop_batch(&mut self) {
        self.converter.stop();
        platform::keep_awake(false);
        self.toast(tr!("已停止，已完成的结果已保留"));
        self.touch();
    }

    /// 单独生成一张的成品，用来在右侧预览
    pub fn want_result(&mut self, id: &str) {
        let Some(s) = self.status_of(id) else { return };
        if s.is_todo() && s.state != CardState::Running && self.converter.wanted.as_deref() != Some(id) {
            self.converter.wanted = Some(id.to_owned());
            self.touch();
        }
    }

    pub fn retry(&mut self, id: &str) {
        if let Some(s) = self.status_of(id) {
            let parts = s.parts.clone();
            parts.iter().for_each(|k| drop(self.converter.failures.remove(k)));
            self.refresh_status();
            self.want_result(id);
        }
    }

    /// 正在转换时的总进度；没有任何一块在转时为 None
    pub fn progress_of(&self, parts: &[String]) -> Option<f32> {
        let running: Vec<f32> = parts.iter().filter_map(|k| self.converter.jobs.get(k)).map(|j| j.progress).collect();
        let done = parts.iter().filter(|k| self.results.get(k).is_some()).count();
        (!running.is_empty()).then(|| (done as f32 + running.iter().sum::<f32>()) / parts.len() as f32)
    }

    /// 给空闲的线程派活；全部做完就输出
    pub fn pump(&mut self) {
        // 参数已经变了或被移除的，不用再转下去
        for (key, job) in &self.converter.jobs {
            if self.doc.index_of(&job.id).is_none_or(|i| !self.status[i].parts.contains(key)) {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
        let mut unsettled = false;
        // 第几张的第几块
        let mut waiting: Vec<(usize, usize)> = Vec::new();
        for i in 0..self.status.len() {
            let (id, s) = (self.doc.tasks()[i].id.clone(), &self.status[i]);
            let asked = self.converter.wanted.as_deref() == Some(&id);
            let ready = self.converter.settled(&id, &s.key.clone());
            // 拼图有一块失败了，剩下的就先不转
            if !s.is_todo() || self.converter.failure(&s.parts).is_some() || !(asked || self.converter.is_queued(&id)) {
                continue;
            }
            let left = |k: &String| self.results.get(k).is_none() && !self.converter.jobs.contains_key(k);
            let left: Vec<(usize, usize)> = s.parts.iter().enumerate().filter(|(_, k)| left(k)).map(|(n, _)| (i, n)).collect();
            if left.is_empty() {
                continue;
            }
            if !ready {
                unsettled = true;
            } else if asked {
                waiting.splice(0..0, left);
            } else {
                waiting.extend(left);
            }
        }
        let mut free = (self.converter.parallel * 2).saturating_sub(self.converter.jobs.values().map(|j| j.weight).sum());
        let mut started = 0;
        for &(i, part) in &waiting {
            let weight = if self.status[i].parts.len() > 1 { 1 } else { 2 };
            if weight > free {
                break;
            }
            free -= weight;
            started += 1;
            self.launch(i, part, weight);
        }
        let (jobs, status) = (&self.converter.jobs, &self.status);
        let used = |key: &String| {
            let running = |s: &Status| s.parts.iter().any(|p| jobs.contains_key(p));
            waiting[started..].iter().any(|(i, _)| status[*i].key == *key) || status.iter().any(|s| s.key == *key && running(s))
        };
        self.converter.sheets.retain(|key, _| used(key));
        // 要看的那张已经全部派出去了
        let wanted = self.converter.wanted.as_ref().and_then(|id| self.doc.index_of(id));
        if !unsettled && wanted.is_none_or(|w| waiting[started..].iter().all(|(i, _)| *i != w)) {
            self.converter.wanted = None;
        }
        if unsettled {
            self.converter.retry.start(TimerMode::SingleShot, SETTLE / 2, || with(App::touch));
        }
        if started > 0 {
            self.touch();
        } else if waiting.is_empty() && !unsettled && self.converter.batch.is_some() {
            let busy = self.converter.jobs.values().any(|j| self.converter.is_queued(&j.id));
            if !busy {
                self.finish_batch();
            }
        }
    }

    fn launch(&mut self, index: usize, part: usize, weight: usize) {
        let mut task = self.doc.tasks()[index].clone();
        let key = self.status[index].parts[part].clone();
        // 两张一模一样的贴纸共用一份结果
        if self.converter.jobs.contains_key(&key) {
            return;
        }
        // 拼图的各块共用一份画面
        let tiling = self.tiling(&task);
        let shared = tiling.map(|m| {
            task = Arc::new(m.whole(&task));
            self.converter.sheets.entry(self.status[index].key.clone()).or_default().clone()
        });
        let cancel = cancel_flag();
        let extension = task.output_extension(self.settings.output_mode);
        let output = self.results.path_for(&key, extension);
        let (mode, threads) = (self.settings.output_mode, self.converter.threads);
        let preset = self.settings.encode_preset;
        let stamp = self.stamps.get(&task.input_path).copied().flatten();
        let enlarge = task.upscale && upscaler::SUPPORTED;
        let (tool, enlarged) = (upscaler::program(&self.tool_dir()), self.data_dir.join(UPSCALED_DIR));
        self.converter.jobs.insert(key.clone(), Job { id: task.id.clone(), cancel: cancel.clone(), progress: 0.0, weight });
        self.converter.pool.run(move || {
            let now = stamp_of(&task.input_path);
            if now != stamp {
                // 素材被改过或删掉了：更新记录，按新的状态重新安排
                post(move |a| {
                    a.converter.jobs.remove(&key);
                    a.stamps.insert(task.input_path.clone(), now);
                    a.touch();
                });
                return;
            }
            let _ = std::fs::create_dir_all(output.parent().unwrap());
            let mut last = Instant::now();
            let name = key.clone();
            let mut report = |progress: f32, _: &str| {
                if last.elapsed() >= Duration::from_millis(90) {
                    last = Instant::now();
                    let name = name.clone();
                    post(move |a| a.job_progress(&name, progress));
                }
            };
            let tile = tiling.zip(shared.as_deref()).map(|(m, shared)| Tile { shared, cols: m.cols, rows: m.rows, index: part });
            let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
                if !enlarge {
                    return encoder::encode(&Request { task: &task, mode, preset, output: &output, threads, tile }, &cancel, &mut report);
                }
                let tool = tool.ok_or_else(|| Error::new(tr!("缺少超分组件，请关闭 AI 超分后重新开启以下载"), 0))?;
                let plan = upscale::plan(&task, mode, tiling.map(|m| (m.cols, m.rows)));
                let name = upscale_key(&task, stamp, plan);
                // 放大通常比编码慢
                let large = upscale::apply(&task, plan, &tool, &enlarged, &name, &cancel, &mut |f| report(0.6 * f, ""))?;
                let request = Request { task: &large, mode, preset, output: &output, threads, tile };
                encoder::encode(&request, &cancel, &mut |f, text| report(0.6 + 0.4 * f, text))
            }));
            let result = match result {
                Ok(Ok(done)) => Ok(done),
                Ok(Err(e)) if e.is_cancelled() => Err(None),
                Ok(Err(e)) => Err(Some(e.to_string())),
                Err(_) => Err(Some(tr!("转换时发生意外错误"))),
            };
            post(move |a| a.job_done(&task, &key, extension, result));
        });
    }

    fn job_progress(&mut self, key: &str, progress: f32) {
        let Some(job) = self.converter.jobs.get_mut(key) else { return };
        job.progress = progress;
        if let Some(i) = self.doc.index_of(&job.id)
            && self.status[i].state == CardState::Running
            && let Some(p) = self.progress_of(&self.status[i].parts)
        {
            self.status[i].progress = p;
        }
        // 只刷新进度，不重算整个列表
        self.sync_grid();
        self.sync_inspector();
        self.sync_progress();
    }

    fn sync_progress(&self) {
        if let Some(b) = self.batch_progress() {
            self.main().set_progress(b.fraction);
            self.main().set_status(b.text.into());
        }
    }

    /// `Err(None)` 表示被取消
    fn job_done(&mut self, task: &Arc<StickerTask>, key: &str, extension: &str, result: Result<Encoded, Option<String>>) {
        self.converter.jobs.remove(key);
        let mut in_batch = self.converter.batch.as_mut().filter(|b| b.covers(&task.id));
        match result {
            Ok(done) => {
                if let Some(b) = &mut in_batch {
                    b.done += 1;
                }
                self.results.insert(key, extension, &done);
                let complete = |s: &Status| s.parts.iter().all(|k| self.results.get(k).is_some());
                if self.status_of(&task.id).is_some_and(complete) {
                    self.converter.done_before.insert(task.id.clone());
                }
                self.note(tr!(
                    "{name} 转换成功（{size}，{detail}）",
                    name = task.info.file_name,
                    size = format_bytes(done.size),
                    detail = done.summary
                ));
            }
            Err(Some(error)) => {
                if let Some(b) = &mut in_batch {
                    b.failed += 1;
                }
                self.note(tr!("{name} 转换失败: {error}", name = task.info.file_name, error = error));
                self.converter.failures.insert(key.to_owned(), error);
            }
            Err(None) => {}
        }
        self.touch();
    }

    pub fn batch_progress(&self) -> Option<BatchProgress> {
        let b = self.converter.batch.as_ref()?;
        let running: f32 = self.converter.jobs.values().filter(|j| b.covers(&j.id)).map(|j| j.progress).sum();
        let todo = self.doc.tasks().iter().zip(&self.status).filter(|(t, s)| b.covers(&t.id) && s.is_todo());
        let left: usize = todo.map(|(_, s)| s.parts.iter().filter(|k| self.results.get(k).is_none()).count()).sum();
        let finished = b.done + b.failed;
        let total = (finished + left).max(1);
        let fraction = ((finished as f32 + running) / total as f32).min(1.0);
        let elapsed = b.started.elapsed().as_secs_f32();
        let mut text = tr!("已完成 {done} / {total}", done = finished, total = total);
        // 刚开始时估不准，先不说
        if fraction > 0.12 && elapsed > 2.0 {
            let seconds = (elapsed / fraction * (1.0 - fraction)).ceil() as i64;
            let rest = if seconds >= 90 { tr!("约 {n} 分钟", n = (seconds + 30) / 60) } else { tr!("约 {n} 秒", n = seconds.max(1)) };
            text = format!("{text} · {rest}");
        }
        Some(BatchProgress { fraction, text })
    }

    // ------------------------------------------------------------ 输出

    fn finish_batch(&mut self) {
        let batch = self.converter.batch.take().expect("没有正在进行的转换");
        platform::keep_awake(false);
        self.results.save();
        // 每张贴纸的文件；拼图有多个
        let (mut items, mut lost, mut failed) = (Vec::<Vec<Item>>::new(), false, 0);
        let mut number = 0;
        for (i, t) in self.doc.tasks().clone().iter().enumerate() {
            let parts = self.status[i].parts.clone();
            let first = number + 1;
            number += parts.len();
            if !batch.covers(&t.id) {
                continue;
            }
            // 拼图缺一块就拼不起来，要么全部输出，要么算失败
            let files: Option<Vec<_>> = parts.iter().map(|k| self.results.verify(k).map(|f| f.0)).collect();
            let crop_radius = if parts.len() > 1 { 0.0 } else { t.crop_radius };
            match files {
                Some(files) => items.push(
                    files
                        .into_iter()
                        .enumerate()
                        .map(|(n, staged_file)| Item {
                            task_id: t.id.clone(),
                            staged_file,
                            file_name: sticker_file_name(first + n, &t.emoji, t.output_extension(self.settings.output_mode)),
                            target_dir: self.target_dir(t),
                            emoji: t.emoji.clone(),
                            keywords: t.keywords.clone(),
                            crop_radius,
                            keep_source: true,
                        })
                        .collect(),
                ),
                None if self.status[i].is_failed() => failed += 1,
                None => lost = true,
            }
        }
        if lost {
            // 结果文件被外部删掉了，补转
            self.converter.batch = Some(batch);
            self.touch();
            return;
        }
        if items.is_empty() {
            self.offer(tr!("{n} 张转换失败", n = failed), tr!("重试"), ToastAction::RetryFailed);
            self.touch();
            return;
        }
        self.converter.packaging = true;
        self.touch();
        let (zip, dir) = (self.settings.output_as_zip, self.settings.effective_output_dir());
        let options = packager::Options { prefix: self.settings.output_mode.prefix().into(), ..Default::default() };
        let limit = self.settings.output_mode.set_limit().filter(|_| self.one_place()).unwrap_or(usize::MAX);
        spawn("打包", move || {
            let sizes: Vec<usize> = items.iter().map(Vec::len).collect();
            let count = sizes.iter().sum();
            let sets: Vec<Vec<Item>> = split_into_sets(&sizes, limit).into_iter().map(|r| items[r].concat()).collect();
            let packed = packager::package_sets(&sets, zip, &dir, &tsm_services::now_stamp(), &options);
            post(move |a| a.packed(packed, count, failed, zip));
        });
    }

    /// 输出都放在一起（分别放到原文件旁边时，每处各是一批，不按包的上限来分）
    pub fn one_place(&self) -> bool {
        self.settings.output_as_zip || !self.settings.save_beside_source
    }

    pub fn target_dir(&self, t: &StickerTask) -> std::path::PathBuf {
        let beside = self.settings.save_beside_source.then(|| std::path::Path::new(&t.input_path).parent()).flatten();
        beside.map_or_else(|| self.settings.effective_output_dir(), Into::into)
    }

    fn packed(&mut self, packed: Packaged, count: usize, failed: usize, zip: bool) {
        self.converter.packaging = false;
        self.touch();
        packed.log_lines.iter().for_each(|l| self.note(l));
        let Some(place) = packed.locations.first().cloned() else {
            self.warn(tr!("输出失败: {error}", error = packed.error));
            return;
        };
        let sets = packed.locations.len();
        self.last_output = Some(place.clone());
        self.call_attention();
        // 一张拼图会做出很多个表情，所以按个数说；失败的按列表里的张数算
        let title = match (self.settings.output_mode, failed) {
            (OutputMode::Emoji, 0) => tr!("已输出 {n} 个表情", n = count),
            (OutputMode::Emoji, _) => tr!("已输出 {n} 个表情，{failed} 张失败", n = count, failed = failed),
            (_, 0) => tr!("已输出 {n} 张贴纸", n = count),
            (_, _) => tr!("已输出 {n} 张贴纸，{failed} 张失败", n = count, failed = failed),
        };
        if !self.settings.show_done_dialog || self.main().get_layer() != Layer::None || self.main().get_page() != 0 {
            self.offer(title, tr!("打开位置"), ToastAction::Reveal(place));
            return;
        }
        let m = self.main();
        m.set_done_title(title.into());
        m.set_done_failed(failed > 0);
        let mode = self.settings.output_mode;
        let telegram = mode.target().is_none();
        let kind = match mode {
            OutputMode::Sticker => tr!("标准贴纸，512 像素"),
            OutputMode::Emoji => tr!("自定义表情，100 像素"),
            _ => format!("{} · {}", mode.name(), mode.size_label()),
        };
        let mut text = if failed > 0 {
            tr!("{kind}。失败项已标红，选中可查看原因并重试。", kind = kind)
        } else if telegram {
            tr!("{kind}，均符合 Telegram 体积限制。", kind = kind)
        } else {
            tr!("{kind}，体积均在上限以内。", kind = kind)
        };
        if let Some(max) = mode.set_limit().filter(|_| self.one_place() && sets > 1) {
            text = format!("{text}\n{}", tr!("单包上限 {max} 个，已拆分为 {n} 份，需分别创建。", max = max, n = sets));
        }
        m.set_done_text(text.into());
        m.set_done_place(place.to_string_lossy().as_ref().into());
        m.set_done_zip(zip);
        m.set_done_quiet(false);
        self.open_layer(Layer::Done);
    }

    /// 窗口不在前面时，让任务栏图标闪一下
    fn call_attention(&self) {
        use slint::winit_030::{WinitWindowAccessor, winit::window::UserAttentionType};
        self.ui.window().with_winit_window(|w| {
            if !w.has_focus() {
                w.request_user_attention(Some(UserAttentionType::Informational));
            }
        });
    }
}
