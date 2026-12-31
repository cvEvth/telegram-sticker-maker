//! 用真实文件检查引擎。播放器在 player.rs 里单独测：它看重时机，不能和这里的编码抢 CPU。

mod common;

use std::path::{Path, PathBuf};
use std::time::Instant;

use common::{file, luma_index};
use csm_core::model::{Rect, Size, StickerTask};
use csm_core::mosaic::Mosaic;
use csm_core::spec::{EncodePreset, OutputMode};
use csm_core::webm_duration;
use csm_media::compare::{self, Comparer};
use csm_media::encoder::{Request, encode};
use csm_media::reader::{Options, Reader};
use csm_media::sheet::{Shared, Tile};
use csm_media::{cancel_flag, export, probe::probe, stills, upscale};

fn task(name: &str) -> StickerTask {
    let path = file(name);
    StickerTask::from_media(path.to_string_lossy(), probe(&path).unwrap())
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

/// 7TV 上有些“动图”只有一帧
#[test]
fn single_frame_animated_webp_is_a_still_image() {
    let rgba = [200, 40, 40, 255].repeat(64 * 64);
    let still = csm_media::webp::encode(&rgba, 64, 64, csm_media::webp::Mode::Lossless { effort: 0 }).unwrap();
    let chunk = |kind: &[u8], body: &[u8]| {
        let mut c = [kind, &(body.len() as u32).to_le_bytes(), body].concat();
        c.resize(c.len() + (body.len() & 1), 0);
        c
    };
    // 画面放在 128×128 画布的 (32, 32) 处
    let frame = [&[16, 0, 0, 16, 0, 0, 63, 0, 0, 63, 0, 0, 100, 0, 0, 0][..], &still[12..]].concat();
    let body = [b"WEBP".to_vec(), chunk(b"VP8X", &[0x12, 0, 0, 0, 127, 0, 0, 127, 0, 0]), chunk(b"ANIM", &[0; 6]), chunk(b"ANMF", &frame)]
        .concat();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("one.webp");
    std::fs::write(&path, chunk(b"RIFF", &body)).unwrap();
    let info = probe(&path).unwrap();
    assert_eq!((info.size(), info.is_video, info.is_animated_image, info.has_alpha), (Size::new(128, 128), false, false, true));
    let mut reader = Reader::open(&path, Options::default(), &cancel_flag()).unwrap();
    let shown = reader.next_frame().unwrap().unwrap();
    assert_eq!((shown.frame.width(), shown.frame.height()), (128, 128));
    assert!(reader.next_frame().unwrap().is_none());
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

fn convert(t: &StickerTask, mode: OutputMode, preset: EncodePreset, name: &str) -> (PathBuf, csm_media::encoder::Encoded) {
    convert_part(t, mode, preset, name, None)
}

fn convert_part(
    t: &StickerTask,
    mode: OutputMode,
    preset: EncodePreset,
    name: &str,
    tile: Option<Tile<'_>>,
) -> (PathBuf, csm_media::encoder::Encoded) {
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
fn trials_stay_within_limits() {
    let mut t = task("main.mp4");
    t.end_time = Some(5.0);
    for (mode, name, limit) in [
        (OutputMode::Sticker, "auto.webm", 256 * 1024),
        (OutputMode::Emoji, "auto_emoji.webm", 64 * 1024),
        (OutputMode::Wechat, "auto.gif", 10_000_000),
    ] {
        let output = file(name);
        let mut last = 0.0;
        let request = Request { task: &t, mode, preset: EncodePreset::Quality, output: &output, threads: 4, tile: None };
        let done = encode(&request, &cancel_flag(), &mut |f, _| {
            assert!(f >= last - 1e-4 && f <= 1.0, "{name} 进度倒退 {last} → {f}");
            last = f;
        })
        .unwrap();
        assert_eq!(std::fs::metadata(&output).unwrap().len(), done.size);
        assert!(done.size <= limit && done.fps > 9.0, "{name} {done:?}");
        assert!(done.summary.contains(&format!("{}fps", csm_core::format::format_fps(done.fps))), "{done:?}");
        // 帧数与报告的帧率一致，画面从头到尾都在
        let mut reader = Reader::open(&output, Options::default(), &cancel_flag()).unwrap();
        let (mut frames, mut end) = (0, 0.0);
        while let Some(f) = reader.next_frame().unwrap() {
            (frames, end) = (frames + 1, f.end);
        }
        assert!((end - 5.0).abs() < 0.15, "{name} {end}");
        assert!((f64::from(frames) - done.fps * 5.0).abs() < 2.0, "{name} {frames} {}", done.fps);
        assert!(!output.with_extension("part").exists());
    }
}

#[test]
fn cancelled_trials_leave_nothing_behind() {
    let output = file("auto_cancelled.webm");
    let cancel = cancel_flag();
    let t = task("main.mp4");
    let request = Request { task: &t, mode: OutputMode::Sticker, preset: EncodePreset::Quality, output: &output, threads: 4, tile: None };
    let result = encode(&request, &cancel, &mut |f, _| {
        if f > 0.5 {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
    assert!(result.unwrap_err().is_cancelled() && !output.exists());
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
    for (name, (cols, rows), radius, solid) in
        [("still.png", (6, 4), 0.5, 20), ("anim.gif", (3, 2), 0.5, 2), ("anim.gif", (3, 2), 0.0, 6), ("still.png", (10, 10), 1.0, 60)]
    {
        let mut t = task(name);
        (t.mirror, t.crop_radius, t.mosaic) = (true, radius, Some((cols, rows)));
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
            let output = format!("tile-{name}-{radius}-{cols}-{i}.{}", t.output_extension(OutputMode::Emoji));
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
        println!("{name} {cols}x{rows} {radius}: {:.2} {:.2} {opaque}", alpha_error / pixels, color_error / pixels);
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

const PLATFORMS: [OutputMode; 6] =
    [OutputMode::Wechat, OutputMode::Qq, OutputMode::Whatsapp, OutputMode::Line, OutputMode::Discord, OutputMode::Gif];

/// 依次读出成品的每一帧：(画面, 开始, 结束)
fn frames_of(path: &Path) -> Vec<(stills::Picture, f64, f64)> {
    let mut reader = Reader::open(path, Options::default(), &cancel_flag()).unwrap();
    let mut all = Vec::new();
    while let Some(f) = reader.next_frame().unwrap() {
        let size = Size::new(f.frame.width(), f.frame.height());
        let image = csm_media::render::Renderer::preview(size, csm_media::av::Rotation::None, 1).once(&f.frame).unwrap();
        all.push((stills::Picture::from_frame(&image), f.at, f.end));
    }
    all
}

#[test]
fn platforms_get_their_own_format_and_size() {
    let mut t = task("main.mp4");
    (t.start_time, t.end_time) = (Some(1.0), Some(3.0));
    for mode in PLATFORMS {
        let target = mode.target().unwrap();
        let started = Instant::now();
        let (path, done) = convert(&t, mode, EncodePreset::Quality, &format!("{mode:?}.{}", mode.extension(true)));
        println!("{mode:?}: {} KB {} {:?}", done.size / 1024, done.summary, started.elapsed());
        let i = probe(&path).unwrap();
        let (_, canvas) = target.motion.sizes(t.info.size(), 1.0);
        assert_eq!((i.size(), i.is_animated_image, done.canvas), (canvas, true, canvas), "{mode:?}");
        assert!((i.duration - 2.0).abs() < 0.011, "{mode:?} {}", i.duration);
        assert!(done.size <= target.motion_limit);
        // 画面和时刻都要对得上：片段从第 30 帧开始，每秒 30 帧
        let frames = frames_of(&path);
        for (picture, from, to) in &frames {
            let got = luma_index(&picture.rgba, (canvas.h / 2 * canvas.w + canvas.w / 2) as usize);
            let expected = (30.0 + (from + to) / 2.0 * 30.0).round() as i32 % 25;
            let off = (got - expected).rem_euclid(25);
            assert!(off <= 2 || off >= 23, "{mode:?} {from:.2}：{got} {expected}");
        }
        if mode == OutputMode::Line {
            assert_eq!(frames.len(), 20);
        }
    }
}

/// 透明背景上移动的圆：不留残影，也不缺一块
#[test]
fn moving_shapes_leave_no_trail() {
    let t = task("ball.png");
    assert!(t.info.has_alpha && t.info.is_animated_image);
    for mode in PLATFORMS {
        let (path, _) = convert(&t, mode, EncodePreset::Fast, &format!("ball-{mode:?}.{}", mode.extension(true)));
        let info = probe(&path).unwrap();
        assert!(info.has_alpha, "{mode:?}");
        let (content, canvas) = mode.target().unwrap().motion.sizes(t.info.size(), 1.0);
        let k = f64::from(content.w) / 200.0;
        let top = f64::from(canvas.h - content.h) / 2.0;
        let frames = frames_of(&path);
        assert_eq!(frames.len(), 20, "{mode:?}");
        for (n, (p, ..)) in frames.iter().enumerate() {
            let (mut area, mut x, mut y) = (0.0, 0.0, 0.0);
            for (at, px) in p.rgba.as_chunks::<4>().0.iter().enumerate().filter(|(_, p)| p[3] >= 128) {
                area += 1.0;
                x += f64::from((at % canvas.w as usize) as u32) + 0.5;
                y += f64::from((at / canvas.w as usize) as u32) + 0.5;
                assert!(px[0] > 220 && px[2] < 80, "{mode:?} 第 {n} 帧颜色 {px:?}");
            }
            let expected = std::f64::consts::PI * 14.0 * 14.0 * k * k;
            assert!((area / expected - 1.0).abs() < 0.12, "{mode:?} 第 {n} 帧面积 {area} {expected}");
            let (cx, cy) = (x / area / k, (y / area - top) / k);
            assert!((cx - 20.5 - 8.0 * n as f64).abs() < 1.0 && (cy - 60.5).abs() < 1.0, "{mode:?} 第 {n} 帧 {cx} {cy}");
        }
    }
}

/// 满屏噪点的视频最难压，各平台仍要压到上限以内
#[test]
fn noisy_video_fits_every_limit() {
    let t = task("noisy.mp4");
    std::thread::scope(|s| {
        for mode in PLATFORMS {
            let t = &t;
            s.spawn(move || {
                let started = Instant::now();
                let (path, done) = convert(t, mode, EncodePreset::Quality, &format!("noisy-{mode:?}.{}", mode.extension(true)));
                println!("{mode:?}: {} KB {} {:?}", done.size / 1024, done.summary, started.elapsed());
                assert!(done.size <= mode.size_limit(true));
                assert!((probe(&path).unwrap().duration - 3.0).abs() < 0.05);
            });
        }
    });
}

#[test]
fn platform_stills_and_long_clips() {
    for mode in PLATFORMS {
        let (path, done) = convert(&task("still.png"), mode, EncodePreset::Quality, &format!("still-{mode:?}.{}", mode.extension(false)));
        println!("{mode:?}: {} KB {}", done.size / 1024, done.summary);
        let (_, canvas) = mode.target().unwrap().still.sizes(Size::new(1200, 800), 1.0);
        assert_eq!((probe(&path).unwrap().size(), done.canvas), (canvas, canvas), "{mode:?}");
        assert!(done.size <= mode.size_limit(false));
    }
    // 6 秒的视频放不进 LINE 和 Discord，要说明原因而不是悄悄截断
    let t = task("main.mp4");
    for mode in [OutputMode::Line, OutputMode::Discord] {
        let output = file("too-long.png");
        let request = Request { task: &t, mode, preset: EncodePreset::Fast, output: &output, threads: 4, tile: None };
        let error = encode(&request, &cancel_flag(), &mut |_, _| {}).unwrap_err().to_string();
        assert!(error.starts_with("动态贴纸最长"), "{error}");
        assert!(!output.exists());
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
    let mut p = task("still.jpg");
    p.crop = Some(Rect::new(0, 0, 300, 200));
    assert_eq!(probe(&run(&p, "pic").file).unwrap().size(), Size::new(300, 200));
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

#[test]
fn joined_frames_keep_their_own_durations() {
    let dir = tempfile::tempdir().unwrap();
    let frames: Vec<_> = [120, 120, 300, 700]
        .iter()
        .enumerate()
        .map(|(i, ms)| {
            let path = dir.path().join(format!("00000{i}.jpg"));
            let gray = [40 + 50 * i as u8; 64 * 48 * 3];
            image::save_buffer(&path, &gray, 64, 48, image::ExtendedColorType::Rgb8).unwrap();
            (path, *ms)
        })
        .collect();
    let output = dir.path().join("动图.mkv");
    export::join_frames(&frames, &output, &cancel_flag()).unwrap();
    let info = probe(&output).unwrap();
    assert_eq!((info.size(), info.is_video), (Size::new(64, 48), true));
    assert!((info.duration - 1.24).abs() < 0.01 && (info.fps - 4.0 / 1.24).abs() < 0.1, "{} {}", info.duration, info.fps);
    // 各帧中间的时刻看到的是哪一张
    let mut reader = Reader::open(&output, Options::default(), &cancel_flag()).unwrap();
    for (i, at) in [0.06, 0.18, 0.39, 0.89, 1.2].into_iter().enumerate() {
        let shot = reader.frame_at(at, None).unwrap().unwrap();
        let start = [0.0, 0.12, 0.24, 0.54, 0.54][i];
        assert!((shot.at - start).abs() < 0.002, "{at}: {}", shot.at);
    }
    assert!(export::join_frames(&[], &output, &cancel_flag()).is_err());
    let odd = [(dir.path().join("a'b.jpg"), 100)];
    assert!(export::join_frames(&odd, &output, &cancel_flag()).is_err());
}

/// 需要真正的超分组件：CSM_TEST_UPSCALER 指向 realcugan-ncnn-vulkan.exe，没有设置时跳过
#[test]
fn small_animation_is_enlarged_before_encoding() {
    let Some(program) = std::env::var_os("CSM_TEST_UPSCALER").map(std::path::PathBuf::from) else { return };
    let dir = tempfile::tempdir().unwrap();
    // 左半透明、右半不透明的小动图，每帧时长不同
    let frames: Vec<_> = [100u32, 200, 300, 400]
        .iter()
        .enumerate()
        .map(|(i, ms)| {
            let path = dir.path().join(format!("{i}.png"));
            let pixel = |x: u32| if x < 32 { [0; 4] } else { [60 * i as u8, 120, 200, 255] };
            image::RgbaImage::from_fn(64, 48, |x, _| image::Rgba(pixel(x))).save(&path).unwrap();
            (path, *ms)
        })
        .collect();
    let source = dir.path().join("小图.mkv");
    export::join_frames(&frames, &source, &cancel_flag()).unwrap();
    let mut task = StickerTask::from_media(source.to_string_lossy(), probe(&source).unwrap());
    assert!(task.info.has_alpha);
    (task.start_time, task.mirror, task.upscale) = (Some(0.1), true, true);

    let plan = upscale::plan(&task, OutputMode::Sticker, None);
    let cache = dir.path().join("缓存");
    let cancelled = cancel_flag();
    cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(upscale::apply(&task, plan, &program, &cache, "a", &cancelled, &mut |_| {}).unwrap_err().is_cancelled());
    let large = upscale::apply(&task, plan, &program, &cache, "a", &cancel_flag(), &mut |_| {}).unwrap();
    assert_eq!((large.info.size(), large.mirror, large.upscale), (Size::new(256, 192), false, false));
    let info = probe(Path::new(&large.input_path)).unwrap();
    assert_eq!((info.size(), info.has_alpha), (large.info.size(), true));
    assert!((info.duration - 0.9).abs() < 0.01, "{}", info.duration);
    // 镜像后透明的在右边；各帧起点从片段开头算起
    let mut reader = Reader::open(Path::new(&large.input_path), Options::default(), &cancel_flag()).unwrap();
    for (at, start) in [(0.1, 0.0), (0.3, 0.2), (0.7, 0.5)] {
        let shot = reader.frame_at(at, None).unwrap().unwrap();
        assert!((shot.at - start).abs() < 0.002, "{at}: {}", shot.at);
        let rgba = shot.frame.packed(4);
        let alpha = |x: usize| rgba[(96 * 256 + x) * 4 + 3];
        assert!(alpha(40) > 250 && alpha(215) < 5);
    }
    // 第二次直接用缓存，不启动组件
    let again = upscale::apply(&task, plan, Path::new("没有这个程序"), &cache, "a", &cancel_flag(), &mut |_| {}).unwrap();
    assert_eq!(again.input_path, large.input_path);
    assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 1, "中间文件要清掉");
    let (out, _) = convert(&large, OutputMode::Sticker, EncodePreset::Fast, "upscaled.webm");
    assert_eq!(probe(&out).unwrap().size(), Size::new(512, 384));

    // 拼图的各块共用一份放大后的整张画面
    let m = Mosaic::fit(Rect::new(0, 0, 64, 48), 4, Some(3)).unwrap();
    let whole = m.whole(&task);
    let plan = upscale::plan(&whole, OutputMode::Emoji, Some((m.cols, m.rows)));
    assert_eq!(plan.factor, 4);
    let large = upscale::apply(&whole, plan, &program, &cache, "b", &cancel_flag(), &mut |_| {}).unwrap();
    let shared = Shared::default();
    for index in [0, 11] {
        let output = dir.path().join(format!("tile{index}.webm"));
        let tile = Some(Tile { shared: &shared, cols: m.cols, rows: m.rows, index });
        let request = Request { task: &large, mode: OutputMode::Emoji, preset: EncodePreset::Fast, output: &output, threads: 2, tile };
        encode(&request, &cancel_flag(), &mut |_, _| {}).unwrap();
        assert_eq!(probe(&output).unwrap().size(), Size::new(100, 100));
    }
}

#[test]
fn compared_pictures_are_from_the_same_moment() {
    // 从片段中间开始，裁成竖的，自定义表情四周还有透明填充
    let mut t = task("main.mp4");
    (t.start_time, t.end_time, t.mirror) = (Some(1.0), Some(3.0), true);
    t.crop = Some(Rect::new(100, 0, 90, 180));
    for (mode, name) in [(OutputMode::Emoji, "compare.webm"), (OutputMode::Gif, "compare.gif"), (OutputMode::Line, "compare.png")] {
        let (result, done) = convert(&t, mode, EncodePreset::Fast, name);
        let (tx, rx) = std::sync::mpsc::channel();
        let request = compare::Request { task: t.clone(), mode, result, size: done.canvas };
        let comparer = Comparer::open(request, false, false, move |u| drop(tx.send(u)));
        let next = || match rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap() {
            compare::Update::Shown { pair, at } => (pair, at),
            compare::Update::Failed(e) => panic!("{e}"),
        };
        next().0.unwrap();
        let (w, h) = (done.canvas.w as usize, done.canvas.h as usize);
        for want in [0.3, 0.8, 0.1] {
            comparer.seek(want);
            let (pair, at) = next();
            let p = pair.unwrap();
            assert!((at - want).abs() < 0.01 && p.difference.is_none());
            assert_eq!((p.before.width, p.after.height), (w as u32, h as u32), "{name}");
            let middle = h / 2 * w + w / 2;
            let (a, b) = (luma_index(&p.before.rgba, middle), luma_index(&p.after.rgba, middle));
            // 成品帧数少一些，相差不超过几帧；亮度每 25 帧从头开始
            let apart = (a - b).rem_euclid(25);
            assert!(apart.min(25 - apart) <= if mode == OutputMode::Line { 6 } else { 2 }, "{name} {want}: {a} {b}");
            assert_eq!(p.before.rgba[h / 2 * w * 4 + 3], p.after.rgba[h / 2 * w * 4 + 3], "{name} 两边的留白一样宽");
        }
        comparer.set_difference(true);
        assert!(next().0.unwrap().difference.is_some());
        assert!(rx.recv_timeout(std::time::Duration::from_millis(150)).is_err(), "暂停时画面不动");
        // 机器忙时画面会跳着走，实际速度测不准，换算由单元测试核对；这里只看与快慢无关的
        comparer.set_playing(true);
        for speed in [1.0, 3.0] {
            comparer.set_speed(speed);
            let (mut last, begun) = (next().1, Instant::now());
            loop {
                let at = next().1;
                if at < last {
                    break;
                }
                last = at;
                assert!(begun.elapsed().as_secs() < 30, "{name} 播完要从头再来");
            }
        }
        comparer.set_speed(0.01);
        // 改速度之前算好的画面可能还在路上
        while rx.try_recv().is_ok() {}
        let (_, begun, first) = (next(), Instant::now(), next().1);
        (0..4).for_each(|_| drop(next()));
        let last = next().1;
        let (moved, most) = ((last - first).rem_euclid(1.0) * t.effective_duration() as f32, begun.elapsed().as_secs_f32() * 0.01);
        assert!(moved > 0.0 && moved <= most + 0.001, "{name} 要按设定的速度走: {moved} {most}");
        drop(comparer);
        while rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok() {}
        assert_eq!(rx.try_recv().err(), Some(std::sync::mpsc::TryRecvError::Disconnected), "线程要结束");
    }
}
