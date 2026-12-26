//! 导出（不转码）。两个函数都是阻塞的，在工作线程里调用。
//!  - 原片模式：原片 + sticker_list.json（相对路径）
//!  - 已裁切模式：按转换结果命名的已裁切源文件 + stickers.json

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use tsm_core::model::StickerTask;
use tsm_core::output_naming::{timestamped_name, unique_file_name, unique_name};
use tsm_core::tr;

use crate::sticker_list::{self, WriteOptions};
use crate::{absolute_slashed, import_source, native, packager, zip_io};

pub const BUNDLE_PREFIX: &str = "sticker_bundle";
pub const TRIMMED_PREFIX: &str = "TG_Trimmed";

#[derive(Clone, Debug, Default)]
pub struct ExportSettings {
    pub as_zip: bool,
    /// 压缩包所在目录；原片模式不压缩时为用户选的父文件夹
    pub dest_dir: PathBuf,
    /// 已裁切模式的临时文件根目录
    pub work_root: PathBuf,
}

#[derive(Clone, Debug, Default)]
pub struct ExportJob {
    pub task: StickerTask,
    /// 已裁切模式：转换结果的文件名，如 "001_😂.webm"（扩展名按实际结果替换）
    pub file_name: String,
    /// 已裁切模式文件夹输出时的目标目录
    pub target_dir: PathBuf,
}

#[derive(Clone, Debug, Default)]
pub struct ExportSummary {
    /// 生成的压缩包 / 文件夹
    pub locations: Vec<PathBuf>,
    pub log_lines: Vec<String>,
    pub exported: usize,
    pub missing: usize,
    pub failed: usize,
    pub cancelled: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportStatus {
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug)]
pub enum ExportEvent<'a> {
    Started { id: &'a str },
    Progress { id: &'a str, percent: u8, text: String },
    Finished { id: &'a str, status: ExportStatus, text: String, size: u64 },
    Packaging { text: String },
}

/// 剪切闭包的产物
#[derive(Clone, Debug)]
pub struct TrimOutput {
    pub file: PathBuf,
    /// 不带点
    pub extension: String,
    /// file 就是用户的源文件（原样复制，不能移动）
    pub is_source_copy: bool,
    pub note: String,
}

/// 参数：任务、临时目录、输出文件名前缀（不含扩展名）、进度回调(百分比, 文字)。取消时返回 Err 即可
pub type TrimFn<'a> = dyn Fn(&StickerTask, &Path, &Path, &dyn Fn(u8, &str)) -> Result<TrimOutput, String> + 'a;

fn finished<'a>(id: &'a str, status: ExportStatus, text: String, size: u64) -> ExportEvent<'a> {
    ExportEvent::Finished { id, status, text, size }
}

fn copy_replacing(from: &Path, to: &Path) -> bool {
    to.parent().is_none_or(|p| std::fs::create_dir_all(p).is_ok()) && std::fs::copy(from, to).is_ok()
}

/// 导出原片 + 参数清单
pub fn export_sources(
    jobs: &[ExportJob],
    settings: &ExportSettings,
    cancel: &AtomicBool,
    on_event: &dyn Fn(ExportEvent),
) -> ExportSummary {
    let mut summary = ExportSummary::default();
    let now = chrono::Local::now();
    let base_name = timestamped_name(BUNDLE_PREFIX, &now.format("%Y%m%d_%H%M%S").to_string());
    let _ = std::fs::create_dir_all(&settings.dest_dir);
    let out_name = if settings.as_zip { format!("{base_name}.zip") } else { base_name };
    let output = settings.dest_dir.join(unique_file_name(&settings.dest_dir, &out_name));
    if !settings.as_zip && std::fs::create_dir_all(&output).is_err() {
        summary.log_lines.push(tr!("无法创建文件夹 {path}", path = native(&output)));
        for job in jobs {
            on_event(finished(&job.task.id, ExportStatus::Failed, tr!("无法创建导出文件夹"), 0));
        }
        summary.failed = jobs.len();
        return summary;
    }

    // 同一个源文件只复制一次，重名加后缀
    let mut source_rel: HashMap<String, String> = HashMap::new(); // 绝对路径 → sources/xxx
    let mut taken = HashSet::new();
    let mut listed: Vec<StickerTask> = Vec::new();
    let mut entries = Vec::new();

    for job in jobs {
        let id = job.task.id.as_str();
        if cancel.load(Ordering::Relaxed) {
            summary.cancelled += 1;
            on_event(finished(id, ExportStatus::Cancelled, tr!("已取消"), 0));
            continue;
        }
        on_event(ExportEvent::Started { id });
        let input = Path::new(&job.task.input_path);
        let abs = absolute_slashed(input);
        if !input.is_file() {
            summary.missing += 1;
            on_event(finished(id, ExportStatus::Failed, tr!("源文件缺失"), 0));
            continue;
        }
        if let Entry::Vacant(slot) = source_rel.entry(abs) {
            let file_name = input.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let name = unique_name(&file_name, &taken);
            taken.insert(name.to_lowercase());
            let rel = format!("sources/{name}");
            if settings.as_zip {
                entries.push(zip_io::Entry::file(rel.as_str(), input));
            } else {
                on_event(ExportEvent::Progress { id, percent: 10, text: tr!("复制原片...") });
                if !copy_replacing(input, &output.join(&rel)) {
                    summary.failed += 1;
                    on_event(finished(id, ExportStatus::Failed, tr!("复制失败"), 0));
                    continue;
                }
            }
            slot.insert(rel);
        }
        listed.push(job.task.clone());
        summary.exported += 1;
        on_event(finished(id, ExportStatus::Succeeded, tr!("已导出"), crate::mtime_and_size(input).1));
    }

    if listed.is_empty() {
        if !settings.as_zip {
            let _ = std::fs::remove_dir_all(&output);
        }
        return summary;
    }

    let path_for =
        |t: &StickerTask| source_rel.get(&absolute_slashed(Path::new(&t.input_path))).cloned().unwrap_or_default();
    let options = WriteOptions {
        export_mode: "sources",
        exported_at: Some(now.format("%Y-%m-%dT%H:%M:%S").to_string()),
        path_for: Some(&path_for),
        ..Default::default()
    };
    let json = sticker_list::write(&listed, &options);
    let (items, sources) = (listed.len(), source_rel.len());

    if settings.as_zip {
        entries.push(zip_io::Entry::data(import_source::LIST_FILE_NAME, json));
        on_event(ExportEvent::Packaging { text: tr!("正在写入压缩包...") });
        let mut last_percent = None;
        let written = zip_io::write_stored(&output, &entries, cancel, &mut |f| {
            let percent = (f * 100.0) as u8;
            if last_percent != Some(percent) {
                last_percent = Some(percent);
                on_event(ExportEvent::Packaging { text: tr!("正在写入压缩包 {percent}%", percent = percent) });
            }
        });
        if let Err(error) = written {
            summary.log_lines.push(tr!("打包失败: {error}", error = error));
            let stopped = cancel.load(Ordering::Relaxed);
            for t in &listed {
                let (status, text) = if stopped {
                    (ExportStatus::Cancelled, tr!("已取消"))
                } else {
                    (ExportStatus::Failed, tr!("打包失败"))
                };
                on_event(finished(&t.id, status, text, 0));
            }
            if stopped {
                summary.cancelled += summary.exported;
            } else {
                summary.failed += summary.exported;
            }
            summary.exported = 0;
            return summary;
        }
        summary.log_lines.push(tr!(
            "已打包 {items} 项（{sources} 个原片）: {path}",
            items = items,
            sources = sources,
            path = native(&output)
        ));
    } else {
        let list_path = output.join(import_source::LIST_FILE_NAME);
        if crate::atomic_write(&list_path, &json).is_err() {
            summary.log_lines.push(tr!("无法写入 {path}", path = native(&list_path)));
        }
        summary.log_lines.push(tr!(
            "已导出 {items} 项（{sources} 个原片）到: {path}",
            items = items,
            sources = sources,
            path = native(&output)
        ));
    }
    summary.locations.push(output);
    summary
}

/// 导出已裁切的转换前文件；实际剪切由 `trim` 完成
pub fn export_trimmed(
    jobs: &[ExportJob],
    settings: &ExportSettings,
    trim: &TrimFn,
    cancel: &AtomicBool,
    on_event: &dyn Fn(ExportEvent),
) -> ExportSummary {
    let mut summary = ExportSummary::default();
    let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S_%3f").to_string();
    let batch_dir = settings.work_root.join(format!("export_{stamp}"));
    let mut items = Vec::new();

    for (i, job) in jobs.iter().enumerate() {
        let id = job.task.id.as_str();
        if cancel.load(Ordering::Relaxed) {
            summary.cancelled += 1;
            on_event(finished(id, ExportStatus::Cancelled, tr!("已取消"), 0));
            continue;
        }
        on_event(ExportEvent::Started { id });
        if !Path::new(&job.task.input_path).is_file() {
            summary.missing += 1;
            on_event(finished(id, ExportStatus::Failed, tr!("源文件缺失"), 0));
            continue;
        }
        let work_dir = batch_dir.join(format!("task_{}", i + 1));
        let output_base = batch_dir.join(format!("out_{}", i + 1));
        let _ = std::fs::create_dir_all(&work_dir);
        let result = trim(&job.task, &work_dir, &output_base, &|percent, text| {
            on_event(ExportEvent::Progress { id, percent, text: text.to_owned() });
        });
        let _ = std::fs::remove_dir_all(&work_dir);
        let output = match result {
            Ok(output) => output,
            Err(_) if cancel.load(Ordering::Relaxed) => {
                summary.cancelled += 1;
                on_event(finished(id, ExportStatus::Cancelled, tr!("已取消"), 0));
                continue;
            }
            Err(error) => {
                summary.failed += 1;
                summary.log_lines.push(format!("[{}] {error}", job.task.info.file_name));
                on_event(finished(id, ExportStatus::Failed, error, 0));
                continue;
            }
        };

        let stem = Path::new(&job.file_name).file_stem().map(|s| s.to_string_lossy()).unwrap_or_default();
        let size = crate::mtime_and_size(&output.file).1;
        items.push(packager::Item {
            task_id: id.to_owned(),
            file_name: format!("{stem}.{}", output.extension),
            staged_file: output.file,
            target_dir: job.target_dir.clone(),
            emoji: job.task.emoji.clone(),
            keywords: job.task.keywords.clone(),
            crop_radius: job.task.crop_radius,
            keep_source: output.is_source_copy,
        });
        summary.exported += 1;
        on_event(finished(id, ExportStatus::Succeeded, output.note, size));
    }

    if !items.is_empty() {
        on_event(ExportEvent::Packaging { text: tr!("正在写出文件...") });
        let options = packager::Options { prefix: TRIMMED_PREFIX.into(), stickers: false };
        let result =
            packager::package(&items, settings.as_zip, &settings.dest_dir, &crate::now_stamp(), &options, &mut |_| {});
        summary.locations = result.locations;
        summary.log_lines.extend(result.log_lines);
        if !result.ok {
            summary.log_lines.push(tr!("导出失败: {error}", error = result.error));
        }
    }
    let _ = std::fs::remove_dir_all(&batch_dir);
    summary
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use tsm_core::model::{MediaInfo, Rect};

    use super::*;
    use crate::list_loader;

    struct Fixture {
        dir: tempfile::TempDir,
        video: PathBuf,
        image: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir(dir.path().join("素材")).unwrap();
            let video = dir.path().join("素材/动作.mp4");
            let image = dir.path().join("素材/photo.jpg");
            std::fs::write(&video, "video bytes").unwrap();
            std::fs::write(&image, "image bytes").unwrap();
            Self { dir, video, image }
        }

        fn path(&self, p: &str) -> PathBuf {
            self.dir.path().join(p)
        }
    }

    fn info(path: &Path) -> MediaInfo {
        let video = path.extension().is_some_and(|e| e == "mp4");
        MediaInfo {
            file_name: path.file_name().unwrap().to_string_lossy().into_owned(),
            is_video: video,
            width: 320,
            height: 240,
            duration: if video { 4.0 } else { 0.0 },
            ..Default::default()
        }
    }

    fn task_for(path: &Path) -> StickerTask {
        StickerTask::from_media(path.to_string_lossy(), info(path))
    }

    fn job(task: StickerTask) -> ExportJob {
        ExportJob { task, ..Default::default() }
    }

    fn probe(path: &Path) -> Result<MediaInfo, String> {
        Ok(info(path))
    }

    fn texts_of(run: impl FnOnce(&dyn Fn(ExportEvent)) -> ExportSummary) -> (ExportSummary, HashMap<String, String>) {
        let texts = RefCell::new(HashMap::new());
        let summary = run(&|e| {
            if let ExportEvent::Finished { id, text, .. } = e {
                texts.borrow_mut().insert(id.to_owned(), text);
            }
        });
        (summary, texts.into_inner())
    }

    fn import(f: &Fixture, path: &Path) -> import_source::Prepared {
        import_source::prepare(path, &f.path("import_cache"), &AtomicBool::new(false), &mut |_| {}).unwrap()
    }

    #[test]
    fn sources_zip_and_reimport() {
        let f = Fixture::new();
        let mut clip_a = task_for(&f.video);
        clip_a.emoji = "😂".into();
        clip_a.keywords = vec!["哈哈".into(), "笑死".into()];
        (clip_a.start_time, clip_a.end_time) = (Some(0.5), Some(1.5));
        clip_a.clip_group_id = "clipgrp-1".into();
        clip_a.clip_id = "clip-1".into();
        let mut clip_b = task_for(&f.video);
        (clip_b.start_time, clip_b.end_time) = (Some(2.0), Some(3.5));
        clip_b.crop = Some(Rect::new(40, 0, 240, 240));
        clip_b.crop_radius = 0.3;
        clip_b.mirror = true;
        clip_b.clip_group_id = "clipgrp-1".into();
        clip_b.clip_id = "clip-2".into();
        let mut missing = task_for(&f.image);
        missing.input_path = f.path("gone.png").to_string_lossy().into_owned();
        let missing_id = missing.id.clone();

        let settings = ExportSettings { as_zip: true, dest_dir: f.path("bundle_out"), ..Default::default() };
        let jobs = [job(clip_a.clone()), job(clip_b), job(task_for(&f.image)), job(missing)];
        let (s, texts) = texts_of(|on| export_sources(&jobs, &settings, &AtomicBool::new(false), on));
        assert_eq!((s.exported, s.missing), (3, 1));
        assert_eq!(texts[&missing_id], "源文件缺失");
        assert_eq!(s.locations.len(), 1);
        let zip = &s.locations[0];
        assert!(zip.file_name().unwrap().to_string_lossy().starts_with("sticker_bundle_"));
        assert_eq!(zip.extension().unwrap(), "zip");

        // 再导入：同一个源文件只复制一次，相对路径
        let p = import(&f, zip);
        assert_eq!(p.list.kind, sticker_list::Kind::StickerList);
        assert_eq!(p.list.entries.len(), 3);
        assert_eq!(std::fs::read_dir(p.base_dir.join("sources")).unwrap().count(), 2);
        assert_eq!(p.list.entries[0].task.input_path, "sources/动作.mp4");
        let json = std::fs::read_to_string(p.base_dir.join("sticker_list.json")).unwrap();
        assert!(json.contains("\"export_mode\": \"sources\""));
        assert!(json.contains("\"exported_at\""));
        assert!(!json.contains("\"proxy\""));

        let a = list_loader::load(&p.list.entries[0], Some(&p.base_dir), &probe).unwrap();
        assert!(a.input_path.starts_with(&crate::slashed(&f.path("import_cache"))));
        assert_eq!((a.emoji.as_str(), &a.keywords, a.start_time), ("😂", &clip_a.keywords, Some(0.5)));
        assert_eq!(a.clip_group_id, "clipgrp-1");
        let b = list_loader::load(&p.list.entries[1], Some(&p.base_dir), &probe).unwrap();
        assert_eq!(b.crop, Some(Rect::new(40, 0, 240, 240)));
        assert_eq!((b.crop_radius, b.mirror, b.clip_id.as_str()), (0.3, true, "clip-2"));
    }

    #[test]
    fn sources_folder() {
        let f = Fixture::new();
        let settings = ExportSettings { as_zip: false, dest_dir: f.path("bundle_parent"), ..Default::default() };
        let jobs = [job(task_for(&f.video)), job(task_for(&f.image))];
        let s = export_sources(&jobs, &settings, &AtomicBool::new(false), &|_| {});
        assert_eq!(s.exported, 2);
        let folder = &s.locations[0];
        assert!(folder.file_name().unwrap().to_string_lossy().starts_with("sticker_bundle_"));
        for name in ["sticker_list.json", "sources/动作.mp4", "sources/photo.jpg"] {
            assert!(folder.join(name).exists(), "{name}");
        }
        let p = import(&f, folder);
        assert!(list_loader::load(&p.list.entries[1], Some(&p.base_dir), &probe).is_ok());
    }

    // 假剪切：整段视频原样复制，其余写一个新文件
    fn fake_trim(t: &StickerTask, work: &Path, base: &Path, progress: &dyn Fn(u8, &str)) -> Result<TrimOutput, String> {
        assert!(work.is_dir());
        progress(50, "x");
        if t.emoji == "💥" {
            return Err("坏了".into());
        }
        if !t.is_trimmed() && !t.mirror {
            let source = PathBuf::from(&t.input_path);
            let extension = source.extension().unwrap().to_string_lossy().into_owned();
            return Ok(TrimOutput {
                file: source, extension, is_source_copy: true, note: "已导出（整段复制）".into()
            });
        }
        let file = base.with_extension("webm");
        std::fs::write(&file, "encoded").unwrap();
        Ok(TrimOutput { file, extension: "webm".into(), is_source_copy: false, note: "已导出".into() })
    }

    #[test]
    fn trimmed_folder() {
        let f = Fixture::new();
        let mut cut = task_for(&f.video);
        cut.emoji = "😂".into();
        (cut.start_time, cut.end_time) = (Some(1.0), Some(2.5));
        let mut bad = task_for(&f.video);
        bad.emoji = "💥".into();
        let whole = task_for(&f.video);
        let whole_id = whole.id.clone();
        let target = f.path("trim_out");
        let jobs: Vec<ExportJob> = [(cut, "001_😂.webm"), (whole, "002.webm"), (bad, "003.webm")]
            .into_iter()
            .map(|(task, name)| ExportJob { task, file_name: name.into(), target_dir: target.clone() })
            .collect();
        let settings = ExportSettings { as_zip: false, dest_dir: f.path("unused"), work_root: f.path("work") };
        let (s, texts) = texts_of(|on| export_trimmed(&jobs, &settings, &fake_trim, &AtomicBool::new(false), on));
        assert_eq!((s.failed, s.exported), (1, 2));
        let folder = &s.locations[0];
        assert!(folder.file_name().unwrap().to_string_lossy().starts_with("TG_Trimmed_"));
        assert_eq!(folder.parent().unwrap(), target);
        assert!(folder.join("001_😂.webm").exists());
        assert_eq!(std::fs::read(folder.join("002.mp4")).unwrap(), std::fs::read(&f.video).unwrap());
        assert_eq!(texts[&whole_id], "已导出（整段复制）");
        assert!(s.log_lines.iter().any(|l| l == "[动作.mp4] 坏了"));
        let json = std::fs::read(folder.join("stickers.json")).unwrap();
        let list = sticker_list::parse(&json).unwrap();
        assert_eq!(list.entries.len(), 2);
        assert_eq!(list.entries[0].task.input_path, "001_😂.webm");
        assert!(f.video.exists()); // 源文件不被移动
        assert_eq!(std::fs::read_dir(f.path("work")).unwrap().count(), 0);
    }

    #[test]
    fn trimmed_zip_and_cancel() {
        let f = Fixture::new();
        let mut image = task_for(&f.image);
        image.mirror = true;
        let jobs = [ExportJob { task: image, file_name: "001.webp".into(), target_dir: f.path("ignored") }];
        let settings = ExportSettings { as_zip: true, dest_dir: f.path("trim_zip"), work_root: f.path("work") };
        let s = export_trimmed(&jobs, &settings, &fake_trim, &AtomicBool::new(false), &|_| {});
        assert_eq!(s.exported, 1);
        assert!(s.locations[0].file_name().unwrap().to_string_lossy().starts_with("TG_Trimmed_"));
        assert!(!f.path("ignored").exists());

        let mut second = jobs[0].clone();
        second.task.id = StickerTask::new_id();
        let second_id = second.task.id.clone();
        let both = [jobs[0].clone(), second];
        let (s, texts) = texts_of(|on| export_trimmed(&both, &settings, &fake_trim, &AtomicBool::new(true), on));
        assert_eq!((s.exported, s.cancelled), (0, 2));
        assert_eq!(texts[&second_id], "已取消");
        assert!(s.locations.is_empty());
    }
}
