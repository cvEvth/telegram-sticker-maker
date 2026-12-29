//! 文件与网络服务。所有函数都是阻塞的，界面层在后台线程里调用。

pub mod ai;
pub mod exporter;
pub mod import_source;
pub mod links;
pub mod list_loader;
pub mod net;
pub mod packager;
pub mod packs;
pub mod paths;
mod qjson;
pub mod secrets;
pub mod session;
pub mod settings;
pub mod sticker_list;
pub mod update;
pub mod upscaler;
pub mod ytdlp;
pub mod zip_io;

use std::io::{self, Write};
use std::path::Path;

/// 文件名时间戳 "yyyyMMdd_HHmmss"（本地时间）
pub fn now_stamp() -> String {
    chrono::Local::now().format("%Y%m%d_%H%M%S").to_string()
}

/// 先写同目录临时文件再替换，写到一半崩溃也不会损坏原文件
pub(crate) fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    set_shared_permissions(file.as_file())?;
    file.persist(path)?;
    Ok(())
}

// 临时文件在 Unix 上默认只有本人可读，输出给别处用的文件要放宽
pub(crate) fn set_shared_permissions(file: &std::fs::File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o644))?;
    }
    #[cfg(not(unix))]
    let _ = file;
    Ok(())
}

/// 旧版（Qt）在清单里一律用 '/'
pub(crate) fn slashed(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) { text.replace('\\', "/") } else { text.into_owned() }
}

/// 绝对路径（'/' 分隔）
pub(crate) fn absolute_slashed(path: &Path) -> String {
    slashed(&std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()))
}

/// 给用户看的本机分隔符写法
pub(crate) fn native(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) { text.replace('/', "\\") } else { text.into_owned() }
}

/// 修改时间（毫秒）与大小；文件不存在时都是 0
pub(crate) fn mtime_and_size(path: &Path) -> (i64, u64) {
    let Ok(meta) = std::fs::metadata(path) else { return (0, 0) };
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as i64);
    (mtime, meta.len())
}
