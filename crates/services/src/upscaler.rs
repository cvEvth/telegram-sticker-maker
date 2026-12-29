//! AI 超分用的 Real-CUGAN。它不随程序分发，用到时从 GitHub 下载固定版本并核对校验值。

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use sha2::{Digest, Sha256};
use tsm_core::tr;

use crate::{net, zip_io};

const VERSION: &str = "20220728";
const PACKAGE: &str = "realcugan-ncnn-vulkan-20220728-windows";
const URL: &str = "https://github.com/nihui/realcugan-ncnn-vulkan/releases/download/20220728/realcugan-ncnn-vulkan-20220728-windows.zip";
const SHA256: &str = "c6e08d46c11704b1e3a1ada9ddd591cb5005f52f132136c8633ba25def400e01";
const PROGRAM: &str = "realcugan-ncnn-vulkan.exe";
/// 用不到的模型，解压后删掉
const UNUSED: [&str; 2] = ["models-pro", "models-nose"];

/// 发布包的体积（MB）
pub const DOWNLOAD_MB: u32 = 46;
/// 目前只接入了 Windows 版
pub const SUPPORTED: bool = cfg!(windows);

fn home(tools: &Path) -> PathBuf {
    tools.join(format!("realcugan-{VERSION}"))
}

/// 已安装的程序；没有安装时为 None
pub fn program(tools: &Path) -> Option<PathBuf> {
    Some(home(tools).join(PROGRAM)).filter(|p| p.is_file())
}

pub fn install(tools: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<(), String> {
    install_from(URL, SHA256, tools, cancel, progress)
}

fn install_from(url: &str, expected: &str, tools: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<(), String> {
    let (file, _) = net::Client::new(url).download(url, None, tools, cancel, &mut |f| progress(f * 0.9))?;
    let mut hash = Sha256::new();
    std::fs::File::open(file.path()).and_then(|mut f| std::io::copy(&mut f, &mut hash)).map_err(|e| e.to_string())?;
    let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if actual != expected {
        return Err(tr!("超分组件校验失败，请重试"));
    }
    // 先解压到旁边，全部就绪再改名，中途失败不会留下半套
    let work = tempfile::Builder::new().prefix(net::PART).tempdir_in(tools).map_err(|e| e.to_string())?;
    zip_io::extract_all(file.path(), work.path(), cancel, &mut |f| progress(0.9 + f * 0.1))?;
    let unpacked = work.path().join(PACKAGE);
    if !unpacked.join(PROGRAM).is_file() {
        return Err(tr!("超分组件校验失败，请重试"));
    }
    for name in UNUSED {
        let _ = std::fs::remove_dir_all(unpacked.join(name));
    }
    let target = home(tools);
    if target.exists() {
        std::fs::remove_dir_all(&target).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&unpacked, &target).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::fake_api::FakeApi;

    #[test]
    fn never_installs_a_damaged_package() {
        let tmp = tempfile::tempdir().unwrap();
        let api = FakeApi::start(vec![(200, "broken".into()), (404, String::new())]);
        let install = || install_from(&api.url, SHA256, tmp.path(), &AtomicBool::new(false), &mut |_| {});
        assert_eq!(install().unwrap_err(), "超分组件校验失败，请重试");
        assert_eq!(install().unwrap_err(), "HTTP 404");
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
        assert_eq!(program(tmp.path()), None);
    }
}
