slint::include_modules!();

use slint::{ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};

fn load(path: &str) -> Image {
    let img = image::open(path).unwrap().to_rgba8();
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&img, img.width(), img.height()))
}

// 临时：用样例数据验证界面和渲染
fn main() {
    let dir = std::env::args().nth(1).unwrap();
    let dark = std::env::args().nth(2).as_deref() != Some("light");
    slint::BackendSelector::new().backend_name("winit".into()).renderer_name("skia".into()).select().unwrap();
    let ui = AppWindow::new().unwrap();
    ui.global::<Theme>().set_dark(dark);
    let emoji = ["😆", "🥰", "", "😴", "👋", "🤔", "😭"];
    use CardState::*;
    let states = [Done, Done, Running, Pending, Failed, Stale, Done];
    let sizes = [("203 KB", 0.79), ("195 KB", 0.76), ("", 0.0), ("待转换", 0.0), ("", 0.0), ("已改动", 0.6), ("252 KB", 0.98)];
    let cards: Vec<Card> = (0..7).map(|i| Card {
        index: i as i32, number: format!("{:03}", i + 1).into(), name: "物语.mp4".into(),
        thumb: load(&format!("{dir}/t{i}.png")), has_thumb: true, emoji: emoji[i].into(),
        length: ["2.3s", "1.7s", "2.1s", "", "9.0s", "0.9s", "2.0s"][i].into(), is_video: i != 3, state: states[i],
        note: if i == 4 { "体积超限".into() } else { "".into() }, size_text: sizes[i].0.into(), fill: sizes[i].1, progress: 0.62, selected: i == 0,
    }).collect();
    let g = ui.global::<Grid>();
    g.set_total(7);
    g.set_cards(ModelRc::new(VecModel::from(cards)));
    let s = ui.global::<Inspector>();
    s.set_count(1); s.set_title("物语.mp4".into()); s.set_spec("640×640 · 2.3 秒 · 25 fps".into());
    s.set_preview(load(&format!("{dir}/t0.png"))); s.set_has_preview(true); s.set_has_result(true); s.set_side(1);
    s.set_emoji("😆".into()); s.set_keywords(ModelRc::new(VecModel::from(vec!["开心".into(), "大笑".into()])));
    s.set_result_spec("512×512 · 24 fps".into()); s.set_size_text("203 / 256 KB".into()); s.set_fill(0.79);
    let m = ui.global::<Main>();
    m.set_n_all(7); m.set_n_todo(3); m.set_n_failed(1); m.set_can_undo(true); m.set_converting(true); m.set_progress(0.45);
    m.set_mode_text("标准贴纸 512".into()); m.set_quality_text("高画质".into()); m.set_output_text("压缩包".into());
    m.set_status("正在转换第 3 张，共 7 张".into()); m.set_action("停止".into());
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(1200), move || {
        let shot = weak.unwrap().window().take_snapshot().unwrap();
        image::save_buffer(format!("{dir}/shot_{}.png", if dark { "dark" } else { "light" }), shot.as_bytes(), shot.width(), shot.height(), image::ColorType::Rgba8).unwrap();
        slint::quit_event_loop().unwrap();
    });
    ui.run().unwrap();
}
