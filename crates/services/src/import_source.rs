//! 导入入口：zip / json / 文件夹 → 清单文件 → 条目列表

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use sha1::{Digest, Sha1};
use tsm_core::tr;

use crate::sticker_list::{self, ParsedList};
use crate::{native, zip_io};

pub const LIST_FILE_NAME: &str = "sticker_list.json";
pub const STICKERS_FILE_NAME: &str = "stickers.json";
const DONE_MARKER: &str = ".extracted";

/// 在文件夹里找 sticker_list.json 或 stickers.json（也查找下一级子文件夹）
pub fn find_manifest_in(dir: &Path) -> Option<PathBuf> {
    let in_dir = |d: &Path| [LIST_FILE_NAME, STICKERS_FILE_NAME].iter().map(|n| d.join(n)).find(|p| p.exists());
    in_dir(dir).or_else(|| {
        let mut subs: Vec<PathBuf> =
            std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        subs.sort();
        subs.iter().find_map(|sub| in_dir(sub))
    })
}

/// zip 解压目录：导入缓存下按 zip 路径 + 修改时间 + 大小生成的标识（与旧版一致，旧缓存可复用）
pub fn extract_dir_for(zip_path: &Path, import_cache_dir: &Path) -> PathBuf {
    let (mtime, size) = crate::mtime_and_size(zip_path);
    let identity = format!("{}|{mtime}|{size}", crate::absolute_slashed(zip_path));
    let hash: String = Sha1::digest(identity.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect();
    let stem = zip_path.file_stem().map(|s| s.to_string_lossy()).unwrap_or_default();
    let mut units = 0;
    let stem: String = stem
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 40
        })
        .collect();
    import_cache_dir.join(format!("{stem}_{hash}"))
}

#[derive(Clone, Debug)]
pub struct Prepared {
    pub manifest_path: PathBuf,
    /// 清单所在目录，相对路径以此为准
    pub base_dir: PathBuf,
    pub list: ParsedList,
    /// 同一个 zip 再次导入，直接复用之前解压的内容
    pub reused_extraction: bool,
}

/// 定位并解析清单；zip 解压到导入缓存。可能耗时，只在工作线程调用
pub fn prepare(
    path: &Path,
    import_cache_dir: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(f64),
) -> Result<Prepared, String> {
    let mut reused_extraction = false;
    let is_zip = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    let manifest = if path.is_dir() {
        find_manifest_in(&std::path::absolute(path).map_err(|e| e.to_string())?)
    } else if path.is_file() && is_zip {
        let dir = extract_dir_for(path, import_cache_dir);
        if dir.join(DONE_MARKER).exists() {
            reused_extraction = true;
        } else {
            // 先解压到临时目录，完整成功后再改名，避免半截内容被当成可复用的缓存
            let mut partial = dir.clone().into_os_string();
            partial.push(".part");
            let partial = PathBuf::from(partial);
            let _ = std::fs::remove_dir_all(&partial);
            let _ = std::fs::remove_dir_all(&dir);
            if let Err(error) = zip_io::extract_all(path, &partial, cancel, progress) {
                let _ = std::fs::remove_dir_all(&partial);
                return Err(tr!("解压失败: {error}", error = error));
            }
            let renamed = std::fs::write(partial.join(DONE_MARKER), b"").and_then(|()| std::fs::rename(&partial, &dir));
            if renamed.is_err() {
                let _ = std::fs::remove_dir_all(&partial);
                return Err(tr!("无法写入导入缓存 {path}", path = native(&dir)));
            }
        }
        find_manifest_in(&dir)
    } else if path.is_file() {
        Some(std::path::absolute(path).map_err(|e| e.to_string())?)
    } else {
        return Err(tr!("找不到 {path}", path = native(path)));
    };

    let manifest = manifest.ok_or_else(|| tr!("未找到 sticker_list.json 或 stickers.json"))?;
    let data = std::fs::read(&manifest).map_err(|_| tr!("无法读取 {path}", path = native(&manifest)))?;
    let list = sticker_list::parse(&data)?;
    let base_dir = manifest.parent().map(Path::to_path_buf).unwrap_or_default();
    Ok(Prepared { manifest_path: manifest, base_dir, list, reused_extraction })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sticker_list::Kind;

    fn run(path: &Path, cache: &Path) -> Result<Prepared, String> {
        prepare(path, cache, &AtomicBool::new(false), &mut |_| {})
    }

    #[test]
    fn finds_manifests_and_reports_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("import_cache");
        let folder = tmp.path().join("out_folder");
        std::fs::create_dir_all(folder.join("TG_Stickers_1")).unwrap();
        std::fs::write(
            folder.join("TG_Stickers_1/stickers.json"),
            r#"{"stickers":[{"file":"001.webm","emoji":"😂","keywords":["a","b"],"crop_radius":0.3,"proxy":"proxies/001.webm.mp4"}]}"#,
        )
        .unwrap();
        let p = run(&folder, &cache).unwrap();
        assert_eq!(p.list.kind, Kind::StickersJson);
        assert_eq!(p.list.entries.len(), 1);
        assert_eq!(p.list.entries[0].task.keywords, ["a", "b"]);
        assert!(p.base_dir.ends_with("TG_Stickers_1"));

        let bad = tmp.path().join("bad.json");
        std::fs::write(&bad, "{\"nope\": 1}").unwrap();
        assert_eq!(run(&bad, &cache).unwrap_err(), "列表文件格式无效");

        let empty = tmp.path().join("empty.zip");
        zip_io::write_stored(&empty, &[zip_io::Entry::data("readme.txt", "x")], &AtomicBool::new(false), &mut |_| {})
            .unwrap();
        assert_eq!(run(&empty, &cache).unwrap_err(), "未找到 sticker_list.json 或 stickers.json");
        assert!(run(&tmp.path().join("none.zip"), &cache).unwrap_err().starts_with("找不到"));

        let broken = tmp.path().join("broken.zip");
        std::fs::write(&broken, "not a zip").unwrap();
        assert!(run(&broken, &cache).unwrap_err().starts_with("解压失败: "));
    }

    #[test]
    fn extraction_is_reused() {
        let tmp = tempfile::tempdir().unwrap();
        let zip = tmp.path().join("包.zip");
        let cache = tmp.path().join("cache");
        let manifest = r#"{"kind":"sticker_maker_list","stickers":[{"input_path":"sources/a.png"}]}"#;
        zip_io::write_stored(
            &zip,
            &[zip_io::Entry::data(LIST_FILE_NAME, manifest)],
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        let first = run(&zip, &cache).unwrap();
        assert!(!first.reused_extraction);
        assert!(first.base_dir.file_name().unwrap().to_string_lossy().starts_with("包_"));
        let again = run(&zip, &cache).unwrap();
        assert!(again.reused_extraction);
        assert_eq!(again.manifest_path, first.manifest_path);
    }
}
