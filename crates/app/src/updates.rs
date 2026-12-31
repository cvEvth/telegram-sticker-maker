//! 软件更新：提醒、显示更新内容、下载、安装并重启。

use std::path::{Path, PathBuf};
use std::process::Command;

use csm_core::format::format_bytes;
use csm_core::tr;
use csm_media::{Cancel, cancel_flag};
use csm_services::update::{self, Method, Package, Ready, Release};
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::app::{App, ToastAction, post, spawn, with};

use crate::*;

const VERSION: &str = env!("CSM_VERSION");

#[derive(Default)]
pub struct Updates {
    release: Option<Release>,
    download: Option<Cancel>,
    ready: Option<Ready>,
    /// 退出后要运行的
    next: Option<Next>,
}

/// 软件退出后运行的程序，用来接着完成更新
pub struct Next {
    program: PathBuf,
    args: Vec<String>,
}

impl Next {
    pub fn run(self) {
        if let Err(e) = Command::new(&self.program).args(self.args).spawn() {
            log::error!("无法运行 {}: {e}", self.program.display());
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title("cvEvth Sticker Maker")
                .set_description(tr!("更新失败: {error}", error = e))
                .show();
        }
    }
}

fn program() -> Option<(PathBuf, PathBuf)> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.to_path_buf();
    Some((exe, dir))
}

fn cache(config_dir: &Path) -> PathBuf {
    config_dir.join("update")
}

/// Markdown 的更新内容换成逐行的文字
fn lines(changes: &str) -> Vec<ChangeLine> {
    let line = |l: &str| {
        let l = l.trim().replace("**", "").replace('`', "");
        let head = l.starts_with('#');
        let text = l.trim_start_matches('#').trim_start();
        ChangeLine { bullet: !head && text.starts_with("- "), head, text: text.strip_prefix("- ").unwrap_or(text).into() }
    };
    changes.lines().filter(|l| !l.trim().is_empty()).map(line).collect()
}

impl App {
    /// 启动时：清理上次更新的残留，刚更新过就说一声
    pub fn after_update(&mut self) {
        let last = std::mem::replace(&mut self.settings.last_version, VERSION.into());
        if last != VERSION {
            self.save_settings();
            if !last.is_empty() && update::compare_versions(VERSION, &last).is_gt() {
                self.toast(tr!("已更新至 {version}", version = VERSION));
            }
        }
        let cache = cache(&self.config_dir);
        if let Some((_, dir)) = program() {
            spawn("清理更新残留", move || update::clean_up(&dir, &cache));
        }
    }

    /// `asked`：用户主动点的，结果都要告诉他；否则只在顶栏提醒
    pub fn check_update(&mut self, asked: bool) {
        // 正在下载或已经下载好，直接看进度
        if self.updates.download.is_some() || self.updates.ready.is_some() {
            if asked {
                self.open_update();
            }
            return;
        }
        if asked {
            self.ui.global::<Prefs>().set_update_note(tr!("正在检查…").into());
        }
        spawn("检查更新", move || {
            let result = update::check(VERSION);
            post(move |a| {
                let note = match result {
                    Ok(Some(r)) => {
                        a.note(tr!("有新版本 {version}", version = r.version));
                        a.found(r, asked);
                        String::new()
                    }
                    Ok(None) => tr!("已是最新版本"),
                    Err(e) => tr!("检查更新失败: {error}", error = e),
                };
                if asked {
                    a.ui.global::<Prefs>().set_update_note(note.into());
                }
            });
        });
    }

    fn found(&mut self, release: Release, asked: bool) {
        let skipped = release.version == self.settings.skipped_version;
        let method = self.method(&release);
        let v = self.ui.global::<UpdateView>();
        v.set_versions(format!("{VERSION} → {}", release.version).into());
        v.set_changes(ModelRc::new(VecModel::from(lines(&release.changes))));
        v.set_manual(method == Method::Manual);
        v.set_size(size_of(&method).map(format_bytes).unwrap_or_default().into());
        v.set_problem("".into());
        self.updates.release = Some(release);
        if asked {
            self.open_update();
        }
        if asked || !skipped {
            self.sync_update();
        }
    }

    fn method(&self, release: &Release) -> Method {
        program().map_or(Method::Manual, |(_, dir)| update::method(&dir, release))
    }

    pub fn open_update(&mut self) {
        self.sync_update();
        self.open_layer(Layer::Update);
    }

    /// 顶栏按钮和对话框的状态
    fn sync_update(&self) {
        let Some(release) = &self.updates.release else { return };
        let v = self.ui.global::<UpdateView>();
        v.set_downloading(self.updates.download.is_some());
        v.set_ready(self.updates.ready.is_some());
        let text =
            if self.updates.ready.is_some() { tr!("重启并更新") } else { tr!("新版本 {version}", version = release.version) };
        self.main().set_update_text(text.into());
    }

    fn start_update(&mut self) {
        if self.updates.ready.is_some() {
            self.install_update();
            return;
        }
        let (Some(release), Some((_, dir)), None) = (&self.updates.release, program(), &self.updates.download) else { return };
        let (method, cache, cancel) = (self.method(release), cache(&self.config_dir), cancel_flag());
        self.updates.download = Some(cancel.clone());
        let v = self.ui.global::<UpdateView>();
        v.set_problem("".into());
        v.set_progress(0.0);
        self.sync_update();
        spawn("下载更新", move || {
            // 每个百分点报告一次就够了
            let mut shown = 0;
            let result = update::download(&method, &dir, &cache, &cancel, &mut |f| {
                let percent = (f * 100.0) as i32;
                if percent > shown {
                    shown = percent;
                    post(move |a| a.ui.global::<UpdateView>().set_progress(percent as f32 / 100.0));
                }
            });
            let cancelled = cancel.load(std::sync::atomic::Ordering::Relaxed);
            post(move |a| a.downloaded(result, cancelled));
        });
    }

    fn downloaded(&mut self, result: Result<Ready, String>, cancelled: bool) {
        self.updates.download = None;
        let watching = self.main().get_layer() == Layer::Update;
        match result {
            Ok(_) if cancelled => {}
            Ok(ready) => {
                self.updates.ready = Some(ready);
                // 还在看着对话框就接着装；去忙别的了就不打断
                if watching && !self.occupied() {
                    self.install_update();
                } else if !watching {
                    self.offer(tr!("新版本已下载"), tr!("查看"), ToastAction::Update);
                }
            }
            Err(_) if cancelled => {}
            Err(e) => {
                let text = tr!("更新失败: {error}", error = e);
                self.ui.global::<UpdateView>().set_problem(text.as_str().into());
                if watching { self.note(text) } else { self.warn(text) }
            }
        }
        self.sync_update();
    }

    fn occupied(&self) -> bool {
        self.converter.is_busy() || self.converter.packaging || self.activity.is_some()
    }

    /// 换好程序文件后退出；列表和设置在退出时保存，然后再启动新版本
    fn install_update(&mut self) {
        if self.occupied() {
            self.toast(tr!("任务进行中，完成后再更新"));
            return;
        }
        let (Some(ready), Some((exe, dir))) = (&self.updates.ready, program()) else { return };
        let next = match ready {
            Ready::Setup(setup) => {
                Next { program: setup.clone(), args: ["/SILENT", "/NORESTART", "/CLOSEAPPLICATIONS", "/relaunch=1"].map(Into::into).into() }
            }
            Ready::Portable(new) => {
                if let Err(e) = update::replace_program(&dir, new, exe.file_name().unwrap_or_default()) {
                    self.ui.global::<UpdateView>().set_problem(tr!("更新失败: {error}", error = e).into());
                    self.updates.ready = None;
                    self.sync_update();
                    return;
                }
                Next { program: exe, args: Vec::new() }
            }
        };
        self.updates.next = Some(next);
        let ui = self.ui.clone_strong();
        // 与用户自己关窗口走同一条路，窗口大小等也会记下来
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            ui.window().dispatch_event(slint::platform::WindowEvent::CloseRequested);
            let _ = slint::quit_event_loop();
        });
    }

    pub fn take_next(&mut self) -> Option<Next> {
        self.updates.next.take()
    }

    fn cancel_update(&mut self) {
        if let Some(cancel) = &self.updates.download {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn skip_update(&mut self) {
        let Some(release) = self.updates.release.take() else { return };
        self.settings.skipped_version = release.version;
        self.save_settings();
        self.main().set_update_text("".into());
        self.close_layer();
    }

    fn open_download_page(&self) {
        platform::open_url(self.updates.release.as_ref().map_or(update::RELEASES_PAGE_URL, |r| &r.page_url));
    }
}

fn size_of(method: &Method) -> Option<u64> {
    match method {
        Method::Setup(Package { size, .. }) | Method::Portable(Package { size, .. }) => Some(*size),
        Method::Manual => None,
    }
}

pub fn connect(ui: &AppWindow) {
    ui.global::<Main>().on_open_update(|| with(App::open_update));
    let v = ui.global::<UpdateView>();
    v.on_start(|| with(App::start_update));
    v.on_cancel(|| with(App::cancel_update));
    v.on_skip(|| with(App::skip_update));
    v.on_open_page(|| with(|a| a.open_download_page()));
    let p = ui.global::<Prefs>();
    p.on_check_update(|| with(|a| a.check_update(true)));
    p.on_set_auto_update(|on| with(move |a| a.set(|s| s.auto_update_check = on)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_becomes_plain_lines() {
        let l = lines("- 新增：`甲` **乙**\n\n### v1 的改动\n说明");
        let got: Vec<_> = l.iter().map(|l| (l.text.as_str(), l.bullet, l.head)).collect();
        assert_eq!(got, [("新增：甲 乙", true, false), ("v1 的改动", false, true), ("说明", false, false)]);
    }
}
