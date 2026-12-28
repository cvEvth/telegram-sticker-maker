//! 从链接导入：认出链接指向的作品，下载原图或原视频。
//!
//! 推特没有免登录的官方接口，经公开的 FixTweet 查询，查不到时换 vxTwitter；pixiv 用网页版的接口；
//! 其他网站交给 [`crate::ytdlp`]。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use percent_encoding::percent_decode_str;
use serde_json::Value;
use tsm_core::media_kinds::is_supported_media;
use tsm_core::output_naming::unique_file_name;
use tsm_core::tr;

use crate::net::PART;
use crate::{net, ytdlp, zip_io};

const PIXIV: &str = "https://www.pixiv.net/";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Site {
    /// 推文编号
    X(String),
    /// 作品编号
    Pixiv(String),
    /// 图片或视频文件本身
    File,
    /// 交给 yt-dlp
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub url: String,
    pub site: Site,
}

impl Link {
    fn parse(url: &str) -> Option<Self> {
        let (host, path, query) = split(url)?;
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let after = |names: &[&str]| parts.windows(2).find(|w| names.contains(&w[0])).and_then(|w| number(w[1]));
        let site = match host.as_str() {
            "x.com" | "twitter.com" | "fxtwitter.com" | "vxtwitter.com" | "fixupx.com" | "fixvx.com" => {
                after(&["status", "statuses"]).map(Site::X)
            }
            "pixiv.net" | "phixiv.net" => after(&["artworks", "i"]).or_else(|| param(query, "illust_id").and_then(number)).map(Site::Pixiv),
            "pbs.twimg.com" | "i.pximg.net" => Some(Site::File),
            _ => is_supported_media(Path::new(path)).then_some(Site::File),
        };
        Some(Self { url: url.to_owned(), site: site.unwrap_or(Site::Other) })
    }

    pub fn needs_tool(&self) -> bool {
        self.site == Site::Other
    }

    // 同一个作品的链接常带着不同的来源参数
    fn is_same(&self, other: &Self) -> bool {
        self.url == other.url || (self.site == other.site && matches!(self.site, Site::X(_) | Site::Pixiv(_)))
    }
}

/// (域名, 路径, 参数)；域名去掉 www. 和手机版前缀
fn split(url: &str) -> Option<(String, &str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let rest = rest.split('#').next()?;
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (host, path) = rest.find('/').map_or((rest, ""), |i| rest.split_at(i));
    let host = host.rsplit('@').next()?.split(':').next()?.to_ascii_lowercase();
    let host = ["www.", "mobile.", "m."].iter().find_map(|p| host.strip_prefix(p)).unwrap_or(&host).to_owned();
    host.contains('.').then_some((host, path, query))
}

fn param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query.split('&').filter_map(|p| p.split_once('=')).find(|p| p.0 == name).map(|p| p.1)
}

fn number(text: &str) -> Option<String> {
    let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
    (!digits.is_empty()).then_some(digits)
}

/// 找出文字里的全部链接；手机应用的分享文案常把链接夹在中文里
pub fn extract(text: &str) -> Vec<Link> {
    let lower = text.to_ascii_lowercase();
    let (mut found, mut at) = (Vec::<Link>::new(), 0);
    while let Some(start) = lower[at..].find("http").map(|i| i + at) {
        let rest = &text[start..];
        let end = rest.find(|c: char| !c.is_ascii_graphic() || "\"<>\\^`{|}".contains(c)).unwrap_or(rest.len());
        let url = rest[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', ')', ']']);
        at = start + end;
        if let Some(link) = Link::parse(url)
            && !found.iter().any(|l| l.is_same(&link))
        {
            found.push(link);
        }
    }
    found
}

/// 把 pixiv 动图的各帧（文件、毫秒）合成一个视频文件
pub type JoinFn = fn(&[(PathBuf, u32)], &Path, &Arc<AtomicBool>) -> Result<(), String>;

/// 下载要用到的位置和工具
#[derive(Clone)]
pub struct Place {
    /// 下载好的文件放在这里
    pub dir: PathBuf,
    /// yt-dlp 所在的文件夹
    pub tool_dir: PathBuf,
    pub ffmpeg: PathBuf,
    pub join: JoinFn,
}

impl Place {
    /// 改成正式的名字；重名时加编号
    pub(crate) fn settle(&self, name: &str, rename: impl FnOnce(&Path) -> std::io::Result<()>) -> Result<PathBuf, String> {
        let target = self.dir.join(unique_file_name(&self.dir, name));
        rename(&target).map_err(|e| tr!("无法写入 {path}: {error}", path = crate::native(&target), error = e))?;
        Ok(target)
    }

    pub(crate) fn work_dir(&self) -> Result<tempfile::TempDir, String> {
        let made = std::fs::create_dir_all(&self.dir).and_then(|()| tempfile::Builder::new().prefix(PART).tempdir_in(&self.dir));
        made.map_err(|e| tr!("无法写入 {path}: {error}", path = crate::native(&self.dir), error = e))
    }
}

pub(crate) enum Step {
    Progress(f64),
    File(PathBuf),
}

/// 还没收尾的下载
static RUNNING: AtomicUsize = AtomicUsize::new(0);

pub(crate) struct Running;

impl Running {
    pub(crate) fn start() -> Self {
        RUNNING.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 退出程序前调用：等已取消的下载结束子进程、删掉临时文件，最多等 `limit`
pub fn wait_for_cleanup(limit: Duration) {
    let start = Instant::now();
    while RUNNING.load(Ordering::SeqCst) > 0 && start.elapsed() < limit {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// 删掉异常退出时留下的临时文件；`age` 以内的可能还在用
fn sweep(dir: &Path, age: Duration) {
    for item in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = item.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e >= age));
        if old && item.file_name().to_string_lossy().starts_with(PART) {
            let path = item.path();
            let _ = if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
        }
    }
}

/// 下载一个链接里的全部图片和视频。返回已经下载好的文件；没能下载完时附上原因
pub fn fetch(link: &Link, place: &Place, cancel: &Arc<AtomicBool>, progress: &mut dyn FnMut(f64)) -> (Vec<PathBuf>, Option<String>) {
    // 网络请求没法中途打断，放到独立线程里；取消时不等它，它发现取消后自己收尾
    let (tx, rx) = mpsc::channel();
    let (link, place, flag) = (link.clone(), place.clone(), cancel.clone());
    let running = Running::start();
    let worker = std::thread::spawn(move || {
        let _running = running;
        sweep(&place.dir, Duration::from_secs(24 * 3600));
        let emit = |step| drop(tx.send(step));
        match &link.site {
            Site::X(id) => fetch_x(&Apis::default(), id, &place, &flag, &emit),
            Site::Pixiv(id) => fetch_pixiv(&Apis::default(), id, &place, &flag, &emit),
            Site::File => fetch_file(&link.url, &place, &flag, &emit),
            Site::Other => ytdlp::download(&link.url, &place, &flag, &emit),
        }
    });
    let mut files = Vec::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return (files, None);
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Step::Progress(f)) => progress(f),
            Ok(Step::File(path)) => files.push(path),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let outcome = worker.join().unwrap_or_else(|_| Err(tr!("下载失败")));
    (files, outcome.err())
}

/// 接口地址，测试时换成本机的
struct Apis {
    fx: String,
    vx: String,
    pixiv: String,
}

impl Default for Apis {
    fn default() -> Self {
        Self { fx: "https://api.fxtwitter.com".into(), vx: "https://api.vxtwitter.com".into(), pixiv: "https://www.pixiv.net".into() }
    }
}

fn get_json(url: &str, referer: Option<&str>, cancel: &AtomicBool) -> Result<Value, String> {
    let mut response = net::get(url, referer, cancel)?;
    let body = response.body_mut().read_to_vec().map_err(|e| tr!("网络请求失败: {error}", error = e))?;
    // 查不到时有的接口返回网页，当作没有内容
    Ok(serde_json::from_slice(&body).unwrap_or_default())
}

/// 逐个下载；`name` 不含扩展名
fn save_all(
    items: &[(String, String)],
    referer: Option<&str>,
    place: &Place,
    cancel: &AtomicBool,
    emit: &dyn Fn(Step),
) -> Result<(), String> {
    for (i, (url, name)) in items.iter().enumerate() {
        let mut progress = |f: f64| emit(Step::Progress((i as f64 + f) / items.len() as f64));
        let (temp, kind) = net::download(url, referer, &place.dir, cancel, &mut progress)?;
        let extension = extension_for(url, &kind).ok_or_else(|| tr!("链接指向的不是图片或视频"))?;
        let file = place.settle(&format!("{name}.{extension}"), |to| temp.persist(to).map(drop).map_err(|e| e.error))?;
        emit(Step::File(file));
    }
    Ok(())
}

/// 以服务器说的内容类型为准，它没说清楚时看网址
fn extension_for(url: &str, content_type: &str) -> Option<String> {
    let kind = content_type.split(';').next().unwrap_or_default().trim();
    let known = match kind {
        "image/jpeg" => "jpg",
        "image/png" | "image/apng" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/heic" => "heic",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "video/x-matroska" => "mkv",
        _ if kind.starts_with("text/") => return None,
        _ => {
            let path = split(url)?.1.to_owned();
            return is_supported_media(Path::new(&path)).then(|| path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase());
        }
    };
    Some(known.into())
}

/// 去掉文件名里不能用的字符，太长时截短
fn clean_name(name: &str) -> String {
    let bad = |c: char| c.is_control() || "\\/:*?\"<>|".contains(c);
    let name: String = name.chars().map(|c| if bad(c) { '_' } else { c }).take(60).collect();
    let name = name.trim_matches([' ', '.']);
    if name.is_empty() { "link".into() } else { name.into() }
}

fn fetch_file(url: &str, place: &Place, cancel: &AtomicBool, emit: &dyn Fn(Step)) -> Result<(), String> {
    let (host, path, query) = split(url).unwrap_or_default();
    let file = percent_decode_str(path.rsplit('/').next().unwrap_or_default()).decode_utf8_lossy().into_owned();
    let stem = file.rsplit_once('.').map_or(file.as_str(), |f| f.0);
    let mut url = url.to_owned();
    if host == "pbs.twimg.com" && path.starts_with("/media/") {
        let format = param(query, "format").or(file.rsplit_once('.').map(|f| f.1)).unwrap_or("jpg");
        url = format!("https://pbs.twimg.com/media/{stem}?format={format}&name=orig");
    }
    let referer = (host == "i.pximg.net").then_some(PIXIV);
    save_all(&[(url, clean_name(stem))], referer, place, cancel, emit)
}

// ---------------------------------------------------------------- 推特

/// 推文里的图片和视频地址；自己没有时看它引用的推文
fn fx_media(reply: &Value) -> Vec<String> {
    let list = |post: &Value| urls_in(&post["media"]["all"]);
    let own = list(&reply["tweet"]);
    if own.is_empty() { list(&reply["tweet"]["quote"]) } else { own }
}

fn vx_media(reply: &Value) -> Vec<String> {
    let own = urls_in(&reply["media_extended"]);
    let all = if own.is_empty() { urls_in(&reply["qrt"]["media_extended"]) } else { own };
    // 不指明的话图片是缩小过的
    let original = |u: String| if u.contains("pbs.twimg.com/media/") && !u.contains('?') { u + "?name=orig" } else { u };
    all.into_iter().map(original).collect()
}

fn urls_in(media: &Value) -> Vec<String> {
    media.as_array().into_iter().flatten().filter_map(|m| m["url"].as_str()).map(Into::into).collect()
}

fn fetch_x(apis: &Apis, id: &str, place: &Place, cancel: &AtomicBool, emit: &dyn Fn(Step)) -> Result<(), String> {
    let fx = get_json(&format!("{}/status/{id}", apis.fx), None, cancel);
    let fx_reply = fx.as_ref().unwrap_or(&Value::Null);
    let (mut urls, mut author) = (fx_media(fx_reply), fx_reply["tweet"]["author"]["screen_name"].clone());
    let mut exists = fx_reply["tweet"].is_object();
    if urls.is_empty() {
        // 有些推文只有其中一个查得到
        match get_json(&format!("{}/i/status/{id}", apis.vx), None, cancel) {
            Ok(reply) => {
                exists |= reply["user_screen_name"].is_string();
                (urls, author) = (vx_media(&reply), reply["user_screen_name"].clone());
            }
            Err(e) if fx.is_err() => return Err(e),
            Err(_) => {}
        }
    }
    if urls.is_empty() {
        return Err(if exists { tr!("推文中没有图片或视频") } else { tr!("推文不存在、已删除或不公开") });
    }
    let base = clean_name(&format!("{}_{id}", author.as_str().unwrap_or("x")));
    let many = urls.len() > 1;
    let name = |i: usize| if many { format!("{base}_{}", i + 1) } else { base.clone() };
    let items: Vec<_> = urls.into_iter().enumerate().map(|(i, url)| (url, name(i))).collect();
    save_all(&items, None, place, cancel, emit)
}

// ---------------------------------------------------------------- pixiv

fn pixiv_json(url: &str, cancel: &AtomicBool) -> Result<Value, String> {
    let mut reply = get_json(url, Some(PIXIV), cancel)?;
    if reply["error"].as_bool() != Some(false) {
        let message = reply["message"].as_str().unwrap_or_default().trim();
        return Err(if message.is_empty() { tr!("作品不存在、已删除或需要登录") } else { message.into() });
    }
    Ok(reply["body"].take())
}

fn fetch_pixiv(apis: &Apis, id: &str, place: &Place, cancel: &Arc<AtomicBool>, emit: &dyn Fn(Step)) -> Result<(), String> {
    let api = format!("{}/ajax/illust/{id}", apis.pixiv);
    let work = pixiv_json(&api, cancel)?;
    // 未登录时，限制级作品只给标题，不给图片地址
    if !work["urls"]["original"].is_string() {
        return Err(tr!("该作品登录 pixiv 后才能查看，暂不支持"));
    }
    let base = format!("{}_{id}", clean_name(work["title"].as_str().unwrap_or("pixiv")));
    if work["illustType"].as_i64() == Some(2) {
        return fetch_ugoira(&format!("{api}/ugoira_meta"), &base, place, cancel, emit);
    }
    let pages = pixiv_json(&format!("{api}/pages"), cancel)?;
    let urls: Vec<&str> = pages.as_array().into_iter().flatten().filter_map(|p| p["urls"]["original"].as_str()).collect();
    if urls.is_empty() {
        return Err(tr!("作品不存在、已删除或需要登录"));
    }
    let name = |i: usize| if urls.len() > 1 { format!("{base}_p{i}") } else { base.clone() };
    let items: Vec<_> = urls.iter().enumerate().map(|(i, url)| (url.to_string(), name(i))).collect();
    save_all(&items, Some(PIXIV), place, cancel, emit)
}

/// 动图是一包 JPEG 加上每帧的时长
fn fetch_ugoira(meta: &str, name: &str, place: &Place, cancel: &Arc<AtomicBool>, emit: &dyn Fn(Step)) -> Result<(), String> {
    let meta = pixiv_json(meta, cancel)?;
    let url = meta["originalSrc"].as_str().or(meta["src"].as_str()).unwrap_or_default();
    let (zip, _) = net::download(url, Some(PIXIV), &place.dir, cancel, &mut |f| emit(Step::Progress(f)))?;
    let work = place.work_dir()?;
    let failed = |e: String| tr!("解压失败: {error}", error = e);
    zip_io::extract_all(zip.path(), work.path(), cancel, &mut |_| {}).map_err(failed)?;
    let frame = |f: &Value| {
        let file = Path::new(f["file"].as_str()?).file_name()?;
        Some((work.path().join(file), u32::try_from(f["delay"].as_u64()?).ok()?))
    };
    let frames: Vec<_> = meta["frames"].as_array().into_iter().flatten().filter_map(frame).collect();
    let joined = work.path().join("joined.mkv");
    (place.join)(&frames, &joined, cancel)?;
    emit(Step::File(place.settle(&format!("{name}.mkv"), |to| std::fs::rename(&joined, to))?));
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::ai::fake_api::FakeApi;

    fn sites(text: &str) -> Vec<Site> {
        extract(text).into_iter().map(|l| l.site).collect()
    }

    fn place(dir: &Path) -> Place {
        let join: JoinFn = |frames, output, _| {
            let list: Vec<String> =
                frames.iter().map(|(p, ms)| format!("{} {ms} {}", p.file_name().unwrap().to_string_lossy(), p.is_file())).collect();
            std::fs::write(output, list.join("\n")).map_err(|e| e.to_string())
        };
        Place { dir: dir.join("links"), tool_dir: dir.join("tools"), ffmpeg: "ffmpeg".into(), join }
    }

    /// 运行一次，返回结果和得到的文件（名称, 内容）
    fn run(f: impl FnOnce(&dyn Fn(Step)) -> Result<(), String>) -> (Result<(), String>, Vec<(String, String)>) {
        let files = RefCell::new(Vec::new());
        let outcome = f(&|step| {
            if let Step::File(p) = step {
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                files.borrow_mut().push((name, String::from_utf8_lossy(&std::fs::read(&p).unwrap()).into_owned()));
            }
        });
        (outcome, files.into_inner())
    }

    fn apis(api: &FakeApi) -> Apis {
        Apis { fx: format!("{}/fx", api.url), vx: format!("{}/vx", api.url), pixiv: api.url.clone() }
    }

    #[test]
    fn recognizes_links() {
        let x = |id: &str| Site::X(id.into());
        let p = |id: &str| Site::Pixiv(id.into());
        for (url, site) in [
            ("https://x.com/a/status/123?s=20", x("123")),
            ("https://twitter.com/i/web/status/123/photo/2", x("123")),
            ("HTTPS://mobile.twitter.com/a/status/123", x("123")),
            ("https://fxtwitter.com/a/status/123.mp4", x("123")),
            ("https://x.com/someone", Site::Other),
            ("https://www.pixiv.net/artworks/456#1", p("456")),
            ("https://www.pixiv.net/en/artworks/456", p("456")),
            ("https://www.pixiv.net/member_illust.php?mode=medium&illust_id=456", p("456")),
            ("https://www.pixiv.net/users/11", Site::Other),
            ("https://i.pximg.net/img-original/img/2026/12/24/08/54/59/1_p0.jpg", Site::File),
            ("https://pbs.twimg.com/media/Abc?format=jpg&name=small", Site::File),
            ("https://example.com/a/%E7%8C%AB.PNG?v=1", Site::File),
            ("https://www.bilibili.com/video/BV1xx411c7mD/", Site::Other),
            ("https://youtu.be/jNQXAC9IVRw", Site::Other),
        ] {
            assert_eq!(sites(url), [site], "{url}");
        }
    }

    #[test]
    fn finds_links_inside_text() {
        let text = "【标题】 https://b23.tv/abc复制打开，看看(https://x.com/a/status/1)。\nhttps://x.com/b/status/1?t=x\nhttps://a.com/x https://a.com/x";
        let found: Vec<String> = extract(text).into_iter().map(|l| l.url).collect();
        assert_eq!(found, ["https://b23.tv/abc", "https://x.com/a/status/1", "https://a.com/x"]);
        for nothing in ["", "没有链接", "http", "http://", "https://localhost/", "ftp://a.com/b.png", "xhttp https"] {
            assert!(extract(nothing).is_empty(), "{nothing}");
        }
    }

    #[test]
    fn names_and_extensions() {
        assert_eq!(clean_name("a/b:c?\n"), "a_b_c__");
        assert_eq!(clean_name(" .. "), "link");
        assert_eq!(clean_name(&"猫".repeat(100)).chars().count(), 60);
        assert_eq!(extension_for("https://a.com/x", "image/jpeg; charset=x").as_deref(), Some("jpg"));
        assert_eq!(extension_for("https://a.com/x.MP4?y=1", "application/octet-stream").as_deref(), Some("mp4"));
        assert_eq!(extension_for("https://a.com/x.png", "text/html"), None);
        assert_eq!(extension_for("https://a.com/x", ""), None);
    }

    #[test]
    fn tweets() {
        let tmp = tempfile::tempdir().unwrap();
        let (place, cancel) = (place(tmp.path()), AtomicBool::new(false));
        let two = r#"{"tweet":{"author":{"screen_name":"cat"},"media":{"all":[{"url":"{self}/a.jpg?name=orig"},{"url":"{self}/b.mp4"}]}}}"#;
        let quoting = r#"{"tweet":{"author":{"screen_name":"cat"},"quote":{"media":{"all":[{"url":"{self}/q.png"}]}}}}"#;
        let vx = r#"{"user_screen_name":"dog","media_extended":[{"url":"{self}/v.mp4"}]}"#;
        let ok = |s: &str| (200, s.to_owned());
        let api = FakeApi::start(vec![ok(two), ok("A"), ok("B"), ok(quoting), ok("Q"), (404, r#"{"code":404}"#.into()), ok(vx), ok("V")]);
        let get = |id: &str| run(|emit| fetch_x(&apis(&api), id, &place, &cancel, emit));
        let named = |n: &str, c: &str| (n.to_owned(), c.to_owned());
        assert_eq!(get("1"), (Ok(()), vec![named("cat_1_1.jpg", "A"), named("cat_1_2.mp4", "B")]));
        assert_eq!(get("2"), (Ok(()), vec![named("cat_2.png", "Q")]));
        assert_eq!(get("3"), (Ok(()), vec![named("dog_3.mp4", "V")]));
        let heads: Vec<String> = api.requests.lock().unwrap().iter().map(|r| r.head.lines().next().unwrap().to_owned()).collect();
        assert!(heads[0].starts_with("GET /fx/status/1 ") && heads[6].starts_with("GET /vx/i/status/3 "), "{heads:?}");

        let text_only = r#"{"tweet":{"author":{"screen_name":"cat"}}}"#;
        let api = FakeApi::start(vec![ok(text_only), ok("<html>"), (404, "<html>".into()), (404, "<html>".into())]);
        let get = |id: &str| run(|emit| fetch_x(&apis(&api), id, &place, &cancel, emit)).0.unwrap_err();
        assert_eq!(get("4"), "推文中没有图片或视频");
        assert_eq!(get("5"), "推文不存在、已删除或不公开");
        assert_eq!(
            vx_media(&serde_json::json!({"media_extended": [{"url": "https://pbs.twimg.com/media/A.jpg"}]})),
            ["https://pbs.twimg.com/media/A.jpg?name=orig"]
        );
    }

    #[test]
    fn pixiv_works() {
        let tmp = tempfile::tempdir().unwrap();
        let (place, cancel) = (place(tmp.path()), Arc::new(AtomicBool::new(false)));
        let ok = |s: &str| (200, s.to_owned());
        let work = r#"{"error":false,"body":{"title":"猫/狗","illustType":0,"urls":{"original":"x"}}}"#;
        let pages = r#"{"error":false,"body":[{"urls":{"original":"{self}/1_p0.png"}},{"urls":{"original":"{self}/1_p1.jpg"}}]}"#;
        let locked = r#"{"error":false,"body":{"title":"x","illustType":0,"xRestrict":1,"urls":{"original":null}}}"#;
        let gone = r#"{"error":true,"message":"","body":[]}"#;
        let api = FakeApi::start(vec![ok(work), ok(pages), ok("P0"), ok("P1"), ok(locked), (404, gone.into())]);
        let get = |id: &str| run(|emit| fetch_pixiv(&apis(&api), id, &place, &cancel, emit));
        let (outcome, files) = get("1");
        assert_eq!(outcome, Ok(()));
        assert_eq!(files, [("猫_狗_1_p0.png".to_owned(), "P0".to_owned()), ("猫_狗_1_p1.jpg".to_owned(), "P1".to_owned())]);
        assert!(api.requests.lock().unwrap().iter().all(|r| r.head.to_lowercase().contains("referer: https://www.pixiv.net/")));
        assert_eq!(get("2").0.unwrap_err(), "该作品登录 pixiv 后才能查看，暂不支持");
        assert_eq!(get("3").0.unwrap_err(), "作品不存在、已删除或需要登录");
    }

    #[test]
    fn pixiv_animation() {
        let tmp = tempfile::tempdir().unwrap();
        let (place, cancel) = (place(tmp.path()), Arc::new(AtomicBool::new(false)));
        let zip = tmp.path().join("u.zip");
        let entries = [zip_io::Entry::data("000000.jpg", "a"), zip_io::Entry::data("000001.jpg", "b")];
        zip_io::write_stored(&zip, &entries, &cancel, &mut |_| {}).unwrap();
        let api = FakeApi::start_raw(vec![
            (200, br#"{"error":false,"body":{"title":"t","illustType":2,"urls":{"original":"x"}}}"#.to_vec()),
            (
                200,
                br#"{"error":false,"body":{"originalSrc":"{self}/u.zip","frames":[{"file":"000000.jpg","delay":80},{"file":"../000001.jpg","delay":120}]}}"#
                    .to_vec(),
            ),
            (200, std::fs::read(&zip).unwrap()),
        ]);
        let (outcome, files) = run(|emit| fetch_pixiv(&apis(&api), "9", &place, &cancel, emit));
        assert_eq!(outcome, Ok(()));
        assert_eq!(files, [("t_9.mkv".to_owned(), "000000.jpg 80 true\n000001.jpg 120 true".to_owned())]);
        // 临时文件都已删掉
        assert_eq!(std::fs::read_dir(&place.dir).unwrap().count(), 1);
    }

    #[test]
    fn retries_and_unique_names() {
        let tmp = tempfile::tempdir().unwrap();
        let (place, cancel) = (place(tmp.path()), AtomicBool::new(false));
        let ok = |s: &str| (200, s.to_owned());
        let api = FakeApi::start(vec![(503, "x".into()), ok("1"), ok("2"), (403, "x".into())]);
        let url = format!("{}/%E7%8C%AB.png?v=1", api.url);
        let get = || run(|emit| fetch_file(&url, &place, &cancel, emit));
        assert_eq!(get().1, [("猫.png".to_owned(), "1".to_owned())]);
        let again = get().1;
        assert_eq!(again[0].1, "2");
        assert_ne!(again[0].0, "猫.png");
        assert_eq!(get().0, Err("HTTP 403".to_owned()));
    }

    /// 连真实网站，默认不运行；怀疑接口变了时：cargo test -p tsm-services -- --ignored --nocapture real_sites
    #[test]
    #[ignore = "需要联网"]
    fn real_sites() {
        let cancel = Arc::new(AtomicBool::new(false));
        let links = [
            ("https://x.com/oshtru/status/1577855540407197696", 2),
            ("https://www.pixiv.net/artworks/44298467", 1),
            ("https://www.pixiv.net/artworks/153682428", 1),
        ];
        std::thread::scope(|scope| {
            for (url, count) in links {
                let cancel = &cancel;
                scope.spawn(move || {
                    let (tmp, started) = (tempfile::tempdir().unwrap(), std::time::Instant::now());
                    let (files, error) = fetch(&extract(url)[0], &place(tmp.path()), cancel, &mut |_| {});
                    println!("{url}: {files:?} {error:?} {:.1?}", started.elapsed());
                    assert_eq!((files.len(), error), (count, None), "{url}");
                });
            }
        });
    }

    #[test]
    fn leftovers_are_swept_but_downloads_stay() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join(".part-a")).unwrap();
        std::fs::write(tmp.path().join(".part-a/视频.mp4.part"), b"x").unwrap();
        std::fs::write(tmp.path().join(".part-b"), b"x").unwrap();
        std::fs::write(tmp.path().join("图片.png"), b"x").unwrap();
        sweep(tmp.path(), Duration::from_secs(60));
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 3);
        sweep(tmp.path(), Duration::ZERO);
        let left: Vec<_> = std::fs::read_dir(tmp.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["图片.png"]);
        sweep(&tmp.path().join("没有这个文件夹"), Duration::ZERO);
    }

    #[test]
    fn cancelling_does_not_wait_for_the_network() {
        let tmp = tempfile::tempdir().unwrap();
        let api = FakeApi::start(vec![]);
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            flag.store(true, Ordering::Relaxed);
        });
        let started = std::time::Instant::now();
        let link = Link { url: format!("{}/a.png", api.url), site: Site::File };
        assert_eq!(fetch(&link, &place(tmp.path()), &cancel, &mut |_| {}), (Vec::new(), None));
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
