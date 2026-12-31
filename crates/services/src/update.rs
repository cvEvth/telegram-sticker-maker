//! 查询 GitHub 上的最新 Release，下载并核对新版本。
//!
//! 安装版运行新的安装包；便携版把程序文件原地换掉。数据和输出文件夹都不动。

use std::cmp::Ordering;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use csm_core::tr;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{net, zip_io};

pub const LATEST_RELEASE_API_URL: &str = "https://api.github.com/repos/cvEvth/cvevth-sticker-maker/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/cvEvth/cvevth-sticker-maker/releases/latest";
/// 只从自己的仓库下载
const TRUSTED: &str = "https://github.com/cvEvth/";
const PROGRAM: &str = "cvEvthStickerMaker.exe";
const SETUP_SUFFIX: &str = "-win64-setup.exe";
const PORTABLE_SUFFIX: &str = "-win64.zip";
/// 便携版更新时在程序文件夹里用的临时文件夹
const WORK: &str = ".update";
/// 用户的文件夹，无论如何不碰
const USER_DIRS: [&str; 2] = ["data", "output"];
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// "1.2.0"（已去掉标签前的 v）
    pub version: String,
    pub page_url: String,
    /// 发布说明里“更新内容”一节，Markdown
    pub changes: String,
    pub setup: Option<Package>,
    pub portable: Option<Package>,
}

/// 可以下载的安装包
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

/// 这份程序该怎么更新
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Method {
    Setup(Package),
    Portable(Package),
    /// 只能打开下载页
    Manual,
}

/// 已经下载好、核对过的新版本
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ready {
    Setup(PathBuf),
    /// 解压出来的程序文件夹
    Portable(PathBuf),
}

fn strip_v(tag: &str) -> &str {
    let tag = tag.trim();
    tag.strip_prefix(['v', 'V']).unwrap_or(tag)
}

/// 比较 "x.y.z"（可带前缀 v，缺的段和非数字段按 0 算）
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let parts = |v: &str| -> Vec<i32> { strip_v(v).split('.').map(|p| p.trim().parse().unwrap_or(0)).collect() };
    let (a, b) = (parts(a), parts(b));
    (0..a.len().max(b.len())).map(|i| a.get(i).unwrap_or(&0).cmp(b.get(i).unwrap_or(&0))).find(|o| o.is_ne()).unwrap_or(Ordering::Equal)
}

/// 按名称结尾找安装包；地址不对或没有校验值的不用
fn package(release: &Value, suffix: &str, trusted: &str) -> Option<Package> {
    let asset = release["assets"].as_array()?.iter().find(|a| a["name"].as_str().is_some_and(|n| n.ends_with(suffix)))?;
    let url = asset["browser_download_url"].as_str().filter(|u| u.starts_with(trusted))?;
    let sha256 = asset["digest"].as_str()?.strip_prefix("sha256:")?.to_ascii_lowercase();
    let valid = sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit());
    valid.then(|| Package { url: url.to_owned(), sha256, size: asset["size"].as_u64().unwrap_or(0) })
}

/// 发布说明里“更新内容”那一节，不含标题
fn changes(body: &str) -> String {
    let lines = body.lines().skip_while(|l| !(l.starts_with("## ") && l.contains("更新内容"))).skip(1);
    lines.take_while(|l| !l.starts_with("## ")).collect::<Vec<_>>().join("\n").trim().to_owned()
}

/// 解析 releases/latest 接口的 JSON；草稿 / 预发布或字段缺失时返回 None
fn parse_release(json: &[u8], trusted: &str) -> Option<Release> {
    let obj: Value = serde_json::from_slice(json).ok()?;
    if obj["draft"].as_bool() == Some(true) || obj["prerelease"].as_bool() == Some(true) {
        return None;
    }
    let version = strip_v(obj["tag_name"].as_str()?);
    if !version.starts_with(|c: char| c.is_numeric()) {
        return None;
    }
    let page = obj["html_url"].as_str().filter(|p| p.starts_with("https://github.com/")).unwrap_or(RELEASES_PAGE_URL);
    Some(Release {
        version: version.to_owned(),
        page_url: page.to_owned(),
        changes: changes(obj["body"].as_str().unwrap_or_default()),
        setup: package(&obj, SETUP_SUFFIX, trusted),
        portable: package(&obj, PORTABLE_SUFFIX, trusted),
    })
}

fn check_at(url: &str, trusted: &str, current: &str) -> Result<Option<Release>, String> {
    let mut response =
        crate::net::agent(url, TIMEOUT).get(url).header("Accept", "application/vnd.github+json").call().map_err(|e| e.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    let body = response.body_mut().read_to_vec().map_err(|e| e.to_string())?;
    let release = parse_release(&body, trusted).ok_or_else(|| tr!("无法识别的版本信息"))?;
    Ok(compare_versions(&release.version, current).is_gt().then_some(release))
}

/// 有比 `current` 新的版本时返回它
pub fn check(current: &str) -> Result<Option<Release>, String> {
    // 调试时指向本机的模拟接口，走一遍完整的更新
    #[cfg(debug_assertions)]
    if let Ok(url) = std::env::var("CSM_UPDATE_URL") {
        return check_at(&url, "http://127.0.0.1:", current);
    }
    check_at(LATEST_RELEASE_API_URL, TRUSTED, current)
}

/// `app` 是程序所在的文件夹
pub fn method(app: &Path, release: &Release) -> Method {
    if !cfg!(windows) {
        return Method::Manual;
    }
    if app.join("unins000.exe").is_file() {
        return release.setup.clone().map_or(Method::Manual, Method::Setup);
    }
    // 打包时才有许可证文件；开发时的 target 文件夹没有，不能去换里面的文件
    let packaged = app.join("THIRD_PARTY_NOTICES.txt").is_file() && crate::paths::is_writable(app);
    release.portable.clone().filter(|_| packaged).map_or(Method::Manual, Method::Portable)
}

/// 下载并核对。`cache` 放安装包；便携版解压在程序文件夹里，之后只需改名
pub fn download(method: &Method, app: &Path, cache: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<Ready, String> {
    let fetch = |package: &Package, dir: &Path, progress: &mut dyn FnMut(f64)| {
        let (file, _) = net::Client::new(&package.url).download(&package.url, None, dir, cancel, progress)?;
        let mut hash = Sha256::new();
        std::fs::File::open(file.path()).and_then(|mut f| std::io::copy(&mut f, &mut hash)).map_err(|e| e.to_string())?;
        let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if actual == package.sha256 { Ok(file) } else { Err(tr!("安装包校验失败，请重试")) }
    };
    match method {
        Method::Setup(package) => {
            let target = cache.join("setup.exe");
            fetch(package, cache, progress)?.persist(&target).map_err(|e| e.to_string())?;
            Ok(Ready::Setup(target))
        }
        Method::Portable(package) => {
            let work = app.join(WORK);
            remove_if_exists(&work).map_err(|e| e.to_string())?;
            let outcome = fetch(package, &work, &mut |f| progress(f * 0.9)).and_then(|zip| {
                let unpacked = work.join("new");
                zip_io::extract_all(zip.path(), &unpacked, cancel, &mut |f| progress(0.9 + f * 0.1))?;
                find_program(&unpacked).ok_or_else(|| tr!("安装包校验失败，请重试"))
            });
            if outcome.is_err() {
                let _ = remove_if_exists(&work);
            }
            outcome.map(Ready::Portable)
        }
        Method::Manual => Err(tr!("请从下载页获取新版本")),
    }
}

// 压缩包里外面套了一层带版本号的文件夹
fn find_program(unpacked: &Path) -> Option<PathBuf> {
    let inner = std::fs::read_dir(unpacked).ok()?.flatten().map(|e| e.path());
    std::iter::once(unpacked.to_path_buf()).chain(inner).find(|dir| dir.join(PROGRAM).is_file())
}

fn remove_if_exists(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// 用 `new` 里的文件换掉 `app` 里的程序，`exe` 是正在运行的程序的文件名（用户可能改过）。
/// Windows 允许给运行中的程序和 DLL 改名，所以不用等退出；中途失败时全部还原
pub fn replace_program(app: &Path, new: &Path, exe: &OsStr) -> std::io::Result<()> {
    let old = app.join(WORK).join("old");
    remove_if_exists(&old)?;
    std::fs::create_dir_all(&old)?;
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    let result = swap(app, new, &old, exe, &mut moved);
    if result.is_err() {
        for (from, to) in moved.iter().rev() {
            if let Err(e) = std::fs::rename(to, from) {
                log::error!("没能还原 {}: {e}", from.display());
            }
        }
    }
    result
}

fn swap(app: &Path, new: &Path, old: &Path, exe: &OsStr, moved: &mut Vec<(PathBuf, PathBuf)>) -> std::io::Result<()> {
    let mut shift = |from: PathBuf, to: PathBuf| {
        std::fs::rename(&from, &to)?;
        moved.push((from, to));
        Ok::<_, std::io::Error>(())
    };
    // 新版可能不再带某些 DLL，留着会被误加载
    for entry in std::fs::read_dir(app)?.collect::<Result<Vec<_>, _>>()? {
        if entry.path().extension().is_some_and(|e| e.eq_ignore_ascii_case("dll")) {
            shift(entry.path(), old.join(entry.file_name()))?;
        }
    }
    for entry in std::fs::read_dir(new)?.collect::<Result<Vec<_>, _>>()? {
        let name = entry.file_name();
        if USER_DIRS.iter().any(|d| name.eq_ignore_ascii_case(d)) {
            continue;
        }
        let target = if name == PROGRAM { exe } else { &name };
        if app.join(target).exists() {
            shift(app.join(target), old.join(target))?;
        }
        shift(entry.path(), app.join(target))?;
    }
    Ok(())
}

/// 清掉上次更新留下的文件。上一个程序可能还没完全退出，删不掉就等一会儿再试
pub fn clean_up(app: &Path, cache: &Path) {
    for dir in [app.join(WORK), cache.to_path_buf()] {
        for _ in 0..10 {
            if remove_if_exists(&dir).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::fake_api::FakeApi;

    #[test]
    fn versions() {
        assert!(compare_versions("0.1.0", "0.2.0").is_lt());
        assert!(compare_versions("0.10.0", "0.9.1").is_gt());
        assert!(compare_versions("1.0.0", "0.99.99").is_gt());
        assert!(compare_versions("v1.2.0", "1.2.0").is_eq());
        assert!(compare_versions("1.2", "1.2.0").is_eq());
        assert!(compare_versions("1.2.0", "1.2.1").is_lt());
    }

    #[test]
    fn releases() {
        let page = "https://github.com/cvEvth/cvevth-sticker-maker/releases/tag/v1.3.0";
        let r = parse_release(format!(r#"{{"tag_name":"v1.3.0","html_url":"{page}"}}"#).as_bytes(), TRUSTED).unwrap();
        assert_eq!((r.version.as_str(), r.page_url.as_str()), ("1.3.0", page));
        let odd = parse_release(br#"{"tag_name":"1.3.0","html_url":"https://example.com/x"}"#, TRUSTED).unwrap();
        assert_eq!(odd.page_url, RELEASES_PAGE_URL);
        for bad in [
            r#"{"tag_name":"v2.0.0","prerelease":true}"#,
            r#"{"tag_name":"v2.0.0","draft":true}"#,
            r#"{"message":"API rate limit exceeded"}"#,
            "not json",
        ] {
            assert!(parse_release(bad.as_bytes(), TRUSTED).is_none(), "{bad}");
        }
    }

    #[test]
    fn checks_against_fake_server() {
        let newer = r#"{"tag_name":"v9.0.0"}"#.to_owned();
        let api = FakeApi::start(vec![(200, newer.clone()), (200, newer), (403, "{}".into()), (200, "{}".into())]);
        assert_eq!(check_at(&api.url, TRUSTED, "0.4.0").unwrap().unwrap().version, "9.0.0");
        assert_eq!(check_at(&api.url, TRUSTED, "9.0.0"), Ok(None));
        assert_eq!(check_at(&api.url, TRUSTED, "0.4.0"), Err("HTTP 403".to_owned()));
        assert_eq!(check_at(&api.url, TRUSTED, "0.4.0"), Err("无法识别的版本信息".to_owned()));
    }

    fn sha(data: &[u8]) -> String {
        Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    fn fill(dir: &Path, files: &[(&str, &str)]) {
        for (name, text) in files {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }

    #[test]
    fn packages_need_a_digest_and_a_trusted_address() {
        let good = "ab".repeat(32);
        let release = |url: &str, digest: &str| {
            let asset = serde_json::json!({ "name": "x-1.0.0-win64-setup.exe", "browser_download_url": url, "digest": digest, "size": 7 });
            let body = "简介\n\n## ✨ 更新内容\n\n- 甲\n### 乙\n- 丙\n\n## 📦 下载\n- 丁";
            let json = serde_json::json!({ "tag_name": "v1.0.0", "body": body, "assets": [asset] });
            parse_release(json.to_string().as_bytes(), TRUSTED).unwrap()
        };
        let url = "https://github.com/cvEvth/a/releases/download/v1/x.exe";
        let r = release(url, &format!("sha256:{good}"));
        assert_eq!(r.changes, "- 甲\n### 乙\n- 丙");
        assert_eq!(r.setup, Some(Package { url: url.into(), sha256: good.clone(), size: 7 }));
        assert_eq!(r.portable, None);
        assert_eq!(release("https://github.com/other/x.exe", &format!("sha256:{good}")).setup, None);
        assert_eq!(release(url, "").setup, None);
        assert_eq!(release(url, "sha256:abc").setup, None);
    }

    #[cfg(windows)]
    #[test]
    fn method_follows_how_it_was_installed() {
        let tmp = tempfile::tempdir().unwrap();
        let package = |name: &str| Some(Package { url: name.into(), sha256: String::new(), size: 0 });
        let mut r = Release { setup: package("s"), portable: package("p"), ..parse_release(br#"{"tag_name":"v1"}"#, TRUSTED).unwrap() };
        assert_eq!(method(tmp.path(), &r), Method::Manual); // 开发时的文件夹
        fill(tmp.path(), &[("THIRD_PARTY_NOTICES.txt", "")]);
        assert_eq!(method(tmp.path(), &r), Method::Portable(package("p").unwrap()));
        fill(tmp.path(), &[("unins000.exe", "")]);
        assert_eq!(method(tmp.path(), &r), Method::Setup(package("s").unwrap()));
        r.setup = None;
        assert_eq!(method(tmp.path(), &r), Method::Manual);
    }

    #[test]
    fn setup_is_kept_only_when_the_digest_matches() {
        let tmp = tempfile::tempdir().unwrap();
        let api = FakeApi::start(vec![(200, "setup".into()), (200, "tampered".into())]);
        let method = Method::Setup(Package { url: api.url.clone(), sha256: sha(b"setup"), size: 5 });
        let get = |dir: &str| download(&method, tmp.path(), &tmp.path().join(dir), &AtomicBool::new(false), &mut |_| {});
        assert_eq!(get("a"), Ok(Ready::Setup(tmp.path().join("a/setup.exe"))));
        assert_eq!(get("b").unwrap_err(), "安装包校验失败，请重试");
        assert_eq!(names(&tmp.path().join("b")), Vec::<String>::new());
    }

    #[test]
    fn portable_program_is_replaced_in_place() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        fill(
            &app,
            &[("我的贴纸.exe", "old"), ("a-1.dll", "old"), ("licenses/old.txt", ""), ("data/session.json", "mine"), ("note.txt", "mine")],
        );
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for name in [PROGRAM, "a-2.dll", "licenses/new.txt", "data/session.json"] {
            zip.start_file(format!("pkg-1.0/{name}"), zip::write::SimpleFileOptions::default()).unwrap();
            std::io::Write::write_all(&mut zip, b"new").unwrap();
        }
        let zip = zip.finish().unwrap().into_inner();
        let api = FakeApi::start_raw(vec![(200, zip.clone())]);
        let method = Method::Portable(Package { url: api.url.clone(), sha256: sha(&zip), size: 0 });
        let ready = download(&method, &app, tmp.path(), &AtomicBool::new(false), &mut |_| {}).unwrap();
        let Ready::Portable(new) = ready else { panic!() };
        replace_program(&app, &new, OsStr::new("我的贴纸.exe")).unwrap();
        assert_eq!(names(&app), [".update", "a-2.dll", "data", "licenses", "note.txt", "我的贴纸.exe"]);
        assert_eq!(std::fs::read(app.join("我的贴纸.exe")).unwrap(), b"new");
        assert_eq!(std::fs::read(app.join("data/session.json")).unwrap(), b"mine");
        assert_eq!(names(&app.join("licenses")), ["new.txt"]);
        clean_up(&app, &tmp.path().join("cache"));
        assert!(!app.join(WORK).exists());
    }

    #[cfg(windows)]
    #[test]
    fn failed_replacement_is_undone() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let (app, new) = (tmp.path().join("app"), tmp.path().join("new"));
        fill(&app, &[(PROGRAM, "old"), ("a.dll", "old"), ("z.txt", "old")]);
        fill(&new, &[(PROGRAM, "new"), ("a.dll", "new"), ("z.txt", "new")]);
        // 独占打开的文件不能改名
        let _lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(app.join("z.txt")).unwrap();
        assert!(replace_program(&app, &new, OsStr::new(PROGRAM)).is_err());
        for name in [PROGRAM, "a.dll"] {
            assert_eq!(std::fs::read(app.join(name)).unwrap(), b"old");
            assert_eq!(std::fs::read(new.join(name)).unwrap(), b"new");
        }
    }
}
