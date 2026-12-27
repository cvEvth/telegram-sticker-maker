//! 用真实文件检查引擎。素材的第 n 帧亮度是 20 + n % 25 * 8，看亮度就知道取到了哪一帧。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use tsm_core::look::Look;
use tsm_core::model::{Rect, Size, StickerTask};
use tsm_core::mosaic::Mosaic;
use tsm_core::spec::{EncodePreset, OutputMode};
use tsm_core::webm_duration;
use tsm_media::encoder::{Request, encode};
use tsm_media::player::{Player, Update};
use tsm_media::reader::{Options, Reader};
use tsm_media::sheet::{Shared, Tile};
use tsm_media::{cancel_flag, export, probe::probe, stills};

const PATTERN: &str = "geq=lum='20+mod(N,25)*8':cb=128:cr=128";

struct Media {
    dir: tempfile::TempDir,
}

fn ffmpeg(dir: &Path, args: &str, output: &str) {
    let status = Command::new(export::ffmpeg_path())
        .current_dir(dir)
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(args.split('|').map(str::trim))
        .arg(output)
        .status()
        .expect("需要 ffmpeg");
    assert!(status.success(), "生成 {output} 失败");
}

static MEDIA: LazyLock<Media> = LazyLock::new(|| {
    tsm_media::av::init();
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let video = |size: &str, rate: u32| format!("-f|lavfi|-i|nullsrc=s={size}:r={rate},{PATTERN}");
    // 关键帧隔 2 秒，带 B 帧
    ffmpeg(d, &format!("{}|-f|lavfi|-i|sine=f=440:r=48000|-t|6|-c:v|mpeg4|-q:v|2|-g|60|-bf|2|-c:a|aac", video("320x180", 30)), "main.mp4");
    ffmpeg(d, "-i|main.mp4|-c|copy|-an", "silent.mkv");
    ffmpeg(d, "-display_rotation:v:0|90|-i|main.mp4|-c|copy|-t|1", "rotated.mp4");
    // 左半边透明
    let alpha = "format=yuva420p,geq=lum='20+mod(N,25)*8':cb=128:cr=128:a='if(lt(X,W/2),0,255)'";
    ffmpeg(d, &format!("-f|lavfi|-i|nullsrc=s=200x100:r=20,{alpha}|-t|1|-c:v|libvpx-vp9|-pix_fmt|yuva420p|-crf|10|-b:v|0"), "alpha.webm");
    ffmpeg(d, "-f|lavfi|-i|testsrc2=s=300x200:r=25|-t|2", "anim.gif");
    ffmpeg(d, "-f|lavfi|-i|testsrc2=s=300x200:r=10|-t|1|-c:v|libwebp_anim|-lossless|1", "anim.webp");
    ffmpeg(d, "-f|lavfi|-i|mandelbrot=s=1200x800|-frames:v|1", "still.png");
    ffmpeg(d, "-f|lavfi|-i|testsrc2=s=1200x800|-frames:v|1|-q:v|2", "still.jpg");
    Media { dir }
});

fn file(name: &str) -> PathBuf {
    MEDIA.dir.path().join(name)
}

fn task(name: &str) -> StickerTask {
    let path = file(name);
    StickerTask::from_media(path.to_string_lossy(), probe(&path).unwrap())
}

fn luma_index(rgba: &[u8], pixel: usize) -> i32 {
    // 限制范围的亮度 16~235 换算成 0~255 的 RGB
    let v = f64::from(rgba[pixel * 4]) * 219.0 / 255.0 + 16.0;
    ((v - 20.0) / 8.0).round() as i32
}

#[test]
fn probe_reads_every_kind() {
    let i = probe(&file("main.mp4")).unwrap();
    assert_eq!((i.width, i.height, i.fps, i.is_video, i.has_alpha), (320, 180, 30.0, true, false));
    assert!((i.duration - 6.0).abs() < 0.05, "{}", i.duration);

    let i = probe(&file("rotated.mp4")).unwrap();
    assert_eq!(i.size(), Size::new(180, 320), "竖拍视频按摆正后的尺寸");

    let i = probe(&file("alpha.webm")).unwrap();
    assert!(i.has_alpha);
    assert_eq!(i.video_codec, "vp9");

    for (name, seconds, fps) in [("anim.gif", 2.0, 25.0), ("anim.webp", 1.0, 10.0)] {
        let i = probe(&file(name)).unwrap();
        assert_eq!((i.size(), i.is_animated_image, i.is_video), (Size::new(300, 200), true, true), "{name}");
        assert!((i.duration - seconds).abs() < 0.05 && (i.fps - fps).abs() < 0.3, "{name} {} {}", i.duration, i.fps);
    }
    for name in ["still.png", "still.jpg"] {
        let i = probe(&file(name)).unwrap();
        assert_eq!((i.size(), i.is_video, i.has_alpha), (Size::new(1200, 800), false, false), "{name}");
    }
    assert!(probe(&file("missing.mp4")).is_err());
}

#[test]
fn seek_lands_on_the_exact_frame() {
    for name in ["main.mp4", "silent.mkv"] {
        let mut reader = Reader::open(&file(name), Options::default(), &cancel_flag()).unwrap();
        for (frame, inside) in [
            (0, 0.01),
            (1, 0.0),
            (29, 0.03),
            (59, 0.0),
            (60, 0.01),
            (61, 0.0),
            (62, 0.016),
            (100, 0.01),
            (7, 0.0),
            (179, 0.02),
            (45, 0.016),
        ] {
            let t = f64::from(frame) / 30.0 + inside;
            assert!(reader.seek(t).unwrap());
            for next in frame..(frame + 3).min(180) {
                let shot = reader.next_frame().unwrap().unwrap();
                assert!((shot.at - f64::from(next) / 30.0).abs() < 0.002, "{name} 第 {next} 帧的时刻是 {}", shot.at);
                let y = f64::from(shot.frame.packed(1)[320 * 90 + 160]);
                assert_eq!(((y - 20.0) / 8.0).round() as i32, next % 25, "{name} 定位 {t}");
            }
        }
        assert!(reader.seek(100.0).unwrap(), "超过末尾停在最后一帧");
        assert!((reader.next_frame().unwrap().unwrap().at - 179.0 / 30.0).abs() < 0.002);
    }
}

#[test]
fn stills_apply_crop_mirror_and_shape() {
    let mut t = task("main.mp4");
    t.start_time = Some(2.0);
    let p = stills::thumbnail(&t, 160, &cancel_flag()).unwrap();
    assert_eq!((p.width, p.height), (160, 90));
    assert_eq!(luma_index(&p.rgba, 160 * 45 + 80), 60 % 25);

    let mut a = task("alpha.webm");
    let p = stills::thumbnail(&a, 400, &cancel_flag()).unwrap();
    let alpha = |p: &stills::Picture, x: u32, y: u32| p.rgba[((y * p.width + x) * 4 + 3) as usize];
    assert_eq!((alpha(&p, 20, 50), alpha(&p, 180, 50)), (0, 255), "保留素材透明");
    a.mirror = true;
    let p = stills::thumbnail(&a, 400, &cancel_flag()).unwrap();
    assert_eq!((alpha(&p, 20, 50), alpha(&p, 180, 50)), (255, 0), "镜像");
    a.crop = Some(Rect::new(0, 0, 100, 100));
    a.crop_radius = 1.0;
    let p = stills::thumbnail(&a, 400, &cancel_flag()).unwrap();
    assert_eq!((p.width, p.height), (100, 100));
    assert_eq!((alpha(&p, 50, 50), alpha(&p, 1, 1)), (255, 0), "圆形");
    assert!(stills::ai_image(&t, &cancel_flag()).unwrap().starts_with(&[0xff, 0xd8]));
}

#[test]
fn filmstrip_gives_each_requested_moment() {
    let times: Vec<f64> = (0..12).map(|i| f64::from(i) * 0.5 + 0.01).collect();
    let mut seen = Vec::new();
    stills::filmstrip(&file("main.mp4"), &times, Size::new(80, 45), Size::new(320, 180), &cancel_flag(), |i, p| {
        seen.push((i, luma_index(&p.rgba, 80 * 22 + 40)));
        true
    })
    .unwrap();
    let expected: Vec<_> = (0..12).map(|i| (i, i as i32 * 15 % 25)).collect();
    assert_eq!(seen, expected);
}

fn convert(t: &StickerTask, mode: OutputMode, preset: EncodePreset, name: &str) -> (PathBuf, tsm_media::encoder::Encoded) {
    convert_part(t, mode, preset, name, None)
}

fn convert_part(
    t: &StickerTask,
    mode: OutputMode,
    preset: EncodePreset,
    name: &str,
    tile: Option<Tile<'_>>,
) -> (PathBuf, tsm_media::encoder::Encoded) {
    let output = file(name);
    let mut last = 0.0;
    let request = Request { task: t, mode, preset, output: &output, threads: 4, tile };
    let done = encode(&request, &cancel_flag(), &mut |f, text| {
        assert!(f >= last - 1e-4 && f <= 1.0 && !text.is_empty(), "进度倒退 {last} → {f}");
        last = f;
    })
    .unwrap();
    assert_eq!(std::fs::metadata(&output).unwrap().len(), done.size);
    assert!(!output.with_extension("part").exists());
    (output, done)
}

#[test]
fn video_sticker_meets_telegram_rules() {
    let mut t = task("main.mp4");
    (t.start_time, t.end_time) = (Some(1.0), Some(3.0));
    for (preset, name) in [(EncodePreset::Quality, "q.webm"), (EncodePreset::Fast, "f.webm")] {
        let (path, done) = convert(&t, OutputMode::Sticker, preset, name);
        let i = probe(&path).unwrap();
        assert_eq!((i.size(), i.video_codec.as_str(), i.fps), (Size::new(512, 288), "vp9", 30.0));
        assert!((i.duration - 2.0).abs() < 0.04, "{}", i.duration);
        assert!(done.size <= 256 * 1024);
        // 逐帧核对：片段从第 30 帧开始，不多不少 60 帧
        let mut reader = Reader::open(&path, Options { threads: 0, audio: true }, &cancel_flag()).unwrap();
        assert!(!reader.has_audio());
        let mut n = 0;
        while let Some(f) = reader.next_frame().unwrap() {
            let y = f64::from(f.frame.packed(1)[512 * 144 + 256]);
            assert_eq!(((y - 20.0) / 8.0).round() as i32, (30 + n) % 25, "{name} 第 {n} 帧");
            n += 1;
        }
        assert_eq!(n, 60, "{name}");
    }
}

#[test]
fn long_clip_keeps_frames_but_reports_short_duration() {
    let (path, _) = convert(&task("main.mp4"), OutputMode::Sticker, EncodePreset::Fast, "long.webm");
    assert_eq!(webm_duration::read(&path), Some(2.99));
    let mut reader = Reader::open(&path, Options::default(), &cancel_flag()).unwrap();
    let mut n = 0;
    while reader.next_frame().unwrap().is_some() {
        n += 1;
    }
    assert!(n >= 6 * 12, "{n}");
}

#[test]
fn emoji_and_alpha_outputs_are_transparent() {
    let mut t = task("main.mp4");
    t.end_time = Some(1.0);
    let (path, done) = convert(&t, OutputMode::Emoji, EncodePreset::Quality, "emoji.webm");
    let i = probe(&path).unwrap();
    assert_eq!((i.size(), i.has_alpha), (Size::new(100, 100), true));
    assert!(done.size <= 64 * 1024);

    let (path, _) = convert(&task("alpha.webm"), OutputMode::Sticker, EncodePreset::Quality, "alpha_out.webm");
    let out = task(path.file_name().unwrap().to_str().unwrap());
    assert!(out.info.has_alpha);
    let p = stills::thumbnail(&out, 512, &cancel_flag()).unwrap();
    let alpha = |x: u32| p.rgba[((128 * p.width + x) * 4 + 3) as usize];
    assert!(alpha(50) < 8 && alpha(460) > 247, "{} {}", alpha(50), alpha(460));
}

/// 拼图的每一块分别转换，再按顺序拼回去，要和整张图一样；圆角只切外圈
#[test]
fn mosaic_tiles_join_into_the_rounded_whole() {
    // 10×10 的圆形连角上整块透明的格子都有
    // 最后两组加白边：范围缩进去一点，阴影在边上那一圈里
    for (name, (cols, rows), radius, outline, solid) in [
        ("still.png", (6, 4), 0.5, 0, 20),
        ("anim.gif", (3, 2), 0.5, 0, 2),
        ("anim.gif", (3, 2), 0.0, 0, 6),
        ("still.png", (10, 10), 1.0, 0, 60),
        ("still.png", (6, 4), 0.5, 16, 8),
        ("anim.gif", (3, 2), 0.5, 16, 0),
    ] {
        let mut t = task(name);
        (t.mirror, t.crop_radius, t.mosaic) = (true, radius, Some((cols, rows)));
        t.look = Look { outline, shadow: outline > 0, ..Default::default() };
        if name == "anim.gif" {
            t.end_time = Some(0.4);
        }
        let m = Mosaic::of(&t).unwrap();
        let side = m.side.min(100) as usize;
        let all = m.whole(&t);
        let shared = Shared::default();
        let whole = stills::thumbnail(&all, side as i32 * cols.max(rows), &cancel_flag()).unwrap();
        assert_eq!((whole.width, whole.height), ((cols as usize * side) as u32, (rows as usize * side) as u32));
        let (mut alpha_error, mut color_error, mut opaque) = (0.0, 0.0, 0);
        for i in 0..m.count() {
            let tile = Tile { shared: &shared, cols, rows, index: i };
            let output = format!("tile-{name}-{radius}-{outline}-{cols}-{i}.{}", t.output_extension());
            let (path, done) = convert_part(&all, OutputMode::Emoji, EncodePreset::Fast, &output, Some(tile));
            assert!(done.size <= 64 * 1024 && done.canvas == Size::new(100, 100));
            let tile = StickerTask::from_media(path.to_string_lossy(), probe(&path).unwrap());
            let picture = stills::thumbnail(&tile, side as i32, &cancel_flag()).unwrap();
            opaque += usize::from(picture.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
            for (n, p) in picture.rgba.as_chunks::<4>().0.iter().enumerate() {
                let (x, y) = (i % cols as usize * side + n % side, i / cols as usize * side + n / side);
                let at = (y * whole.width as usize + x) * 4;
                let q = &whole.rgba[at..at + 4];
                alpha_error += f64::from(p[3].abs_diff(q[3]));
                // 透明处的颜色不算
                let k = f64::from(q[3].min(p[3])) / 255.0;
                color_error += (0..3).map(|c| f64::from(p[c].abs_diff(q[c]))).sum::<f64>() / 3.0 * k;
            }
        }
        let pixels = f64::from(whole.width * whole.height);
        println!("{name} {cols}x{rows} {radius} {outline}: {:.2} {:.2} {opaque}", alpha_error / pixels, color_error / pixels);
        assert_eq!(opaque, solid, "{name} {cols}x{rows} {radius}");
        assert!(alpha_error / pixels < 2.0 && color_error / pixels < 8.0);
    }
}

/// 整张画面太大、放不进内存时走临时文件，每块仍要拿到自己的画面
#[test]
fn long_mosaic_keeps_every_frame_in_order() {
    let mut t = task("main.mp4");
    t.mosaic = Some((12, 8));
    let m = Mosaic::of(&t).unwrap();
    let (all, shared) = (m.whole(&t), Shared::default());
    for index in [0, 50, m.count() - 1] {
        let tile = Tile { shared: &shared, cols: m.cols, rows: m.rows, index };
        let (path, _) = convert_part(&all, OutputMode::Emoji, EncodePreset::Fast, &format!("long-{index}.webm"), Some(tile));
        let mut reader = Reader::open(&path, Options::default(), &cancel_flag()).unwrap();
        let mut times = 0;
        while let Some(f) = reader.next_frame().unwrap() {
            times += 1;
            if times % 20 == 10 {
                let mut raw = Vec::new();
                f.frame.append_part(40, 40, Size::new(2, 2), &mut raw);
                let shown = ((f64::from(raw[0]) - 20.0) / 8.0).round() as i32;
                assert_eq!(shown, (times - 1) % 25, "第 {index} 块第 {times} 帧");
            }
        }
        assert_eq!(times, 180);
    }
}

#[test]
fn outline_and_shadow_fit_the_limits() {
    let look = Look { outline: 16, shadow: true, ..Default::default() };
    let margin = look.margin(512);
    for name in ["main.mp4", "alpha.webm", "still.png"] {
        let mut t = StickerTask { look: look.clone(), ..task(name) };
        if name == "main.mp4" {
            t.end_time = Some(1.0);
        }
        let (path, done) = convert(&t, OutputMode::Sticker, EncodePreset::Quality, &format!("look-{name}.{}", t.output_extension()));
        let i = probe(&path).unwrap();
        assert!(i.has_alpha && i.width == 512 && (!i.is_video || i.height % 16 == 0), "{name} {:?}", i.size());
        assert!(done.size <= if i.is_video { 256 * 1024 } else { 512 * 1024 });
        let p = stills::thumbnail(&StickerTask::from_media(path.to_string_lossy(), i), 512, &cancel_flag()).unwrap();
        let at = |x: i32, y: i32| p.rgba.as_chunks::<4>().0[(y * p.width as i32 + x) as usize];
        // 带透明的素材左半边是空的，白边沿着看得见的那一半
        let edge = if name == "alpha.webm" { 256 } else { margin };
        let (white, inside) = (at(edge - 8, p.height as i32 / 2), at(edge + 8, p.height as i32 / 2));
        assert!(white[..3].iter().all(|c| *c > 235) && white[3] > 240, "{name} {white:?}");
        assert!(inside[0] < 235 && inside[3] > 240, "{name} {inside:?}");
        assert!(at(0, 0)[3] < 12, "{name} {:?}", at(0, 0));
    }
}

#[test]
fn animations_and_stills_convert() {
    for name in ["anim.gif", "anim.webp"] {
        let mut t = task(name);
        t.start_time = Some(0.3);
        let (path, _) = convert(&t, OutputMode::Sticker, EncodePreset::Fast, &format!("{name}.webm"));
        let i = probe(&path).unwrap();
        assert!((i.duration - (t.info.duration - 0.3)).abs() < 0.11, "{name} {}", i.duration);
    }
    for name in ["still.png", "still.jpg"] {
        let started = Instant::now();
        let (path, done) = convert(&task(name), OutputMode::Sticker, EncodePreset::Quality, &format!("{name}.webp"));
        println!("{name}: {} KB {} {:?}", done.size / 1024, done.summary, started.elapsed());
        let i = probe(&path).unwrap();
        assert_eq!((i.size(), i.is_video), (Size::new(512, 341), false));
        assert!(done.size <= 512 * 1024);
        let (_, small) = convert(&task(name), OutputMode::Emoji, EncodePreset::Quality, &format!("{name}.emoji.webp"));
        assert!(small.size <= 64 * 1024);
    }
}

#[test]
fn cancelled_encode_leaves_nothing_behind() {
    let t = task("main.mp4");
    let output = file("cancelled.webm");
    let cancel = cancel_flag();
    let request = Request { task: &t, mode: OutputMode::Sticker, preset: EncodePreset::Quality, output: &output, threads: 4, tile: None };
    let result = encode(&request, &cancel, &mut |f, _| {
        if f > 0.5 {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
    assert!(result.unwrap_err().is_cancelled());
    assert!(!output.exists() && !output.with_extension("part").exists());
}

#[test]
fn export_trims_source_files() {
    let run = |t: &StickerTask, name: &str| {
        let work = tempfile::tempdir().unwrap();
        export::trim(t, work.path(), &file(name), &cancel_flag(), &|_, _| {}).unwrap()
    };
    let mut t = task("main.mp4");
    assert!(run(&t, "whole").is_source_copy);
    (t.start_time, t.end_time) = (Some(2.0), Some(4.0));
    let cut = run(&t, "cut 1.5");
    assert_eq!(cut.file, file("cut 1.5.mp4"));
    assert!((probe(&cut.file).unwrap().duration - 2.0).abs() < 0.2);
    t.crop = Some(Rect::new(0, 0, 100, 100));
    t.crop_radius = 0.5;
    let made = probe(&run(&t, "shaped").file).unwrap();
    assert_eq!((made.size(), made.has_alpha), (Size::new(100, 100), true));
    let mut w = task("anim.webp");
    w.end_time = Some(0.5);
    assert!((probe(&run(&w, "webp").file).unwrap().duration - 0.5).abs() < 0.11);
    // 加了外观：画面变大一圈，带透明，声音还在
    t.look = Look { outline: 10, ..Default::default() };
    let made = run(&t, "outlined").file;
    let i = probe(&made).unwrap();
    assert!(i.has_alpha && i.width > 100 && i.width < 110 && (i.duration - 2.0).abs() < 0.1, "{:?} {}", i.size(), i.duration);
    assert!(Reader::open(&made, Options { audio: true, ..Default::default() }, &cancel_flag()).unwrap().has_audio());
    let mut p = task("still.jpg");
    p.look.outline = 10;
    assert_eq!(run(&p, "framed").extension, "png");
    p.look.outline = 0;
    p.crop = Some(Rect::new(0, 0, 300, 200));
    assert_eq!(probe(&run(&p, "pic").file).unwrap().size(), Size::new(300, 200));
}

// ------------------------------------------------------------------ 播放器

struct Watch {
    player: Player,
    frames: Receiver<(f64, i32, Instant)>,
    stopped: Arc<Mutex<u32>>,
}

fn watch(name: &str, at: f64, range: Option<(f64, f64)>) -> Watch {
    let (tx, frames) = channel();
    let stopped = Arc::new(Mutex::new(0));
    let count = stopped.clone();
    let player = Player::new(true, move |u| match u {
        Update::Frame(f, at, _) => {
            let row = f.rows(4).nth(f.height() as usize / 2).unwrap();
            let _ = tx.send((at, luma_index(row, f.width() as usize / 2), Instant::now()));
        }
        Update::Stopped => *count.lock().unwrap() += 1,
        Update::Failed(e) => panic!("{e}"),
    });
    player.set_volume(0.0);
    player.set_bounds(Size::new(160, 160));
    player.open(&file(name), probe(&file(name)).unwrap().size(), at, range);
    Watch { player, frames, stopped }
}

impl Watch {
    fn next(&self) -> (f64, i32, Instant) {
        self.frames.recv_timeout(Duration::from_secs(5)).expect("等不到画面")
    }
}

#[test]
fn player_seeks_steps_and_stays_paused() {
    let w = watch("main.mp4", 1.0, None);
    assert_eq!(w.next().1, 30 % 25);
    for (t, frame) in [(3.0, 90), (3.2, 96), (3.0, 90), (0.0, 0), (5.99, 179)] {
        w.player.seek(t + 0.001);
        assert_eq!(w.next().1, frame % 25, "{t}");
        assert!((w.player.position() - t).abs() < 0.01);
    }
    w.player.seek(2.0);
    w.next();
    for (step, frame) in [(1, 61), (1, 62), (-1, 61), (-1, 60), (-1, 59)] {
        w.player.step(step);
        assert_eq!(w.next().1, frame % 25);
    }
    assert!(w.frames.recv_timeout(Duration::from_millis(200)).is_err(), "暂停时画面不动");
}

#[test]
fn player_keeps_time_and_loops_without_a_gap() {
    let w = watch("main.mp4", 1.0, Some((1.0, 1.5)));
    w.next();
    w.player.set_playing(true);
    let started = Instant::now();
    let mut shown = Vec::new();
    while started.elapsed() < Duration::from_millis(2300) {
        if let Ok(f) = w.frames.recv_timeout(Duration::from_millis(300)) {
            shown.push(f);
        }
    }
    w.player.set_playing(false);
    assert!(shown.iter().all(|f| (0.999..1.5).contains(&f.0)), "只播区间内的画面");
    let laps = shown.windows(2).filter(|p| p[1].0 < p[0].0).count();
    assert_eq!(laps, 4, "2.3 秒里 0.5 秒的片段应循环 4 次");
    let gaps: Vec<_> = shown.windows(2).skip(3).map(|p| (p[1].2 - p[0].2).as_millis()).collect();
    println!("画面 {} 张，最长间隔 {:?} 毫秒", shown.len(), gaps.iter().max());
    assert!(shown.len() >= 60, "{}", shown.len());
    assert!(gaps.iter().filter(|g| **g > 75).count() <= 2, "衔接处有停顿 {gaps:?}");
}

#[test]
fn player_stops_at_the_end_and_restarts() {
    let w = watch("anim.gif", 1.6, None);
    w.next();
    w.player.set_speed(2.0);
    w.next();
    w.player.set_playing(true);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(*w.stopped.lock().unwrap(), 1);
    assert!(!w.player.is_playing());
    while w.frames.try_recv().is_ok() {}
    w.player.set_playing(true);
    assert!(w.next().0 < 0.1, "再按播放从头开始");
}

/// 样本按 iPhone 照片的结构做成：4 个 HEVC 小块拼成 500×400，四角依次是红、绿、蓝、白，再顺时针转 90°
#[test]
fn heic_tiles_are_joined_and_rotated() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/grid.heic");
    let info = probe(&path).unwrap();
    assert_eq!((info.width, info.height, info.is_video), (400, 500, false));
    let t = StickerTask { input_path: path.to_string_lossy().into_owned(), info, ..Default::default() };
    let picture = stills::thumbnail(&t, 100, &cancel_flag()).unwrap();
    assert_eq!((picture.width, picture.height), (80, 100));
    let at = |x: usize, y: usize| {
        let i = (y * picture.width as usize + x) * 4;
        picture.rgba[i..i + 3].iter().map(|v| *v > 128).collect::<Vec<_>>()
    };
    let (red, green, blue, white) = ([true, false, false], [false, true, false], [false, false, true], [true; 3]);
    assert_eq!([at(10, 10), at(70, 10), at(10, 90), at(70, 90)], [blue, red, white, green]);
    let (out, _) = convert(&t, OutputMode::Sticker, EncodePreset::Quality, "heic.webp");
    assert_eq!(probe(&out).unwrap().size(), Size::new(410, 512));
}
