//! 转换成功的贴纸写到最终位置：
//!  - 压缩包：全部贴纸 + stickers.json 打进输出目录下的 TG_Stickers_YYYYMMDD_HHMMSS.zip（表情为 TG_Emoji_…；仅存储），
//!    失败时退回为把单个文件直接写到各自的目标目录；
//!  - 文件夹：每个目标目录下新建时间戳文件夹，贴纸和 stickers.json 都放在里面。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};
use tsm_core::model::shape_label;
use tsm_core::output_naming::{timestamped_name, unique_file_name, unique_name};
use tsm_core::tr;

use crate::{native, zip_io};

const JSON_NAME: &str = "stickers.json";

#[derive(Clone, Debug, Default)]
pub struct Item {
    pub task_id: String,
    /// 已转换的临时文件
    pub staged_file: PathBuf,
    /// 期望的文件名，如 "001_😂.webm"
    pub file_name: String,
    /// 文件夹模式的目标目录
    pub target_dir: PathBuf,
    pub emoji: String,
    pub keywords: Vec<String>,
    pub crop_radius: f64,
    /// staged_file 是用户的原文件：复制而不是移动
    pub keep_source: bool,
}

#[derive(Clone, Debug)]
pub struct Options {
    /// 压缩包 / 时间戳文件夹名前缀
    pub prefix: String,
    /// 日志里称"贴纸"；false 时称"文件"（导出已裁切源文件）
    pub stickers: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { prefix: "TG_Stickers".into(), stickers: true }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Packaged {
    pub ok: bool,
    /// 生成的压缩包 / 文件夹
    pub locations: Vec<PathBuf>,
    /// task_id → 最终文件（压缩包模式为压缩包路径）
    pub final_paths: HashMap<String, PathBuf>,
    pub log_lines: Vec<String>,
    pub error: String,
}

/// stickers.json 内容；file_names 与 items 一一对应（去重后的实际文件名）。格式被外部网站读取，不可改动
pub fn stickers_json(items: &[Item], file_names: &[String]) -> Vec<u8> {
    let stickers: Vec<Value> = items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            json!({
                "file": file_names.get(i).unwrap_or(&item.file_name),
                "emoji": item.emoji,
                "keywords": item.keywords,
                "crop_radius": item.crop_radius,
                "shape": shape_label(item.crop_radius),
            })
        })
        .collect();
    crate::qjson::to_bytes(&json!({"stickers": stickers}))
}

// 同一批里的文件名去重（_2、_3……）
fn unique_names(items: &[&Item]) -> Vec<String> {
    let mut taken = HashSet::from([JSON_NAME.to_owned()]);
    items
        .iter()
        .map(|item| {
            let name = unique_name(&item.file_name, &taken);
            taken.insert(name.to_lowercase());
            name
        })
        .collect()
}

fn transfer(item: &Item, to: &Path) -> bool {
    if !item.keep_source && std::fs::rename(&item.staged_file, to).is_ok() {
        return true;
    }
    // 跨磁盘时 rename 失败，退回复制
    let copied = std::fs::copy(&item.staged_file, to).is_ok();
    if copied && !item.keep_source {
        let _ = std::fs::remove_file(&item.staged_file);
    }
    copied
}

// 退回方案：单个文件直接写到各自的目标目录
fn write_loose(items: &[Item], result: &mut Packaged) {
    for item in items {
        let _ = std::fs::create_dir_all(&item.target_dir);
        let path = item.target_dir.join(unique_file_name(&item.target_dir, &item.file_name));
        if transfer(item, &path) {
            result.final_paths.insert(item.task_id.clone(), path);
        } else {
            result.log_lines.push(tr!("无法写入 {path}", path = native(&path)));
        }
        if !result.locations.contains(&item.target_dir) {
            result.locations.push(item.target_dir.clone());
        }
    }
    result.ok = !result.final_paths.is_empty();
}

fn package_zip(items: &[Item], zip_dir: &Path, stamp: &str, options: &Options, progress: &mut dyn FnMut(f64), result: &mut Packaged) {
    let _ = std::fs::create_dir_all(zip_dir);
    let zip_name = unique_file_name(zip_dir, &(timestamped_name(&options.prefix, stamp) + ".zip"));
    let zip_path = zip_dir.join(zip_name);
    let names = unique_names(&items.iter().collect::<Vec<_>>());

    let mut entries: Vec<_> = items.iter().zip(&names).map(|(item, name)| zip_io::Entry::file(name.as_str(), &item.staged_file)).collect();
    entries.push(zip_io::Entry::data(JSON_NAME, stickers_json(items, &names)));

    match zip_io::write_stored(&zip_path, &entries, &AtomicBool::new(false), progress) {
        Ok(()) => {
            result.ok = true;
            for item in items {
                result.final_paths.insert(item.task_id.clone(), zip_path.clone());
            }
            let (n, path) = (items.len(), native(&zip_path));
            result.log_lines.push(tr!("已打包 {n} 个文件: {path}", n = n, path = path));
            result.locations.push(zip_path);
        }
        Err(error) => {
            result.log_lines.push(tr!("打包失败（{error}），改为直接写出单个文件", error = error));
            write_loose(items, result);
        }
    }
}

fn package_folders(items: &[Item], stamp: &str, options: &Options, progress: &mut dyn FnMut(f64), result: &mut Packaged) {
    // 按目标目录分组，保持列表顺序
    let mut groups: Vec<(PathBuf, Vec<&Item>)> = Vec::new();
    for item in items {
        let key: PathBuf = item.target_dir.components().collect();
        match groups.iter_mut().find(|(dir, _)| *dir == key) {
            Some((_, group)) => group.push(item),
            None => groups.push((key, vec![item])),
        }
    }

    let folder_name = timestamped_name(&options.prefix, stamp);
    let mut done = 0;
    for (dir, group) in groups {
        let _ = std::fs::create_dir_all(&dir);
        let folder = dir.join(unique_file_name(&dir, &folder_name));
        if std::fs::create_dir_all(&folder).is_err() {
            result.log_lines.push(tr!("无法创建文件夹 {path}", path = native(&folder)));
            continue;
        }
        let names = unique_names(&group);
        let mut written = Vec::new();
        let mut written_names = Vec::new();
        for (item, name) in group.iter().zip(&names) {
            let path = folder.join(name);
            if transfer(item, &path) {
                result.final_paths.insert(item.task_id.clone(), path);
                written.push((*item).clone());
                written_names.push(name.clone());
            } else {
                result.log_lines.push(tr!("无法写入 {path}", path = native(&path)));
            }
            done += 1;
            progress(done as f64 / items.len() as f64);
        }
        if written.is_empty() {
            let _ = std::fs::remove_dir_all(&folder); // 一个成功的都没有就删掉空文件夹
            continue;
        }
        let json_path = folder.join(JSON_NAME);
        if crate::atomic_write(&json_path, &stickers_json(&written, &written_names)).is_err() {
            result.log_lines.push(tr!("无法写入 {path}", path = native(&json_path)));
        }
        let (n, path) = (written.len(), native(&folder));
        result.log_lines.push(tr!("已输出 {n} 个文件到: {path}", n = n, path = path));
        result.locations.push(folder);
    }
    result.ok = !result.final_paths.is_empty();
}

/// 打包或写入文件夹；`stamp` 用 [`crate::now_stamp`]
pub fn package(items: &[Item], as_zip: bool, zip_dir: &Path, stamp: &str, options: &Options, progress: &mut dyn FnMut(f64)) -> Packaged {
    let mut result = Packaged::default();
    if items.is_empty() {
        result.error = if options.stickers { tr!("没有可输出的贴纸") } else { tr!("没有可输出的文件") };
        return result;
    }
    if as_zip {
        package_zip(items, zip_dir, stamp, options, progress, &mut result);
    } else {
        package_folders(items, stamp, options, progress, &mut result);
    }
    if !result.ok && result.error.is_empty() {
        result.error = tr!("输出失败");
    }
    result
}

/// 一个包放不下时分成几个，各自成一个压缩包 / 文件夹，名称结尾加 _1、_2……
pub fn package_sets(sets: &[Vec<Item>], as_zip: bool, zip_dir: &Path, stamp: &str, options: &Options) -> Packaged {
    if let [items] = sets {
        return package(items, as_zip, zip_dir, stamp, options, &mut |_| {});
    }
    let mut all = Packaged::default();
    for (i, items) in sets.iter().enumerate() {
        let one = package(items, as_zip, zip_dir, &format!("{stamp}_{}", i + 1), options, &mut |_| {});
        all.ok |= one.ok;
        all.locations.extend(one.locations);
        all.final_paths.extend(one.final_paths);
        all.log_lines.extend(one.log_lines);
        if !one.ok {
            all.error = one.error;
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(dir: &Path, id: &str, name: &str) -> Item {
        let staged = dir.join(format!("staged_{id}"));
        std::fs::write(&staged, id).unwrap();
        Item {
            task_id: id.into(),
            staged_file: staged,
            file_name: name.into(),
            target_dir: dir.join("target"),
            emoji: "😂".into(),
            keywords: vec!["哈哈".into(), "笑死".into()],
            crop_radius: 0.3,
            keep_source: false,
        }
    }

    // 用户网站读取的格式，逐字节锁定
    #[test]
    fn stickers_json_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let a = item(tmp.path(), "a", "001_😂.webm");
        let mut b = item(tmp.path(), "b", "002.webp");
        b.emoji.clear();
        b.keywords.clear();
        b.crop_radius = 0.0;
        let mut c = item(tmp.path(), "c", "003.webm");
        c.crop_radius = 1.0;
        c.keywords = vec!["\"q\"\\".into()];
        let json = String::from_utf8(stickers_json(&[a, b, c], &[])).unwrap();
        let expected = r#"{
    "stickers": [
        {
            "crop_radius": 0.3,
            "emoji": "😂",
            "file": "001_😂.webm",
            "keywords": [
                "哈哈",
                "笑死"
            ],
            "shape": "圆角 30%"
        },
        {
            "crop_radius": 0,
            "emoji": "",
            "file": "002.webp",
            "keywords": [
            ],
            "shape": "直角"
        },
        {
            "crop_radius": 1,
            "emoji": "😂",
            "file": "003.webm",
            "keywords": [
                "\"q\"\\"
            ],
            "shape": "圆形"
        }
    ]
}
"#;
        assert_eq!(json, expected);
    }

    #[test]
    fn several_sets_get_their_own_archives() {
        let tmp = tempfile::tempdir().unwrap();
        let sets = [vec![item(tmp.path(), "a", "001.webm")], vec![item(tmp.path(), "b", "002.webm")]];
        let r = package_sets(&sets, true, tmp.path(), "S", &Options::default());
        assert!(r.ok);
        assert_eq!(r.locations, [tmp.path().join("TG_Stickers_S_1.zip"), tmp.path().join("TG_Stickers_S_2.zip")]);
        let r = package_sets(&sets[..1], true, tmp.path(), "S", &Options::default());
        assert_eq!(r.locations, [tmp.path().join("TG_Stickers_S.zip")]);
    }

    #[test]
    fn zip_and_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let items = [item(tmp.path(), "a", "001.webm"), item(tmp.path(), "b", "001.webm")];
        let zip_dir = tmp.path().join("zips");
        let r = package(&items, true, &zip_dir, "20261017_143000", &Options::default(), &mut |_| {});
        assert!(r.ok, "{}", r.error);
        assert_eq!(r.locations, [zip_dir.join("TG_Stickers_20261017_143000.zip")]);
        let out = tmp.path().join("x");
        zip_io::extract_all(&r.locations[0], &out, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert!(out.join("001.webm").exists() && out.join("001_2.webm").exists() && out.join(JSON_NAME).exists());

        let r = package(&items, false, &zip_dir, "20261017_143000", &Options::default(), &mut |_| {});
        assert!(r.ok, "{}", r.error);
        let folder = tmp.path().join("target/TG_Stickers_20261017_143000");
        assert_eq!(r.locations, std::slice::from_ref(&folder));
        assert_eq!(r.final_paths["b"], folder.join("001_2.webm"));
        assert!(folder.join(JSON_NAME).exists());
        assert!(!items[0].staged_file.exists()); // 移动

        let r = package(&[], true, &zip_dir, "s", &Options::default(), &mut |_| {});
        assert_eq!((r.ok, r.error.as_str()), (false, "没有可输出的贴纸"));
    }

    #[test]
    fn zip_failure_falls_back_to_loose_files() {
        let tmp = tempfile::tempdir().unwrap();
        let items = [item(tmp.path(), "a", "001.webm")];
        let blocked = tmp.path().join("blocked");
        std::fs::write(&blocked, "file").unwrap(); // zip 目录是个文件
        let r = package(&items, true, &blocked, "s", &Options::default(), &mut |_| {});
        assert!(r.ok);
        assert!(tmp.path().join("target/001.webm").exists());
        assert!(r.log_lines[0].starts_with("打包失败"));
    }
}
