//! 用 yt-dlp 下载 B 站、YouTube 等网站的视频。它不随程序分发，用到时从 GitHub 下载官方版本并核对校验值。

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use sha2::{Digest, Sha256};
use tsm_core::tr;

use crate::links::{Place, Running, Step};
use crate::net;

const RELEASE_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download";
const SUMS: &str = "SHA2-256SUMS";
const VERSION_FILE: &str = "yt-dlp.version";

/// 本系统用的发布文件，和大致的体积（MB）
const ASSET: (&str, u32) = if cfg!(windows) {
    ("yt-dlp.exe", 24)
} else if cfg!(target_os = "macos") {
    ("yt-dlp_macos", 38)
} else if cfg!(target_arch = "aarch64") {
    ("yt-dlp_linux_aarch64", 41)
} else {
    ("yt-dlp_linux", 41)
};

/// 一个链接里最多下载几个视频，免得整个频道都下载下来
const MAX_ITEMS: &str = "20";

pub fn download_size_mb() -> u32 {
    ASSET.1
}

fn program(dir: &Path) -> PathBuf {
    dir.join(if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" })
}

/// 已安装的版本；没有安装时为 None
pub fn version(dir: &Path) -> Option<String> {
    let version = std::fs::read_to_string(dir.join(VERSION_FILE)).ok()?;
    program(dir).is_file().then(|| version.trim().to_owned())
}

fn sha256(path: &Path) -> std::io::Result<String> {
    let mut hash = Sha256::new();
    std::io::copy(&mut std::fs::File::open(path)?, &mut hash)?;
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// 安装或更新到最新版；返回是否换了新的
pub fn install(dir: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<bool, String> {
    let _running = Running::start();
    install_from(RELEASE_URL, dir, cancel, progress)
}

fn install_from(base: &str, dir: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<bool, String> {
    let client = net::Client::new(base);
    let mut reply = client.get(&format!("{base}/{SUMS}"), None, cancel)?;
    if !reply.status().is_success() {
        return Err(format!("HTTP {}", reply.status().as_u16()));
    }
    let sums = reply.body_mut().read_to_string().map_err(|e| tr!("网络请求失败: {error}", error = e))?;
    let expected = sums.lines().filter_map(|l| l.split_once(char::is_whitespace)).find(|l| l.1.trim_start_matches([' ', '*']) == ASSET.0);
    let expected = expected.ok_or_else(|| tr!("yt-dlp 校验失败，请重试"))?.0.to_ascii_lowercase();
    let target = program(dir);
    if version(dir).is_some() && sha256(&target).is_ok_and(|s| s == expected) {
        return Ok(false);
    }
    let (file, _) = client.download(&format!("{base}/{}", ASSET.0), None, dir, cancel, progress)?;
    if sha256(file.path()).map_err(|e| e.to_string())? != expected {
        return Err(tr!("yt-dlp 校验失败，请重试"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file().set_permissions(std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    let _ = std::fs::remove_file(dir.join(VERSION_FILE));
    file.persist(&target).map_err(|e| e.to_string())?;
    let version = read_version(&target).map_err(|e| tr!("yt-dlp 无法运行: {error}", error = e))?;
    std::fs::write(dir.join(VERSION_FILE), version).map_err(|e| e.to_string())?;
    Ok(true)
}

fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command
}

fn read_version(program: &Path) -> Result<String, String> {
    let output = command(program).arg("--version").output().map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if output.status.success() && !text.is_empty() { Ok(text) } else { Err(output.status.to_string()) }
}

/// yt-dlp 是自解压程序，真正干活的是它的子进程，要连同子进程一起结束
fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    let _ = command("taskkill".as_ref()).args(["/T", "/F", "/PID", &child.id().to_string()]).output();
    #[cfg(unix)]
    let _ = Command::new("kill").args(["-KILL", "--", &format!("-{}", child.id())]).status();
    let _ = child.kill();
    let _ = child.wait();
}

/// 从输出里挑出给用户看的原因
fn problem(errors: &str) -> String {
    let line = errors.lines().rev().find_map(|l| l.trim().strip_prefix("ERROR:")).unwrap_or_default();
    if line.contains("--cookies") || line.to_ascii_lowercase().contains("login required") {
        return tr!("该内容需要登录，暂不支持");
    }
    let line = line.split("; please report this issue on").next().unwrap_or_default().trim();
    if line.is_empty() { tr!("下载失败") } else { line.to_owned() }
}

/// 进度行："TSM 已下载 总大小 估计的总大小"，不知道的是 NA
fn fraction(line: &str) -> Option<f64> {
    let mut n = line.strip_prefix("TSM ")?.split(' ').map(|v| v.parse::<f64>().ok());
    let (done, total, estimate) = (n.next()??, n.next()?, n.next()?);
    total.or(estimate).filter(|t| *t > 0.0).map(|t| (done / t).clamp(0.0, 1.0))
}

pub(crate) fn download(url: &str, place: &Place, cancel: &AtomicBool, emit: &dyn Fn(Step)) -> Result<(), String> {
    let work = place.work_dir()?;
    let mut command = command(&program(&place.tool_dir));
    command
        .args(["--ignore-config", "--no-update", "--color", "never", "--encoding", "utf-8", "--socket-timeout", "20", "--retries", "3"])
        .args(["--no-playlist", "--playlist-end", MAX_ITEMS])
        // 贴纸只有 512 像素，1080p 足够裁切；优先 H.264，剪辑时解码最快
        .args(["-f", "bv*+ba/b", "-S", "res:1080,vcodec:h264"])
        .args(["--newline", "--progress", "--progress-template"])
        .arg("download:TSM %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s")
        .args(["--no-simulate", "--print", "after_move:FILE %(filepath)s", "-o", "%(title).60B [%(id)s].%(ext)s", "-P"])
        .arg(work.path())
        .arg("--cache-dir")
        .arg(place.tool_dir.join("cache"));
    // 只有文件名时不能传：yt-dlp 会当成找不到，不去 PATH 里找，画面和声音就合不起来
    if place.ffmpeg.is_file() {
        command.arg("--ffmpeg-location").arg(&place.ffmpeg);
    }
    // yt-dlp 默认冒充浏览器，会被 B 站拦下；如实说明是什么程序反而可以
    if ["bilibili.com", "b23.tv"].iter().any(|h| url.contains(h)) {
        command.args(["--user-agent", net::USER_AGENT]);
    }
    let mut child = command.arg("--").arg(url).spawn().map_err(|e| tr!("yt-dlp 无法运行: {error}", error = e))?;

    let mut stderr = child.stderr.take().expect("已设为管道");
    let errors = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
        String::from_utf8_lossy(&text).into_owned()
    });
    let (tx, rx) = mpsc::channel();
    let stdout = BufReader::new(child.stdout.take().expect("已设为管道"));
    std::thread::spawn(move || {
        for line in stdout.split(b'\n').map_while(Result::ok) {
            if tx.send(String::from_utf8_lossy(&line).trim_end().to_owned()).is_err() {
                break;
            }
        }
    });

    let (mut best, mut count) = (0.0, 0);
    loop {
        if cancel.load(Ordering::Relaxed) {
            kill_tree(&mut child);
            return Err(tr!("已取消"));
        }
        let line = match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => line,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if let Some(path) = line.strip_prefix("FILE ") {
            let path = Path::new(path);
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            match place.settle(&name, |to| std::fs::rename(path, to)) {
                Ok(file) => emit(Step::File(file)),
                Err(e) => {
                    kill_tree(&mut child);
                    return Err(e);
                }
            }
            count += 1;
        } else if let Some(f) = fraction(&line)
            // 画面和声音分开下载，下载声音时进度不往回走
            && f > best
        {
            best = f;
            emit(Step::Progress(f));
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let errors = errors.join().unwrap_or_default();
    if !status.success() || count == 0 {
        log::warn!("yt-dlp {url}: {}", errors.trim());
        return Err(problem(&errors));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::fake_api::FakeApi;

    #[test]
    fn output_lines() {
        assert_eq!(fraction("TSM 50 200 NA"), Some(0.25));
        assert_eq!(fraction("TSM 50 NA 100.0"), Some(0.5));
        assert_eq!(fraction("TSM 50 NA NA"), None);
        assert_eq!(fraction("[download] 50%"), None);
        let text = "WARNING: x\nERROR: [Foo] 1: Broken; please report this issue on  https://github.com/yt-dlp\n";
        assert_eq!(problem(text), "[Foo] 1: Broken");
        assert_eq!(problem("ERROR: [Instagram] a: Use --cookies-from-browser"), "该内容需要登录，暂不支持");
        assert_eq!(problem(""), "下载失败");
    }

    #[test]
    fn never_installs_a_damaged_file() {
        let tmp = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let ok = |s: String| (200, s);
        let sums = |sum: &str| ok(format!("{}  other\n{sum}  {}\n", "0".repeat(64), ASSET.0));
        let real: String = Sha256::digest(b"no").iter().map(|b| format!("{b:02x}")).collect();
        let api = FakeApi::start(vec![
            sums(&"1".repeat(64)),
            ok("no".into()),
            ok("nothing".into()),
            (404, String::new()),
            sums(&real),
            ok("no".into()),
        ]);
        let install = || install_from(&api.url, tmp.path(), &cancel, &mut |_| {});
        assert_eq!(install().unwrap_err(), "yt-dlp 校验失败，请重试");
        assert_eq!(install().unwrap_err(), "yt-dlp 校验失败，请重试");
        assert_eq!(install().unwrap_err(), "HTTP 404");
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
        // 校验值对得上但运行不了，不算装好
        assert!(install().unwrap_err().starts_with("yt-dlp 无法运行: "));
        assert_eq!(version(tmp.path()), None);
    }

    #[test]
    fn up_to_date_copy_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(program(tmp.path()), b"MZ").unwrap();
        std::fs::write(tmp.path().join(VERSION_FILE), "2026.12.12\n").unwrap();
        assert_eq!(version(tmp.path()).as_deref(), Some("2026.12.12"));
        let api = FakeApi::start(vec![(200, format!("{} *{}\n", sha256(&program(tmp.path())).unwrap(), ASSET.0))]);
        assert_eq!(install_from(&api.url, tmp.path(), &AtomicBool::new(false), &mut |_| {}), Ok(false));
    }
}
