//! 应用目录。配置目录沿用旧版位置。

use std::path::{Path, PathBuf};

pub const APP_NAME: &str = "TelegramStickerMaker";
pub const DATA_FOLDER_NAME: &str = "telegram_sticker_maker";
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

/// 桌面/TG_Stickers
pub fn default_output_dir() -> PathBuf {
    dirs::desktop_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from(".")).join("TG_Stickers")
}

fn looks_like_data_dir(dir: &Path) -> bool {
    [SESSION_FILE, PREVIEW_CACHE, IMPORT_CACHE].iter().any(|name| dir.join(name).exists())
}

/// 数据目录：留空 = 配置目录；所选路径本身已是数据目录则直接用，否则用其下的 telegram_sticker_maker
pub fn resolve_data_dir(user_choice: &str, config_dir: &Path) -> PathBuf {
    let choice = user_choice.trim();
    if choice.is_empty() {
        return config_dir.to_path_buf();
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
