//! ZIP 读写。写出只存储不压缩（贴纸本身已是压缩格式）；读取时防止条目写到目标目录外。

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{Datelike, Timelike};
use tsm_core::tr;
use zip::result::ZipResult;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

#[derive(Clone, Debug)]
pub enum Source {
    /// 从磁盘流式读取
    File(PathBuf),
    Data(Vec<u8>),
}

#[derive(Clone, Debug)]
pub struct Entry {
    /// 包内文件名（UTF-8）
    pub name: String,
    pub source: Source,
}

impl Entry {
    pub fn file(name: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        Self { name: name.into(), source: Source::File(path.into()) }
    }
    pub fn data(name: impl Into<String>, data: impl Into<Vec<u8>>) -> Self {
        Self { name: name.into(), source: Source::Data(data.into()) }
    }
}

// 进度按字节累计，0~1，只增不减
struct Progress<'a> {
    total: u64,
    done: u64,
    report: &'a mut dyn FnMut(f64),
}

impl Progress<'_> {
    fn add(&mut self, bytes: usize) {
        self.done += bytes as u64;
        (self.report)((self.done as f64 / self.total.max(1) as f64).min(1.0));
    }
}

enum CopyError {
    Cancelled,
    Read(std::io::Error),
    Write(std::io::Error),
}

fn copy(
    from: &mut dyn Read,
    to: &mut dyn Write,
    cancel: &AtomicBool,
    progress: &mut Progress,
) -> Result<(), CopyError> {
    let mut buffer = vec![0; 1 << 16];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CopyError::Cancelled);
        }
        let n = match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(CopyError::Read(e)),
        };
        to.write_all(&buffer[..n]).map_err(CopyError::Write)?;
        progress.add(n);
    }
}

fn zip_time(path: Option<&Path>) -> zip::DateTime {
    let time = path.and_then(|p| std::fs::metadata(p).ok()?.modified().ok()).unwrap_or_else(std::time::SystemTime::now);
    let t = chrono::DateTime::<chrono::Local>::from(time);
    zip::DateTime::from_date_and_time(
        t.year() as u16,
        t.month() as u8,
        t.day() as u8,
        t.hour() as u8,
        t.minute() as u8,
        t.second() as u8,
    )
    .unwrap_or_default()
}

/// 写一个仅存储的 ZIP；失败或取消时不留半成品
pub fn write_stored(
    zip_path: &Path,
    entries: &[Entry],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f64),
) -> Result<(), String> {
    let mut total = 0;
    for entry in entries {
        total += match &entry.source {
            Source::File(path) => match std::fs::metadata(path) {
                Ok(m) if m.is_file() => m.len(),
                _ => return Err(tr!("找不到 {path}", path = crate::native(path))),
            },
            Source::Data(data) => data.len() as u64,
        };
    }
    let mut progress = Progress { total, done: 0, report: progress };
    let text = |e: &dyn std::fmt::Display| e.to_string();
    let copy_text = |e| match e {
        CopyError::Cancelled => tr!("已取消"),
        CopyError::Read(e) | CopyError::Write(e) => e.to_string(),
    };

    let dir = zip_path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let temp = tempfile::Builder::new().suffix(".part").tempfile_in(dir).map_err(|e| text(&e))?;
    let mut zip = ZipWriter::new(temp);
    for entry in entries {
        let source_path = match &entry.source {
            Source::File(path) => Some(path.as_path()),
            Source::Data(_) => None,
        };
        let size = source_path.map_or(0, |p| crate::mtime_and_size(p).1);
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .last_modified_time(zip_time(source_path))
            .large_file(size >= u64::from(u32::MAX))
            .unix_permissions(0o644);
        zip.start_file(entry.name.as_str(), options).map_err(|e| text(&e))?;
        match &entry.source {
            Source::File(path) => {
                let mut file = File::open(path).map_err(|e| text(&e))?;
                copy(&mut file, &mut zip, cancel, &mut progress).map_err(copy_text)?;
            }
            Source::Data(data) => {
                copy(&mut data.as_slice(), &mut zip, cancel, &mut progress).map_err(copy_text)?;
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(tr!("已取消"));
    }
    let temp = zip.finish().map_err(|e| text(&e))?;
    crate::set_shared_permissions(temp.as_file()).map_err(|e| text(&e))?;
    temp.persist(zip_path).map_err(|e| text(&e))?;
    Ok(())
}

// 包内路径 → 目标目录下的安全相对路径；不安全时返回 None
fn safe_relative_path(name: &str) -> Option<PathBuf> {
    let name = name.replace('\\', "/");
    if name.starts_with('/') || name.contains(':') || name.contains('\0') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            // Windows 会丢掉段尾的点和空格，".. " 之类实际等于上级目录
            p if p.trim_end_matches([' ', '.']).is_empty() => return None,
            p => parts.push(p),
        }
    }
    (!parts.is_empty()).then(|| parts.iter().collect())
}

fn entry_name(raw: &[u8], decoded: ZipResult<std::borrow::Cow<'_, str>>) -> String {
    // 有些工具写 UTF-8 文件名却不打标记，能按 UTF-8 读就按 UTF-8
    match std::str::from_utf8(raw) {
        Ok(name) => name.to_owned(),
        Err(_) => decoded.map(|n| n.into_owned()).unwrap_or_else(|_| String::from_utf8_lossy(raw).into_owned()),
    }
}

/// 把整个 ZIP 解压到 dest_dir。拒绝绝对路径和越界的 ".." 条目
pub fn extract_all(
    zip_path: &Path,
    dest_dir: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f64),
) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;
    let total = archive.decompressed_size().map_or(0, |n| u64::try_from(n).unwrap_or(u64::MAX));
    let mut progress = Progress { total, done: 0, report: progress };

    for i in 0..archive.len() {
        if cancel.load(Ordering::Relaxed) {
            return Err(tr!("已取消"));
        }
        let listed = archive.name_for_index(i).and_then(Result::ok).unwrap_or_default().into_owned();
        let mut entry = archive.by_index(i).map_err(|e| tr!("无法读取 {name}: {error}", name = listed, error = e))?;
        let name = entry_name(entry.name_raw(), entry.name());
        let relative = safe_relative_path(&name);
        if name.ends_with(['/', '\\']) {
            if let Some(dir) = relative {
                let _ = std::fs::create_dir_all(dest_dir.join(dir));
            }
            continue;
        }
        let Some(relative) = relative else {
            return Err(tr!("压缩包含有不安全的路径: {name}", name = name));
        };
        let target = dest_dir.join(relative);
        let write_error = |e: std::io::Error| tr!("无法写入 {path}: {error}", path = crate::native(&target), error = e);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(write_error)?;
        }
        let mut out = File::create(&target).map_err(write_error)?;
        match copy(&mut entry, &mut out, cancel, &mut progress) {
            Ok(()) => {}
            Err(CopyError::Cancelled) => return Err(tr!("已取消")),
            Err(CopyError::Read(_)) => return Err(tr!("解压 {name} 失败", name = name)),
            Err(CopyError::Write(e)) => return Err(write_error(e)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_cancel() -> AtomicBool {
        AtomicBool::new(false)
    }

    #[test]
    fn round_trip_and_unsafe_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let path = |p: &str| tmp.path().join(p);
        let icon = path("icon.png");
        std::fs::write(&icon, vec![7u8; 200_000]).unwrap();
        std::fs::create_dir_all(path("rt")).unwrap();
        let zip = path("rt/包.zip");
        let mut last = 0.0;
        write_stored(
            &zip,
            &[Entry::data("中文/说明.txt", "你好"), Entry::file("icon.png", &icon)],
            &no_cancel(),
            &mut |p| {
                assert!(p >= last);
                last = p;
            },
        )
        .unwrap();
        assert_eq!(last, 1.0);
        let mut archive = ZipArchive::new(File::open(&zip).unwrap()).unwrap();
        assert_eq!(archive.by_index(1).unwrap().compression(), CompressionMethod::Stored);

        let out = path("rt/out");
        extract_all(&zip, &out, &no_cancel(), &mut |_| {}).unwrap();
        assert_eq!(std::fs::read(out.join("中文/说明.txt")).unwrap(), "你好".as_bytes());
        assert_eq!(std::fs::read(out.join("icon.png")).unwrap(), std::fs::read(&icon).unwrap());

        for (i, name) in
            ["../escape.txt", "a/../../escape.txt", "/abs.txt", "C:/x.txt", ".. /escape.txt", "..\\escape.txt"]
                .iter()
                .enumerate()
        {
            let evil = path(&format!("rt/evil{i}.zip"));
            write_stored(&evil, &[Entry::data(*name, "x")], &no_cancel(), &mut |_| {}).unwrap();
            let error = extract_all(&evil, &path("rt/evil_out"), &no_cancel(), &mut |_| {}).unwrap_err();
            assert!(error.contains("不安全"), "{name}: {error}");
        }
        assert!(!path("rt/escape.txt").exists());
    }

    #[test]
    fn reads_deflated_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let zip_path = tmp.path().join("d.zip");
        let mut zip = ZipWriter::new(File::create(&zip_path).unwrap());
        zip.start_file("a/b.txt", SimpleFileOptions::default().compression_method(CompressionMethod::Deflated))
            .unwrap();
        zip.write_all(&[b'a'; 10_000]).unwrap();
        zip.finish().unwrap();
        extract_all(&zip_path, &tmp.path().join("o"), &no_cancel(), &mut |_| {}).unwrap();
        assert_eq!(std::fs::read(tmp.path().join("o/a/b.txt")).unwrap().len(), 10_000);
    }

    #[test]
    fn cancel_and_missing_leave_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let zip = tmp.path().join("c.zip");
        let cancelled = AtomicBool::new(true);
        let error = write_stored(&zip, &[Entry::data("a", "x")], &cancelled, &mut |_| {}).unwrap_err();
        assert_eq!(error, "已取消");
        let error = write_stored(&zip, &[Entry::file("a", tmp.path().join("none"))], &no_cancel(), &mut |_| {});
        assert!(error.unwrap_err().starts_with("找不到"));
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
    }
}
