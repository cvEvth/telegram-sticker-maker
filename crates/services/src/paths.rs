//! 应用目录。配置目录沿用旧版位置。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const APP_NAME: &str = "TelegramStickerMaker";
pub const DATA_FOLDER_NAME: &str = "telegram_sticker_maker";
const OUTPUT_FOLDER_NAME: &str = "TG_Stickers";
const SESSION_FILE: &str = "session.json";
const PREVIEW_CACHE: &str = "preview_cache";
const IMPORT_CACHE: &str = "import_cache";

/// 配置文件夹（settings.json 所在处），会创建；环境变量 TSM_CONFIG_DIR 可覆盖
pub fn config_dir() -> PathBuf {
    let dir = std::env::var("TSM_CONFIG_DIR").ok().filter(|v| !v.is_empty()).map(|v| native(&v)).unwrap_or_else(|| {
        // macOS 上 Qt 的 AppConfigLocation 是 Preferences，其余平台与 config_local_dir 一致
        let base = if cfg!(target_os = "macos") { dirs::preference_dir() } else { dirs::config_local_dir() };
        base.unwrap_or_else(|| PathBuf::from(".")).join(APP_NAME)
    });
    if let Err(e) = std::fs::create_dir_all(&dir) {
        log::warn!("无法创建配置目录 {}: {e}", dir.display());
    }
    dir
}

/// 程序所在的文件夹，默认的输出和数据都放在里面。只用于 Windows；
/// 没有写入权限（如装在 Program Files）时为 None，此时仍用桌面和配置目录
fn app_dir() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    let find = || {
        // 测试时指定了配置目录，不往程序旁边写东西；要测这一项就用 TSM_APP_DIR 指定位置
        let dir = match std::env::var_os("TSM_APP_DIR") {
            Some(dir) => PathBuf::from(dir),
            None if cfg!(windows) && !cfg!(test) && std::env::var_os("TSM_CONFIG_DIR").is_none() => {
                std::env::current_exe().ok()?.parent()?.to_path_buf()
            }
            None => return None,
        };
        is_writable(&dir).then_some(dir)
    };
    DIR.get_or_init(find).as_deref()
}

// 权限规则复杂，直接试着写一个文件最准
fn is_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".write-test-{}", std::process::id()));
    let ok = std::fs::File::create(&probe).is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// 程序文件夹/TG_Stickers；用不了时是桌面/TG_Stickers
pub fn default_output_dir() -> PathBuf {
    if let Some(dir) = app_dir() {
        return dir.join(OUTPUT_FOLDER_NAME);
    }
    dirs::desktop_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from(".")).join(OUTPUT_FOLDER_NAME)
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

/// 数据目录：留空 = `default`；所选路径本身已是数据目录则直接用，否则用其下的 telegram_sticker_maker
pub fn resolve_data_dir(user_choice: &str, default: &Path) -> PathBuf {
    let choice = user_choice.trim();
    if choice.is_empty() {
        return default.to_path_buf();
    }
    let dir = native(choice);
    if looks_like_data_dir(&dir) { dir } else { dir.join(DATA_FOLDER_NAME) }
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

    #[test]
    fn data_dir_resolution() {
        let tmp = tempfile::tempdir().unwrap();
        let choice = tmp.path().to_str().unwrap();
        let config = Path::new("cfg");
        assert_eq!(resolve_data_dir(choice, config), tmp.path().join("telegram_sticker_maker"));
        std::fs::write(tmp.path().join("session.json"), b"").unwrap();
        assert_eq!(resolve_data_dir(choice, config), tmp.path());
        assert_eq!(resolve_data_dir("  ", config), config);
    }
}
