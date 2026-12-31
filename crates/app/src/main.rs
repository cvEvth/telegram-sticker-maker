#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

slint::include_modules!();

mod app;
mod compare;
mod convert;
mod doc;
mod editor;
mod emoji;
mod grid;
mod jobs;
mod links;
mod menu;
mod mosaic;
mod platform;
mod pool;
mod prefs;
mod preview;
mod results;
#[cfg(debug_assertions)]
mod script;
mod shape;
mod updates;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use csm_core::tr;
use csm_services::paths;
use csm_services::secrets::{KeyringStore, MemoryStore, SecretStore};
use csm_services::settings::Settings;
use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent};
use slint::{CloseRequestResponse, ComponentHandle, LogicalSize, Timer};

use app::{App, with};

fn main() {
    let config_dir = paths::config_dir();
    start_log(&config_dir);
    platform::prefer_ui_thread();
    csm_media::av::init();

    // 指定了配置目录说明在测试，不去碰系统凭据库
    let testing = std::env::var_os("CSM_CONFIG_DIR").is_some();
    let secrets: Arc<dyn SecretStore> = if testing { Arc::new(MemoryStore::default()) } else { Arc::new(KeyringStore) };
    let loaded = Settings::load(&config_dir, &*secrets);

    app::set_language(&loaded.settings);
    let ui = match open_window() {
        Ok(ui) => ui,
        Err(e) => {
            log::error!("界面启动失败: {e}");
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title("cvEvth Sticker Maker")
                .set_description(tr!("界面启动失败，请更新显卡驱动后重试。\n{error}", error = e))
                .show();
            return;
        }
    };
    ui.global::<T>().on_lookup(|text, _| csm_core::i18n::translate(&text, &[]).into());
    ui.global::<Theme>().set_motion(platform::wants_motion());
    connect(&ui);

    let mut app = App::new(ui.clone_strong(), loaded.settings, config_dir, secrets);
    app.apply_language();
    app.apply_theme();
    ui.global::<Grid>().set_list(app.settings.list_view);
    let [w, h] = app.settings.window_size;
    if w > 0 && h > 0 {
        ui.window().set_size(LogicalSize::new(w as f32, h as f32));
    }
    ui.window().set_maximized(app.settings.window_maximized);
    loaded.notices.into_iter().for_each(|n| app.warn(n));
    app.restore();
    app.after_update();
    app.add_paths(std::env::args_os().skip(1).map(PathBuf::from).filter(|p| p.exists()).collect());
    app::install(app);

    watch_window(&ui);
    if !testing {
        Timer::single_shot(Duration::from_secs(4), || {
            with(|a| {
                if a.settings.auto_update_check {
                    a.check_update(false);
                }
            })
        });
    }
    #[cfg(debug_assertions)]
    script::start(&ui);

    if let Err(e) = ui.run() {
        log::error!("{e}");
    }
    if let Some(mut app) = app::uninstall() {
        let next = app.take_next();
        app.shut_down();
        if let Some(next) = next {
            next.run();
        }
    }
}

/// 优先用 Skia（显卡加速）；驱动有问题时退到纯软件绘制
fn open_window() -> Result<AppWindow, slint::PlatformError> {
    slint::BackendSelector::new().backend_name("winit".into()).renderer_name("skia".into()).select()?;
    AppWindow::new()
}

fn connect(ui: &AppWindow) {
    grid::connect(ui);
    preview::connect(ui);
    emoji::connect(ui);
    menu::connect(ui);
    mosaic::connect(ui);
    compare::connect(ui);
    links::connect(ui);
    shape::connect(ui);
    prefs::connect(ui);
    editor::connect(ui);
    updates::connect(ui);

    let t = ui.global::<Toasts>();
    t.on_act(|id| with(move |a| a.act_toast(id)));
    t.on_close(|id| with(move |a| a.close_toast(id)));

    let m = ui.global::<Main>();
    m.on_key(|key, ctrl, shift| app::ask(|a| a.key(&key, ctrl, shift)));
    m.on_add(|| with(App::pick_files));
    m.on_add_folder(|| with(App::pick_folder));
    m.on_undo(|| with(App::undo));
    m.on_redo(|| with(App::redo));
    m.on_ai_all(|| with(App::ai_missing));
    m.on_start(|| with(|a| a.start_batch(None)));
    m.on_stop(|| with(App::stop_batch));
    m.on_open_settings(|| with(|a| a.open_settings(a.ui.global::<Prefs>().get_tab())));
    m.on_stop_activity(|| with(App::stop_activity));
    m.on_set_filter(|f| with(move |a| a.set_filter(f)));
    m.on_open_site(|| platform::open_url(app::SITE_URL));
    m.on_open_bot(|| platform::open_url(app::BOT_URL));
    m.on_reveal_output(|| with(App::open_output));
    m.on_close_layer(|| with(App::close_layer));
    m.on_copy_log(|| {
        with(|a| {
            let copied = arboard::Clipboard::new().and_then(|mut c| c.set_text(a.log_text())).is_ok();
            a.toast(if copied { csm_core::tr!("已复制") } else { csm_core::tr!("复制失败") });
        })
    });
}

/// 拖放文件、系统主题变化、窗口最小化、关闭
fn watch_window(ui: &AppWindow) {
    let weak = ui.as_weak();
    ui.window().on_winit_window_event(move |window, event| {
        let hover = |on| {
            if let Some(ui) = weak.upgrade() {
                ui.global::<Main>().set_drop_hover(on);
            }
        };
        match event {
            WindowEvent::HoveredFile(_) => hover(true),
            WindowEvent::HoveredFileCancelled => hover(false),
            WindowEvent::DroppedFile(path) => {
                hover(false);
                // 系统逐个报告文件，攒到一起再处理
                let path = path.clone();
                with(move |a| a.dropped(path));
            }
            WindowEvent::ThemeChanged(_) => with(App::apply_theme),
            WindowEvent::Occluded(hidden) => {
                let hidden = *hidden;
                with(move |a| a.pause_preview(hidden));
            }
            WindowEvent::Resized(_) => {
                let hidden = window.is_minimized();
                with(move |a| a.pause_preview(hidden));
            }
            _ => {}
        }
        EventResult::Propagate
    });
    ui.window().on_close_requested(|| {
        with(|a| {
            let w = a.ui.window();
            let size = w.size().to_logical(w.scale_factor());
            a.settings.window_maximized = w.is_maximized();
            if !w.is_maximized() && !w.is_minimized() {
                a.settings.window_size = [size.width.round() as u32, size.height.round() as u32];
            }
            a.settings.list_view = a.ui.global::<Grid>().get_list();
            a.settings.emoji_advance = a.ui.global::<Inspector>().get_advance();
        });
        CloseRequestResponse::HideWindow
    });
}

/// 日志写到配置目录的 app.log，每次启动重写；崩溃信息也记在里面
fn start_log(dir: &Path) {
    struct FileLog(parking_lot::Mutex<std::fs::File>);
    impl log::Log for FileLog {
        fn enabled(&self, m: &log::Metadata) -> bool {
            // 图形库等第三方的提醒对用户没用，只记它们的错误
            let ours = m.target().starts_with("csm") || m.target().starts_with("cvEvth");
            m.level() <= if ours { log::Level::Info } else { log::Level::Error }
        }
        fn log(&self, r: &log::Record) {
            if self.enabled(r.metadata()) {
                let _ = writeln!(self.0.lock(), "{} {} {}", chrono::Local::now().format("%F %T%.3f"), r.level(), r.args());
            }
        }
        fn flush(&self) {}
    }
    if let Ok(file) = std::fs::File::create(dir.join("app.log")) {
        let _ = log::set_boxed_logger(Box::new(FileLog(parking_lot::Mutex::new(file))));
        log::set_max_level(log::LevelFilter::Info);
    }
    let old = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("{info}");
        old(info);
    }));
}
