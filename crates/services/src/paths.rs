//! 应用目录，以及改名前的旧文件夹的迁移。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::Value;

pub const APP_NAME: &str = "cvEvthStickerMaker";
pub const DATA_FOLDER_NAME: &str = "cvevth_sticker_maker";
/// 0.4 及以前叫 Telegram Sticker Maker，只用来找到旧文件夹并搬过来
const OLD_APP_NAME: &str = "TelegramStickerMaker";
const OLD_DATA_FOLDER_NAME: &str = "telegram_sticker_maker";
const SESSION_FILE: &str = "session.json";
const PREVIEW_CACHE: &str = "preview_cache";
const IMPORT_CACHE: &str = "import_cache";

/// 配置文件夹（settings.json 所在处），会创建；环境变量 CSM_CONFIG_DIR 可覆盖
pub fn config_dir() -> PathBuf {
    let dir = std::env::var("CSM_CONFIG_DIR").ok().filter(|v| !v.is_empty()).map(|v| native(&v)).unwrap_or_else(|| {
        // macOS 上 Qt 的 AppConfigLocation 是 Preferences，其余平台与 config_local_dir 一致
        let base = if cfg!(target_os = "macos") { dirs::preference_dir() } else { dirs::config_local_dir() };
        base.unwrap_or_else(|| PathBuf::from(".")).join(APP_NAME)
    });
    adopt_old_config(&dir);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        log::warn!("无法创建配置目录 {}: {e}", dir.display());
    }
    dir
}

/// 改名前的配置目录，与现在的并排；用环境变量指定了别的名字时没有
fn old_config_dir(dir: &Path) -> Option<PathBuf> {
    (dir.file_name()? == APP_NAME).then(|| dir.with_file_name(OLD_APP_NAME))
}

/// 首次启动时把旧的配置目录整个改名。旧版还开着、改不了名时只复制设置和列表，素材留在原处继续用
fn adopt_old_config(dir: &Path) {
    let Some(old) = old_config_dir(dir).filter(|old| old.is_dir() && !dir.exists()) else { return };
    if move_folder(&old, dir).is_ok() {
        return;
    }
    if std::fs::create_dir_all(dir).is_ok() {
        for name in ["settings.json", "settings.ini", SESSION_FILE] {
            let _ = std::fs::copy(old.join(name), dir.join(name));
        }
    }
}

/// 把用户所选位置下的旧数据文件夹改成新名字；改不了就继续用旧的，下次启动再试
pub fn adopt_old_data_dir(user_choice: &str) {
    let choice = user_choice.trim();
    if choice.is_empty() || looks_like_data_dir(&native(choice)) {
        return;
    }
    let (old, new) = (native(choice).join(OLD_DATA_FOLDER_NAME), native(choice).join(DATA_FOLDER_NAME));
    if old.is_dir()
        && !new.exists()
        && let Err(e) = move_folder(&old, &new)
    {
        log::warn!("数据目录 {} 没能改名: {e}", old.display());
    }
}

/// 列表不在配置目录里，但用到了那里的素材（0.3 及以前粘贴、导入的）时，跟着改过来
pub fn follow_config_move(data_dir: &Path, config_dir: &Path) {
    if let Some(old) = old_config_dir(config_dir).filter(|old| !old.exists()) {
        rewrite_paths(&session_file(data_dir), &old, config_dir);
    }
}

fn move_folder(old: &Path, new: &Path) -> std::io::Result<()> {
    std::fs::rename(old, new)?;
    for name in ["settings.json", SESSION_FILE] {
        rewrite_paths(&new.join(name), old, new);
    }
    Ok(())
}

/// 设置和列表里存的是绝对路径，文件夹改名后要一起改；没有用到旧文件夹时不写文件
fn rewrite_paths(file: &Path, old: &Path, new: &Path) {
    let Ok(data) = std::fs::read(file) else { return };
    let Ok(mut json) = serde_json::from_slice(&data) else { return };
    if replace_prefix(&mut json, &comparable(&old.to_string_lossy()), &new.to_string_lossy())
        && let Err(e) = serde_json::to_vec_pretty(&json).map_err(Into::into).and_then(|data| crate::atomic_write(file, &data))
    {
        log::warn!("没能更新 {} 里的路径: {e}", file.display());
    }
}

// Windows 不分大小写，两种斜杠都有；换算后的字节数不变，可以直接按长度截取
fn comparable(path: &str) -> String {
    if cfg!(windows) { path.replace('\\', "/").to_ascii_lowercase() } else { path.to_owned() }
}

fn replace_prefix(value: &mut Value, old: &str, new: &str) -> bool {
    match value {
        Value::String(text) => {
            let inside = comparable(text).strip_prefix(old).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
            if inside {
                let rest = &text[old.len()..];
                *text = if rest.starts_with('/') && cfg!(windows) { new.replace('\\', "/") + rest } else { format!("{new}{rest}") };
            }
            inside
        }
        Value::Array(items) => replace_all(items.iter_mut(), old, new),
        Value::Object(map) => replace_all(map.values_mut(), old, new),
        _ => false,
    }
}

// 每一项都要改到，不能用找到一个就停的 any
fn replace_all<'a>(values: impl Iterator<Item = &'a mut Value>, old: &str, new: &str) -> bool {
    let mut hit = false;
    for value in values {
        hit |= replace_prefix(value, old, new);
    }
    hit
}

/// 程序所在的文件夹，默认的输出和数据都放在里面。只用于 Windows；
/// 没有写入权限（如装在 Program Files）时为 None，此时仍用桌面和配置目录
fn app_dir() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    let find = || {
        // 测试时指定了配置目录，不往程序旁边写东西；要测这一项就用 CSM_APP_DIR 指定位置
        let dir = match std::env::var_os("CSM_APP_DIR") {
            Some(dir) => PathBuf::from(dir),
            None if cfg!(windows) && !cfg!(test) && std::env::var_os("CSM_CONFIG_DIR").is_none() => {
                std::env::current_exe().ok()?.parent()?.to_path_buf()
            }
            None => return None,
        };
        is_writable(&dir).then_some(dir)
    };
    DIR.get_or_init(find).as_deref()
}

// 权限规则复杂，直接试着写一个文件最准
pub(crate) fn is_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".write-test-{}", std::process::id()));
    let ok = std::fs::File::create(&probe).is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// 程序文件夹/output；用不了时是桌面/TG_Stickers
pub fn default_output_dir() -> PathBuf {
    if let Some(dir) = app_dir() {
        return dir.join("output");
    }
    dirs::desktop_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from(".")).join("TG_Stickers")
}

/// 程序文件夹/data；用不了时就是配置目录
pub fn default_data_dir(config_dir: &Path) -> PathBuf {
    app_dir().map_or_else(|| config_dir.to_path_buf(), |dir| dir.join("data"))
}

/// 默认的数据目录变了（从旧版升级、程序换了文件夹）时把上次的列表带过来；新目录已有列表时不动
pub fn adopt_session(from: &Path, to: &Path) -> std::io::Result<()> {
    let (old, new) = (session_file(from), session_file(to));
    if from == to || new.exists() || !old.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(to)?;
    std::fs::copy(old, new).map(|_| ())
}

fn looks_like_data_dir(dir: &Path) -> bool {
    [SESSION_FILE, PREVIEW_CACHE, IMPORT_CACHE].iter().any(|name| dir.join(name).exists())
}

/// 数据目录：留空 = `default`；所选路径本身已是数据目录则直接用，否则用其下的 cvevth_sticker_maker
pub fn resolve_data_dir(user_choice: &str, default: &Path) -> PathBuf {
    let choice = user_choice.trim();
    if choice.is_empty() {
        return default.to_path_buf();
    }
    let dir = native(choice);
    if looks_like_data_dir(&dir) {
        return dir;
    }
    let (new, old) = (dir.join(DATA_FOLDER_NAME), dir.join(OLD_DATA_FOLDER_NAME));
    if old.is_dir() && !new.exists() { old } else { new }
}

/// 换成本系统的写法（旧版在 Windows 上存的是正斜杠）
pub fn native(path: &str) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| PathBuf::from(path))
}

/// 数据目录里的会话文件
pub fn session_file(data_dir: &Path) -> PathBuf {
    data_dir.join(SESSION_FILE)
}

/// 预览缓存目录
pub fn preview_cache_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(PREVIEW_CACHE)
}

/// 导入解压缓存目录
pub fn import_cache_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(IMPORT_CACHE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_follows_the_default_data_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        std::fs::create_dir(&a).unwrap();
        adopt_session(&a, &b).unwrap();
        assert!(!b.exists()); // 没有旧列表就什么都不做
        std::fs::write(session_file(&a), b"old").unwrap();
        adopt_session(&a, &b).unwrap();
        assert_eq!(std::fs::read(session_file(&b)).unwrap(), b"old");
        assert!(session_file(&a).exists());
        std::fs::write(session_file(&b), b"new").unwrap();
        adopt_session(&a, &b).unwrap();
        assert_eq!(std::fs::read(session_file(&b)).unwrap(), b"new");
        assert!(is_writable(&a));
        assert!(!is_writable(&tmp.path().join("missing")));
        assert_eq!(std::fs::read_dir(&a).unwrap().count(), 1); // 试写的文件已删掉
    }

    fn paths_in(file: &Path) -> Vec<String> {
        let json: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        json["paths"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect()
    }

    fn write_paths(file: &Path, paths: &[&Path]) {
        std::fs::write(file, serde_json::to_vec(&serde_json::json!({ "paths": paths })).unwrap()).unwrap();
    }

    #[test]
    fn old_config_dir_is_renamed_with_its_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let (old, new) = (tmp.path().join(OLD_APP_NAME), tmp.path().join(APP_NAME));
        let data = tmp.path().join("data");
        std::fs::create_dir_all(old.join("pasted")).unwrap();
        std::fs::create_dir(&data).unwrap();
        std::fs::write(old.join("pasted/a.png"), b"a").unwrap();
        let similar = tmp.path().join("TelegramStickerMaker2/b.png");
        write_paths(&old.join("settings.json"), &[&old]);
        for dir in [&old, &data] {
            write_paths(&session_file(dir), &[&old.join("pasted").join("a.png"), &similar, &old.join("c.png")]);
        }

        adopt_old_config(&new);
        follow_config_move(&data, &new);
        assert!(!old.exists());
        assert_eq!(paths_in(&new.join("settings.json")), [new.to_str().unwrap()]);
        for dir in [&new, &data] {
            let paths = paths_in(&session_file(dir));
            assert_eq!(std::fs::read(&paths[0]).unwrap(), b"a");
            assert_eq!(Path::new(&paths[1]), similar);
            assert_eq!(Path::new(&paths[2]), new.join("c.png"));
        }

        // 已经有新的配置目录时，后来又出现的旧目录不动
        std::fs::create_dir(&old).unwrap();
        adopt_old_config(&new);
        assert!(old.exists() && new.join("settings.json").exists());
    }

    #[cfg(windows)]
    #[test]
    fn config_is_copied_while_the_old_version_is_running() {
        let tmp = tempfile::tempdir().unwrap();
        let (old, new) = (tmp.path().join(OLD_APP_NAME), tmp.path().join(APP_NAME));
        std::fs::create_dir(&old).unwrap();
        write_paths(&session_file(&old), &[&old.join("a.png")]);
        let _log = std::fs::File::create(old.join("app.log")).unwrap();
        adopt_old_config(&new);
        follow_config_move(&new, &new);
        assert!(old.exists());
        assert_eq!(Path::new(&paths_in(&session_file(&new))[0]), old.join("a.png"));
    }

    #[cfg(windows)]
    #[test]
    fn both_slashes_and_any_case_are_rewritten() {
        let mut json = serde_json::json!(["C:/Users/我/OLD/a.png", r"c:\users\我\old\b.png", r"C:\Users\我\older"]);
        assert!(replace_prefix(&mut json, &comparable(r"C:\Users\我\Old"), r"C:\Users\我\New"));
        assert_eq!(json, serde_json::json!(["C:/Users/我/New/a.png", r"C:\Users\我\New\b.png", r"C:\Users\我\older"]));
    }

    #[test]
    fn old_data_folder_is_renamed() {
        let tmp = tempfile::tempdir().unwrap();
        let choice = tmp.path().to_str().unwrap();
        let (old, new) = (tmp.path().join(OLD_DATA_FOLDER_NAME), tmp.path().join(DATA_FOLDER_NAME));
        std::fs::create_dir(&old).unwrap();
        write_paths(&session_file(&old), &[&old.join("a.png")]);
        assert_eq!(resolve_data_dir(choice, Path::new("cfg")), old); // 改名之前照常能用
        adopt_old_data_dir(choice);
        assert_eq!(resolve_data_dir(choice, Path::new("cfg")), new);
        assert_eq!(Path::new(&paths_in(&session_file(&new))[0]), new.join("a.png"));
    }

    #[test]
    fn data_dir_resolution() {
        let tmp = tempfile::tempdir().unwrap();
        let choice = tmp.path().to_str().unwrap();
        let config = Path::new("cfg");
        assert_eq!(resolve_data_dir(choice, config), tmp.path().join("cvevth_sticker_maker"));
        std::fs::write(tmp.path().join("session.json"), b"").unwrap();
        assert_eq!(resolve_data_dir(choice, config), tmp.path());
        assert_eq!(resolve_data_dir("  ", config), config);
    }
}
