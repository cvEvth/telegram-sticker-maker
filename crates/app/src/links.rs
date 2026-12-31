//! 从链接导入：对话框、粘贴链接、后台下载。下载好的文件和拖进来的一样添加到列表。

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use csm_core::tr;
use csm_media::export;
use csm_services::links::{self, Link, Place};
use csm_services::ytdlp;
use slint::ComponentHandle;

use crate::app::{App, ToastAction, post, spawn, with};
use crate::prefs::{LINKS_DIR, TOOLS_DIR};
use crate::*;

fn joined(links: &[Link]) -> String {
    links.iter().map(|l| l.url.as_str()).collect::<Vec<_>>().join("\n")
}

impl App {
    pub fn tool_dir(&self) -> PathBuf {
        self.data_dir.join(TOOLS_DIR)
    }

    /// 打开对话框；剪贴板里有链接时先填上
    pub fn open_links(&mut self) {
        let view = self.ui.global::<LinkView>();
        if links::extract(&view.get_text()).is_empty() {
            let copied = arboard::Clipboard::new().and_then(|mut c| c.get_text()).unwrap_or_default();
            view.set_text(joined(&links::extract(&copied)).into());
        }
        self.show_links();
        // 焦点留给输入框，不还给主界面
        self.main().set_layer(Layer::Link);
    }

    /// 按输入框里的内容更新对话框
    fn show_links(&self) {
        let view = self.ui.global::<LinkView>();
        let links = links::extract(&view.get_text());
        let version = ytdlp::version(&self.tool_dir());
        view.set_count(links.len() as i32);
        view.set_need_tool(version.is_none() && links.iter().any(Link::needs_tool));
        view.set_tool_note(
            tr!(
                "部分链接需要用 yt-dlp 下载。这是一个开源工具，约 {size} MB，将从 GitHub 获取，仅需一次。",
                size = ytdlp::download_size_mb()
            )
            .into(),
        );
        view.set_tool_version(version.map(|v| format!("yt-dlp {v}")).unwrap_or_default().into());
    }

    fn apply_links(&mut self) {
        let view = self.ui.global::<LinkView>();
        let links = links::extract(&view.get_text());
        if !links.is_empty() && self.import_links(links) {
            self.ui.global::<LinkView>().set_text("".into());
            self.close_layer();
        }
    }

    /// 粘贴的链接直接开始下载；还缺 yt-dlp 时先打开对话框说明
    pub fn paste_links(&mut self, links: Vec<Link>) {
        if links.iter().any(Link::needs_tool) && ytdlp::version(&self.tool_dir()).is_none() {
            self.ui.global::<LinkView>().set_text(joined(&links).into());
            self.open_links();
        } else {
            self.import_links(links);
        }
    }

    /// 返回是否已经开始；有别的事在做时不开始
    fn import_links(&mut self, links: Vec<Link>) -> bool {
        let Some(cancel) = self.begin(tr!("正在获取链接内容…")) else { return false };
        let place = Place {
            dir: self.data_dir.join(LINKS_DIR),
            tool_dir: self.tool_dir(),
            ffmpeg: export::ffmpeg_path(),
            join: export::join_frames,
        };
        spawn("链接导入", move || {
            let mut no_tool = None;
            if links.iter().any(Link::needs_tool) && ytdlp::version(&place.tool_dir).is_none() {
                post(|a| a.report(Some(tr!("正在下载 yt-dlp…")), 0.0));
                no_tool = ytdlp::install(&place.tool_dir, &cancel, &mut |f| post(move |a| a.report(None, f as f32))).err();
            }
            let total = links.len();
            let (mut files, mut failed, mut ask) = (Vec::new(), Vec::new(), false);
            for (i, link) in links.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                if let Some(e) = no_tool.as_ref().filter(|_| link.needs_tool()) {
                    failed.push((link, tr!("无法下载 yt-dlp: {error}", error = e)));
                    continue;
                }
                let text =
                    if total > 1 { tr!("正在下载 {done} / {total}", done = i + 1, total = total) } else { tr!("正在下载…") };
                post(move |a| a.report(Some(text), i as f32 / total as f32));
                let mut progress = |f: f64| {
                    let at = (i as f64 + f) / total as f64;
                    post(move |a| a.report(None, at as f32));
                };
                let link = match links::resolve(&link, &cancel) {
                    Ok(l) => l,
                    Err(e) => {
                        failed.push((link, e));
                        continue;
                    }
                };
                // 短链接指向视频网站，而 yt-dlp 还没有征得同意下载
                if link.needs_tool() && ytdlp::version(&place.tool_dir).is_none() {
                    ask = true;
                    failed.push((link, tr!("需要先下载 yt-dlp")));
                    continue;
                }
                let (got, error) = links::fetch(&link, &place, &cancel, &mut progress);
                files.extend(got);
                failed.extend(error.map(|e| (link, e)));
            }
            let stopped = cancel.load(Ordering::Relaxed);
            post(move |a| a.links_fetched(files, failed, stopped, ask));
        });
        true
    }

    fn links_fetched(&mut self, files: Vec<PathBuf>, failed: Vec<(Link, String)>, stopped: bool, ask: bool) {
        self.finish();
        for (link, error) in &failed {
            self.note(tr!("{name}: {error}", name = link.url, error = error));
        }
        if stopped {
            if files.is_empty() {
                self.toast(tr!("已停止"));
            }
        } else if let Some((first, error)) = failed.first() {
            // 留着没成功的，再打开对话框就能重试
            let left: Vec<Link> = failed.iter().map(|f| f.0.clone()).collect();
            self.ui.global::<LinkView>().set_text(joined(&left).into());
            let text = match failed.len() {
                1 => tr!("无法导入链接: {error}", error = error),
                n => tr!("{n} 个链接无法导入", n = n),
            };
            // 网站改版后，旧的 yt-dlp 常常就下载不了了
            if ask {
                self.open_links();
            } else if first.needs_tool() && ytdlp::version(&self.tool_dir()).is_some() {
                self.offer(text, tr!("更新 yt-dlp"), ToastAction::UpdateTool);
            } else {
                self.explain(text);
            }
        }
        if !files.is_empty() {
            self.add_paths(files);
        }
    }

    pub fn update_tool(&mut self) {
        let Some(cancel) = self.begin(tr!("正在更新 yt-dlp…")) else { return };
        if self.main().get_layer() == Layer::Link {
            self.close_layer();
        }
        let dir = self.tool_dir();
        spawn("更新 yt-dlp", move || {
            let outcome = ytdlp::install(&dir, &cancel, &mut |f| post(move |a| a.report(None, f as f32)));
            let version = ytdlp::version(&dir).unwrap_or_default();
            let stopped = cancel.load(Ordering::Relaxed);
            post(move |a| {
                a.finish();
                match outcome {
                    Ok(true) => a.toast(tr!("yt-dlp 已更新至 {version}", version = version)),
                    Ok(false) => a.toast(tr!("yt-dlp 已是最新版本")),
                    Err(_) if stopped => a.toast(tr!("已停止")),
                    Err(e) => a.warn(tr!("无法下载 yt-dlp: {error}", error = e)),
                }
            });
        });
    }
}

pub fn connect(ui: &AppWindow) {
    ui.global::<Main>().on_open_links(|| with(App::open_links));
    let v = ui.global::<LinkView>();
    v.on_edited(|| with(|a| a.show_links()));
    v.on_apply(|| with(App::apply_links));
    v.on_update_tool(|| with(App::update_tool));
}
