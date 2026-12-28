//! 从链接导入：认出链接指向的作品，下载原图或原视频。
//!
//! 推特没有免登录的官方接口，经公开的 FixTweet 查询，查不到时换 vxTwitter；pixiv 用网页版的接口；
//! 贴纸平台见 [`crate::packs`]，其他网站交给 [`crate::ytdlp`]。

use std::collections::BTreeMap;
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

use crate::net::{PARALLEL, PART};
use crate::packs::{self, Pack};
use crate::{net, ytdlp, zip_io};

const PIXIV: &str = "https://www.pixiv.net/";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Site {
    /// 推文编号
    X(String),
    /// 作品编号
    Pixiv(String),
    /// 贴纸包
    Pack(Pack),
    /// 短链接，要先看它指向哪里
    Short,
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
        let fragment = url.split_once('#').map_or("", |u| u.1);
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let after = |names: &[&str]| parts.windows(2).find(|w| names.contains(&w[0])).and_then(|w| number(w[1]));
        let site = match host.as_str() {
            "x.com" | "twitter.com" | "fxtwitter.com" | "vxtwitter.com" | "fixupx.com" | "fixvx.com" => {
                after(&["status", "statuses"]).map(Site::X)
            }
            "pixiv.net" | "phixiv.net" => after(&["artworks", "i"]).or_else(|| param(query, "illust_id").and_then(number)).map(Site::Pixiv),
            "pbs.twimg.com" | "i.pximg.net" => Some(Site::File),
            "b23.tv" | "lin.ee" => Some(Site::Short),
            _ => packs::recognize(&host, path, query, fragment)
                .map(Site::Pack)
                .or_else(|| is_supported_media(Path::new(path)).then_some(Site::File)),
        };
        Some(Self { url: url.to_owned(), site: site.unwrap_or(Site::Other) })
    }

    pub fn needs_tool(&self) -> bool {
        self.site == Site::Other
    }

    // 同一个作品的链接常带着不同的来源参数
    fn is_same(&self, other: &Self) -> bool {
        self.url == other.url || (self.site == other.site && matches!(self.site, Site::X(_) | Site::Pixiv(_) | Site::Pack(_)))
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

pub(crate) fn param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query.split('&').filter_map(|p| p.split_once('=')).find(|p| p.0 == name).map(|p| p.1)
}

pub(crate) fn number(text: &str) -> Option<String> {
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

/// 短链接换成它指向的链接，其他链接原样返回
pub fn resolve(link: &Link, cancel: &Arc<AtomicBool>) -> Result<Link, String> {
    if link.site != Site::Short {
        return Ok(link.clone());
    }
    let (tx, rx) = mpsc::channel();
    let (url, flag) = (link.url.clone(), cancel.clone());
    std::thread::spawn(move || drop(tx.send(follow(&url, &flag))));
    while !cancel.load(Ordering::Relaxed) {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(outcome) => return outcome,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err(tr!("链接无效或已过期")),
        }
    }
    Err(tr!("已取消"))
}

fn follow(url: &str, cancel: &AtomicBool) -> Result<Link, String> {
    let client = net::Client::without_redirects(url);
    let mut url = url.to_owned();
    // 只看跳转到哪里，不打开目标网页；失效的短链接不跳转
    for _ in 0..5 {
        let response = client.get(&url, None, cancel)?;
        let Some(target) = response.headers().get("location").and_then(|v| v.to_str().ok()) else { break };
        match Link::parse(target) {
            Some(link) if link.site != Site::Short => return Ok(link),
            Some(link) => url = link.url,
            None => break,
        }
    }
    Err(tr!("链接无效或已过期"))
}

/// 下载一个链接里的全部图片和视频；短链接要先 [`resolve`]。返回已经下载好的文件；没能下载完时附上原因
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
            Site::Pack(pack) => packs::fetch(&packs::Hosts::default(), pack, &place, &flag, &emit),
            Site::Other | Site::Short => ytdlp::download(&link.url, &place, &flag, &emit),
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
    let mut response = net::Client::new(url).get(url, referer, cancel)?;
    let body = response.body_mut().read_to_vec().map_err(|e| tr!("网络请求失败: {error}", error = e))?;
    // 查不到时有的接口返回网页，当作没有内容
    Ok(serde_json::from_slice(&body).unwrap_or_default())
}

/// 处理第几项，中途报告进度
type Work<'a, T> = dyn Fn(usize, &mut dyn FnMut(f64)) -> Result<T, String> + Sync + 'a;

/// 同时处理几项，按原来的顺序交出结果。个别失败时继续处理其余的，失败多了就停下
pub(crate) fn in_parallel<T: Send>(
    count: usize,
    cancel: &AtomicBool,
    emit: &dyn Fn(Step),
    work: &Work<T>,
    keep: &mut dyn FnMut(usize, T) -> Result<PathBuf, String>,
) -> Result<(), String> {
    enum Message<T> {
        Progress(f64),
        Done(Result<T, String>),
    }
    let (next, failures) = (&AtomicUsize::new(0), &AtomicUsize::new(0));
    let (tx, rx) = mpsc::channel();
    std::thread::scope(|scope| {
        for _ in 0..PARALLEL.min(count) {
            let tx = tx.clone();
            scope.spawn(move || {
                while failures.load(Ordering::Relaxed) < PARALLEL && !cancel.load(Ordering::Relaxed) {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= count {
                        break;
                    }
                    let outcome = work(i, &mut |f| drop(tx.send((i, Message::Progress(f)))));
                    if outcome.is_err() {
                        failures.fetch_add(1, Ordering::Relaxed);
                    }
                    let _ = tx.send((i, Message::Done(outcome)));
                }
            });
        }
        drop(tx);

        let mut fractions = vec![0.0; count];
        let (mut ready, mut errors) = (BTreeMap::new(), BTreeMap::new());
        let (mut at, mut kept) = (0, 0);
        for (i, message) in rx {
            fractions[i] = if let Message::Progress(f) = message { f } else { 1.0 };
            emit(Step::Progress(fractions.iter().sum::<f64>() / count as f64));
            match message {
                Message::Progress(_) => continue,
                Message::Done(Ok(item)) => drop(ready.insert(i, item)),
                Message::Done(Err(e)) => drop(errors.insert(i, e)),
            }
            loop {
                if let Some(item) = ready.remove(&at) {
                    match keep(at, item) {
                        Ok(file) => {
                            kept += 1;
                            emit(Step::File(file));
                        }
                        Err(e) => {
                            failures.fetch_add(1, Ordering::Relaxed);
                            errors.insert(at, e);
                        }
                    }
                } else if !errors.contains_key(&at) {
                    break;
                }
                at += 1;
            }
        }
        match errors.pop_first() {
            Some((_, error)) if kept > 0 => Err(tr!("{n} 个文件下载失败: {error}", n = count - kept, error = error)),
            Some((_, error)) => Err(error),
            None if at < count => Err(tr!("已取消")),
            None => Ok(()),
        }
    })
}

/// 下载全部文件；`name` 不含扩展名
fn save_all(
    items: &[(String, String)],
    referer: Option<&str>,
    place: &Place,
    cancel: &AtomicBool,
    emit: &dyn Fn(Step),
) -> Result<(), String> {
    let Some(first) = items.first() else { return Ok(()) };
    let client = net::Client::new(&first.0);
    let work = |i: usize, progress: &mut dyn FnMut(f64)| client.download(&items[i].0, referer, &place.dir, cancel, progress);
    in_parallel(items.len(), cancel, emit, &work, &mut |i, (temp, kind)| {
        let (url, name) = &items[i];
        let extension = extension_for(url, &kind).ok_or_else(|| tr!("链接指向的不是图片或视频"))?;
        place.settle(&format!("{name}.{extension}"), |to| temp.persist(to).map(drop).map_err(|e| e.error))
    })
}

/// 以服务器说的内容类型为准，它没说清楚时看网址
pub(crate) fn extension_for(url: &str, content_type: &str) -> Option<String> {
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
pub(crate) fn clean_name(name: &str) -> String {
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
    let (zip, _) = net::Client::new(url).download(url, Some(PIXIV), &place.dir, cancel, &mut |f| emit(Step::Progress(f)))?;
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
pub(crate) mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::ai::fake_api::FakeApi;

    fn sites(text: &str) -> Vec<Site> {
        extract(text).into_iter().map(|l| l.site).collect()
    }

    pub(crate) fn place(dir: &Path) -> Place {
        let join: JoinFn = |frames, output, _| {
            let list: Vec<String> =
                frames.iter().map(|(p, ms)| format!("{} {ms} {}", p.file_name().unwrap().to_string_lossy(), p.is_file())).collect();
            std::fs::write(output, list.join("\n")).map_err(|e| e.to_string())
        };
        Place { dir: dir.join("links"), tool_dir: dir.join("tools"), ffmpeg: "ffmpeg".into(), join }
    }

    /// 运行一次，返回结果和得到的文件（名称, 内容）
    pub(crate) fn run(f: impl FnOnce(&dyn Fn(Step)) -> Result<(), String>) -> (Result<(), String>, Vec<(String, String)>) {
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
    fn recognizes_sticker_packs() {
        let line = |id: &str| Some(Pack::LineSticker(id.into()));
        let emoji = || Some(Pack::LineEmoji("5ac1bfd5040ab15980c9b435".into()));
        let suit = |id: &str| Some(Pack::Bilibili(id.into()));
        let cards = |lottery: Option<&str>| Some(Pack::BilibiliCards { act: "10".into(), lottery: lottery.map(Into::into) });
        let (id, key) = ("fb535407d2f6497ec074df8b9c51dd1d", "17e971c134035622781d2ee249e6473b774583750b68c11bb82b7509c68b6dfd");
        for (url, pack) in [
            ("https://store.line.me/stickershop/product/11537/zh-Hant", line("11537")),
            ("https://line.me/S/sticker/11537/?lang=ja&ref=gnsh_stickerDetail", line("11537")),
            ("https://line.me/R/shop/detail/11537", line("11537")),
            ("https://line.me/R/shop/sticker/detail/11537", line("11537")),
            ("https://store.line.me/emojishop/product/5ac1bfd5040ab15980c9b435/ja", emoji()),
            ("https://line.me/S/emoji/?id=5ac1bfd5040ab15980c9b435", emoji()),
            ("https://store.line.me/themeshop/product/3f1a0c52-1111-2222-3333-444455556666/ja", None),
            ("https://store.line.me/stickershop/author/12345", None),
            ("https://zb.vip.qq.com/hybrid/emoticonmall/detail?id=238503&_wv=3", Some(Pack::Qq("238503".into()))),
            ("https://gxh.vip.qq.com/club/item/parcel/3/238503_android.json", Some(Pack::Qq("238503".into()))),
            ("https://zb.vip.qq.com/other?id=1", None),
            ("https://www.bilibili.com/h5/mall/suit/detail?navhide=1&id=2452", suit("2452")),
            ("https://www.bilibili.com/blackboard/activity-Mz9T5bO5Q3.html?id=2452&type=suit", suit("2452")),
            ("https://www.bilibili.com/h5/mall/digital-card/home?act_id=10&lottery_id=20", cards(Some("20"))),
            ("https://www.bilibili.com/h5/mall/digital-card/home?act_id=10", cards(None)),
            ("https://www.bilibili.com/blackboard/activity-x.html?id=2452", None),
            ("https://sticker.ly/s/K1ERTE", Some(Pack::StickerLy("K1ERTE".into()))),
            ("https://sticker.ly/user/a", None),
            ("https://7tv.app/emotes/01FHPDFPMG000DWASEV07BSCYM", Some(Pack::SevenTvEmote("01FHPDFPMG000DWASEV07BSCYM".into()))),
            ("https://7tv.app/emote-sets/01JH0VF0", Some(Pack::SevenTvSet("01JH0VF0".into()))),
            (
                &format!("https://signal.art/addstickers/#pack_id={id}&pack_key={key}"),
                Some(Pack::Signal { id: id.into(), key: key.into() }),
            ),
            (&format!("https://signal.art/addstickers/#pack_id={id}"), None),
            (&format!("https://signalstickers.org/pack/{id}"), Some(Pack::SignalCatalog(id.into()))),
            ("https://signalstickers.org/pack/1", None),
            ("https://7tv.app/users/01FFRZJJV", Some(Pack::SevenTvUser("01FFRZJJV".into()))),
        ] {
            assert_eq!(sites(url), [pack.map_or(Site::Other, Site::Pack)], "{url}");
        }
        // 同一个包的不同写法只算一个
        assert_eq!(sites("https://line.me/S/sticker/7 https://store.line.me/stickershop/product/7/ja").len(), 1);
        assert_eq!(sites("https://b23.tv/abc https://lin.ee/abc"), [Site::Short, Site::Short]);
    }

    #[test]
    fn short_links() {
        let cancel = AtomicBool::new(false);
        let api = FakeApi::start(vec![(302, "{self}/a.png".into()), (404, String::new()), (302, "/home".into())]);
        let found = follow(&format!("{}/abc", api.url), &cancel).unwrap();
        assert_eq!(found, Link { url: format!("{}/a.png", api.url), site: Site::File });
        assert_eq!(api.requests.lock().unwrap().len(), 1);
        assert_eq!(follow(&api.url, &cancel).unwrap_err(), "链接无效或已过期");
        assert_eq!(follow(&api.url, &cancel).unwrap_err(), "链接无效或已过期");
        let link = Link { url: format!("{}/a.png", api.url), site: Site::File };
        assert_eq!(resolve(&link, &Arc::new(AtomicBool::new(false))), Ok(link));
        let stopped = Link { url: api.url.clone(), site: Site::Short };
        assert_eq!(resolve(&stopped, &Arc::new(AtomicBool::new(true))).unwrap_err(), "已取消");
    }

    #[test]
    fn parallel_work_keeps_order_and_survives_failures() {
        let (tmp, never) = (tempfile::tempdir().unwrap(), AtomicBool::new(false));
        let go = |count: usize, bad: &(dyn Fn(usize) -> bool + Sync), cancel: &AtomicBool| {
            let work = |i: usize, _: &mut dyn FnMut(f64)| {
                // 前面的反而做得慢
                std::thread::sleep(Duration::from_millis((20 - i as u64 % 20) / 2));
                if bad(i) { Err(format!("坏 {i}")) } else { Ok(i) }
            };
            run(|emit| {
                in_parallel(count, cancel, emit, &work, &mut |at, i: usize| {
                    assert_eq!(at, i);
                    let path = tmp.path().join(format!("{i}"));
                    std::fs::write(&path, "").map_err(|e| e.to_string())?;
                    Ok(path)
                })
            })
        };
        let names = |files: Vec<(String, String)>| files.into_iter().map(|f| f.0.parse::<usize>().unwrap()).collect::<Vec<_>>();
        let (outcome, files) = go(30, &|_| false, &never);
        assert_eq!((outcome, names(files)), (Ok(()), (0..30).collect()));
        let (outcome, files) = go(10, &|i| i == 0 || i == 5, &never);
        assert_eq!(outcome.unwrap_err(), "2 个文件下载失败: 坏 0");
        assert_eq!(names(files), [1, 2, 3, 4, 6, 7, 8, 9]);
        // 全都失败时很快停下，不逐个试完
        assert_eq!(go(1000, &|_| true, &never).0.unwrap_err(), "坏 0");
        assert_eq!(go(5, &|_| false, &AtomicBool::new(true)).0.unwrap_err(), "已取消");
        assert_eq!(go(0, &|_| false, &never).0, Ok(()));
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
        let api = FakeApi::start_routes(vec![
            ("/fx/status/1", two.into()),
            ("/a.jpg?name=orig", "A".into()),
            ("/b.mp4", "B".into()),
            ("/fx/status/2", quoting.into()),
            ("/q.png", "Q".into()),
            ("/vx/i/status/3", vx.into()),
            ("/v.mp4", "V".into()),
        ]);
        let get = |id: &str| run(|emit| fetch_x(&apis(&api), id, &place, &cancel, emit));
        let named = |n: &str, c: &str| (n.to_owned(), c.to_owned());
        assert_eq!(get("1"), (Ok(()), vec![named("cat_1_1.jpg", "A"), named("cat_1_2.mp4", "B")]));
        assert_eq!(get("2"), (Ok(()), vec![named("cat_2.png", "Q")]));
        assert_eq!(get("3"), (Ok(()), vec![named("dog_3.mp4", "V")]));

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
        let work = r#"{"error":false,"body":{"title":"猫/狗","illustType":0,"urls":{"original":"x"}}}"#;
        let pages = r#"{"error":false,"body":[{"urls":{"original":"{self}/1_p0.png"}},{"urls":{"original":"{self}/1_p1.jpg"}}]}"#;
        let locked = r#"{"error":false,"body":{"title":"x","illustType":0,"xRestrict":1,"urls":{"original":null}}}"#;
        let gone = r#"{"error":true,"message":"","body":[]}"#;
        let api = FakeApi::start_routes(vec![
            ("/ajax/illust/1", work.into()),
            ("/ajax/illust/1/pages", pages.into()),
            ("/1_p0.png", "P0".into()),
            ("/1_p1.jpg", "P1".into()),
            ("/ajax/illust/2", locked.into()),
            ("/ajax/illust/3", gone.into()),
        ]);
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
            ("https://store.line.me/stickershop/product/11537/zh-Hant", 40),
            ("https://zb.vip.qq.com/hybrid/emoticonmall/detail?id=238503", 15),
            ("https://www.bilibili.com/h5/mall/digital-card/home?act_id=106950&lottery_id=109096", 15),
            ("https://sticker.ly/s/K1ERTE", 16),
            ("https://7tv.app/emotes/01FHPDFPMG000DWASEV07BSCYM", 1),
            (
                "https://signal.art/addstickers/#pack_id=fb535407d2f6497ec074df8b9c51dd1d&pack_key=17e971c134035622781d2ee249e6473b774583750b68c11bb82b7509c68b6dfd",
                25,
            ),
        ];
        std::thread::scope(|scope| {
            for (url, count) in links {
                let cancel = &cancel;
                scope.spawn(move || {
                    let (tmp, started) = (tempfile::tempdir().unwrap(), std::time::Instant::now());
                    let (files, error) = fetch(&extract(url)[0], &place(tmp.path()), cancel, &mut |_| {});
                    let names: Vec<_> = files.iter().map(|f| f.file_name().unwrap().to_string_lossy()).collect();
                    let size: u64 = files.iter().map(|f| f.metadata().unwrap().len()).sum();
                    println!("{url}: {} 个 {} KB {error:?} {:.1?} {names:?}", files.len(), size / 1024, started.elapsed());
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
