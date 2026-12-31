//! 自动化测试用：按脚本模拟鼠标键盘并截图。只在调试版里有。
//!
//! 环境变量 `CSM_SCRIPT` 指向脚本文件，每行一条命令：
//! `wait 毫秒`、`click x y`、`rclick x y`、`dclick x y`、`hover x y`、`drag x1 y1 x2 y2`、`wheel x y dy`、
//! `key 名称`（可写 `ctrl+shift+z`）、`type 文字`、`drop 路径`、`size 宽 高`、`shot 文件`、
//! `answer 路径`（代替下一个文件对话框的选择）、`paste 图片`（当作剪贴板里的图片）、`link 文字`（当作剪贴板里的文字，导入其中的链接）、`dump`、`quit`

use std::collections::VecDeque;
use std::time::Duration;

use csm_media::stills::Picture;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, SharedString, Timer};

use crate::*;

thread_local! {
    static ANSWER: std::cell::RefCell<Option<std::path::PathBuf>> = const { std::cell::RefCell::new(None) };
}

pub fn take_answer() -> Option<std::path::PathBuf> {
    ANSWER.take()
}

pub fn start(ui: &AppWindow) {
    let Some(path) = std::env::var_os("CSM_SCRIPT") else { return };
    let text = std::fs::read_to_string(path).expect("读不到脚本");
    let lines: VecDeque<String> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(Into::into).collect();
    let weak = ui.as_weak();
    Timer::single_shot(Duration::from_millis(300), move || next(weak, lines));
}

fn next(weak: slint::Weak<AppWindow>, mut lines: VecDeque<String>) {
    let (Some(ui), Some(line)) = (weak.upgrade(), lines.pop_front()) else { return };
    let mut parts = line.splitn(2, ' ');
    let (command, rest) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let n: Vec<f32> = rest.split_whitespace().filter_map(|v| v.parse().ok()).collect();
    let at = |i: usize| LogicalPosition::new(n[i], n[i + 1]);
    let send = |e: WindowEvent| ui.window().dispatch_event(e);
    let button = if command == "rclick" { PointerEventButton::Right } else { PointerEventButton::Left };
    let click = |p: LogicalPosition| {
        send(WindowEvent::PointerMoved { position: p });
        send(WindowEvent::PointerPressed { position: p, button });
        send(WindowEvent::PointerReleased { position: p, button });
    };
    let mut pause = 60;
    match command {
        "wait" => pause = n[0] as u64,
        "click" | "rclick" => click(at(0)),
        "dclick" => {
            click(at(0));
            click(at(0));
        }
        "hover" => send(WindowEvent::PointerMoved { position: at(0) }),
        "press" => {
            send(WindowEvent::PointerMoved { position: at(0) });
            send(WindowEvent::PointerPressed { position: at(0), button });
        }
        "release" => send(WindowEvent::PointerReleased { position: at(0), button }),
        "drag" => {
            // 拆成几步移动，让界面跟得上
            let steps = 8;
            let mut more = vec![format!("press {} {}", n[0], n[1])];
            for i in 1..=steps {
                let k = i as f32 / steps as f32;
                more.push(format!("hover {} {}", n[0] + (n[2] - n[0]) * k, n[1] + (n[3] - n[1]) * k));
            }
            more.push(format!("release {} {}", n[2], n[3]));
            more.into_iter().rev().for_each(|l| lines.push_front(l));
        }
        "wheel" => send(WindowEvent::PointerScrolled { position: at(0), delta_x: 0.0, delta_y: n[2] }),
        "type" => rest.chars().for_each(|c| press_key(&ui, &c.to_string())),
        "key" => {
            let mut keys: Vec<SharedString> = rest.split('+').map(key_text).collect();
            let last = keys.pop().unwrap();
            keys.iter().for_each(|k| send(WindowEvent::KeyPressed { text: k.clone() }));
            press_key(&ui, &last);
            keys.iter().rev().for_each(|k| send(WindowEvent::KeyReleased { text: k.clone() }));
        }
        "drop" => {
            let path = std::path::PathBuf::from(rest);
            app::with(move |a| a.add_paths(vec![path]));
        }
        "answer" => ANSWER.set(Some(rest.into())),
        "paste" => {
            let image = slint::Image::load_from_path(rest.as_ref()).ok().and_then(|i| i.to_rgba8()).expect("读不到图片");
            let picture = Picture { width: image.width(), height: image.height(), rgba: image.as_bytes().to_vec() };
            app::with(move |a| a.paste_picture(picture));
        }
        "link" => {
            let links = csm_services::links::extract(rest);
            app::with(move |a| a.paste_links(links));
        }
        "size" => ui.window().set_size(slint::LogicalSize::new(n[0], n[1])),
        "shot" => match ui.window().take_snapshot() {
            Ok(s) => {
                let picture = Picture { width: s.width(), height: s.height(), rgba: s.as_bytes().to_vec() };
                picture.save_png(rest.as_ref()).expect("截图没能保存");
            }
            Err(e) => println!("截图失败: {e}"),
        },
        "dump" => app::with(|a| println!("{}", a.log_text())),
        "quit" => {
            let _ = slint::quit_event_loop();
            return;
        }
        other => panic!("不认识的脚本命令: {other}"),
    }
    Timer::single_shot(Duration::from_millis(pause), move || next(weak, lines));
}

fn press_key(ui: &AppWindow, text: &str) {
    ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.into() });
    ui.window().dispatch_event(WindowEvent::KeyReleased { text: text.into() });
}

fn key_text(name: &str) -> SharedString {
    match name.to_ascii_lowercase().as_str() {
        "ctrl" => Key::Control.into(),
        "shift" => Key::Shift.into(),
        "enter" => Key::Return.into(),
        "escape" => Key::Escape.into(),
        "delete" => Key::Delete.into(),
        "backspace" => Key::Backspace.into(),
        "tab" => Key::Tab.into(),
        "space" => " ".into(),
        "left" => Key::LeftArrow.into(),
        "right" => Key::RightArrow.into(),
        "up" => Key::UpArrow.into(),
        "down" => Key::DownArrow.into(),
        "home" => Key::Home.into(),
        "end" => Key::End.into(),
        _ => name.into(),
    }
}
