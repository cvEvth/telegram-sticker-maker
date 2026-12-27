//! 检查预览播放器的定位、节奏和循环。单独一个测试程序，避免和编码测试抢 CPU。

mod common;

use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use common::{file, luma_index};
use tsm_core::model::Size;
use tsm_media::player::{Player, Update};
use tsm_media::probe::probe;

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

    /// 等播放器自己停下，并确认只通知了一次
    fn wait_stopped(&self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while *self.stopped.lock().unwrap() == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(*self.stopped.lock().unwrap(), 1, "播到结尾通知一次");
        assert!(!self.player.is_playing());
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

/// 参照：不解码也不画图，只按 30 帧的节奏醒来，醒晚了就跳过错过的画面。测的是这台机器此刻能有多准时
fn metronome(run: Duration) -> JoinHandle<Vec<Instant>> {
    std::thread::spawn(move || {
        let start = Instant::now();
        let mut woke = Vec::new();
        while start.elapsed() < run {
            let next = (start.elapsed().as_secs_f64() * 30.0) as u32 + 1;
            std::thread::sleep((start + Duration::from_secs(next.into()) / 30).saturating_duration_since(Instant::now()));
            woke.push(Instant::now());
        }
        woke
    })
}

/// 相邻两张间隔超过 75 毫秒的次数，以及最长间隔
fn pauses(times: &[Instant]) -> (usize, u128) {
    let gaps = times.windows(2).map(|p| (p[1] - p[0]).as_millis());
    (gaps.clone().filter(|g| *g > 75).count(), gaps.max().unwrap_or(0))
}

#[test]
fn player_keeps_time_and_loops_without_a_gap() {
    const RUN: Duration = Duration::from_millis(2300);
    let w = watch("main.mp4", 1.0, Some((1.0, 1.5)));
    w.next();
    w.player.set_playing(true);
    let started = Instant::now();
    let reference = metronome(RUN);
    let mut shown = Vec::new();
    while started.elapsed() < RUN {
        if let Ok(f) = w.frames.recv_timeout(Duration::from_millis(300)) {
            shown.push(f);
        }
    }
    w.player.set_playing(false);
    assert!(shown.iter().all(|f| (0.999..1.5).contains(&f.0)), "只播区间内的画面");
    let laps = shown.windows(2).filter(|p| p[1].0 < p[0].0).count();
    assert_eq!(laps, 4, "2.3 秒里 0.5 秒的片段应循环 4 次");
    // 虚拟机可能让线程晚醒几十毫秒，这时按参照线程的表现放宽；参照准时而播放器掉帧仍算失败
    let reference = reference.join().unwrap();
    let ((slow, longest), (late, latest)) = (pauses(&shown[3..].iter().map(|f| f.2).collect::<Vec<_>>()), pauses(&reference));
    let report = format!("画面 {} 张，最长间隔 {longest} 毫秒；参照 {} 次，最长间隔 {latest} 毫秒", shown.len(), reference.len());
    println!("{report}");
    assert!(shown.len() + 9 >= reference.len(), "掉帧：{report}");
    assert!(slow <= 2 + late, "衔接处有停顿：{report}");
}

#[test]
fn player_stops_at_the_end_and_restarts() {
    let w = watch("anim.gif", 1.6, None);
    w.next();
    w.player.set_speed(2.0);
    w.next();
    w.player.set_playing(true);
    w.wait_stopped();
    while w.frames.try_recv().is_ok() {}
    w.player.set_playing(true);
    assert!(w.next().0 < 0.1, "再按播放从头开始");
}

#[test]
fn player_reports_the_end_even_when_frames_are_skipped() {
    // 每帧不到 1 毫秒，显示线程一次会跨过好几帧，直接落到结尾
    for _ in 0..5 {
        let w = watch("anim.gif", 1.6, None);
        w.next();
        w.player.set_speed(100.0);
        w.next();
        w.player.set_playing(true);
        w.wait_stopped();
        let last = w.frames.try_iter().last().expect("最后一帧要显示出来");
        assert!((last.0 - 1.96).abs() < 0.01, "停在 {}", last.0);
    }
}
