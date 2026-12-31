//! 对比原片和成品：两边取同一时刻的画面，处理成一样大小，成对给出。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use csm_core::encode_plan::{canvas_size, static_content_size, video_content_size};
use csm_core::model::{Size, StickerTask};
use csm_core::spec::{EncodePreset, OutputMode};
use csm_core::tr;
use parking_lot::{Condvar, Mutex};

use crate::av::{Cancel, Error, Result};
use crate::reader::{Options, Reader, Timed};
use crate::render::{Renderer, content_size, spec_for};
use crate::stills::Picture;

/// 再高也看不出区别
const MAX_FPS: f64 = 30.0;

pub struct Pair {
    pub before: Picture,
    pub after: Picture,
    /// 两边相差多少；没有要求时为 None
    pub difference: Option<Picture>,
}

pub enum Update {
    /// 播放到的位置（0~1）；画面没有变化时 `pair` 为 None
    Shown {
        pair: Option<Box<Pair>>,
        at: f32,
    },
    Failed(String),
}

pub struct Request {
    pub task: StickerTask,
    pub mode: OutputMode,
    pub result: PathBuf,
    /// 成品画面尺寸
    pub size: Size,
}

struct State {
    playing: bool,
    /// 播放速度的倍数
    speed: f64,
    difference: bool,
    seek: Option<f64>,
    /// 画面没变也要重新给一次
    again: bool,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    cancel: Cancel,
}

/// 丢弃时停止
pub struct Comparer(Arc<Shared>);

impl Drop for Comparer {
    fn drop(&mut self) {
        // 拿着锁再通知，免得对方正要睡下时错过
        let _state = self.0.state.lock();
        self.0.cancel.store(true, Ordering::Relaxed);
        self.0.wake.notify_all();
    }
}

impl Comparer {
    /// 在后台线程里取画面，循环播放；`each` 在那个线程里调用
    pub fn open(request: Request, playing: bool, difference: bool, mut each: impl FnMut(Update) + Send + 'static) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State { playing, speed: 1.0, difference, seek: None, again: true }),
            wake: Condvar::new(),
            cancel: Cancel::default(),
        });
        let own = shared.clone();
        let work = move || {
            if let Err(e) = run(&request, &own, &mut each)
                && !e.is_cancelled()
            {
                each(Update::Failed(e.to_string()));
            }
        };
        std::thread::Builder::new().name("对比".into()).spawn(work).expect("无法创建线程");
        Self(shared)
    }

    fn change(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.0.state.lock());
        self.0.wake.notify_all();
    }

    pub fn set_playing(&self, on: bool) {
        self.change(|s| s.playing = on);
    }

    pub fn set_speed(&self, speed: f32) {
        self.change(|s| s.speed = f64::from(speed.max(0.01)));
    }

    pub fn set_difference(&self, on: bool) {
        self.change(|s| (s.again, s.difference) = (s.again || on && !s.difference, on));
    }

    /// `at` 为 0~1
    pub fn seek(&self, at: f32) {
        self.change(|s| s.seek = Some(f64::from(at.clamp(0.0, 1.0))));
    }
}

fn run(request: &Request, shared: &Shared, each: &mut dyn FnMut(Update)) -> Result<()> {
    let task = &request.task;
    let video = task.info.is_video;
    let length = if video { task.effective_duration().max(0.05) } else { 0.0 };
    // 有的平台要求整数秒，成品的快慢和原片略有不同
    let seconds = request.mode.target().and_then(|t| t.timing(length, task.info.fps).ok()).map_or(length, |t| t.seconds);
    let pace = if video { seconds / length } else { 1.0 };
    let step = Duration::from_secs_f64(1.0 / if task.info.fps > 1.0 { task.info.fps.min(MAX_FPS) } else { MAX_FPS });

    let open = |path: &Path| Reader::open(path, Options { threads: 2, audio: false }, &shared.cancel);
    let (mut source, mut result) = (open(Path::new(&task.input_path))?, open(&request.result)?);
    let spec = spec_for(task, content_in(request), request.size, EncodePreset::Fast, true);
    let missing = || Error::new(tr!("无法读取画面"), 0);

    let mut last: Option<(Timed, Timed)> = None;
    let mut at = 0.0;
    loop {
        let (again, difference) = {
            let mut s = shared.state.lock();
            while !shared.cancel.load(Ordering::Relaxed) && !(s.playing && video) && s.seek.is_none() && !s.again {
                shared.wake.wait(&mut s);
            }
            if let Some(f) = s.seek.take() {
                at = f * length;
            }
            (std::mem::take(&mut s.again), s.difference)
        };
        crate::encoder::check(&shared.cancel)?;
        let started = Instant::now();
        let time = at.min(length - 1e-3).max(0.0);
        let (old_before, old_after) = last.as_ref().map(|(a, b)| (a, b)).unzip();
        let before = source.frame_at(if video { task.start() + time } else { 0.0 }, old_before)?.ok_or_else(missing)?;
        let after = result.frame_at(time * pace, old_after)?.ok_or_else(missing)?;
        let same = last.as_ref().is_some_and(|(a, b)| a.at == before.at && b.at == after.at);
        let pair = if same && !again {
            None
        } else {
            let left = Picture::from_frame(&Renderer::new(&spec, task, source.rotation, 1).once(&before.frame)?);
            let right = Picture::from_frame(&Renderer::preview(request.size, result.rotation, 1).once(&after.frame)?);
            let difference = difference.then(|| subtract(&left, &right));
            Some(Box::new(Pair { before: left, after: right, difference }))
        };
        last = Some((before, after));
        crate::encoder::check(&shared.cancel)?;
        each(Update::Shown { pair, at: if video { (time / length) as f32 } else { 0.0 } });

        let mut s = shared.state.lock();
        if s.playing && video && s.seek.is_none() && !shared.cancel.load(Ordering::Relaxed) {
            shared.wake.wait_for(&mut s, step.saturating_sub(started.elapsed()));
            at = advance(at, started.elapsed(), s.speed, length);
        }
    }
}

/// 过了 `elapsed` 之后播放到哪里；播完从头再来
fn advance(at: f64, elapsed: Duration, speed: f64, length: f64) -> f64 {
    (at + elapsed.as_secs_f64() * speed) % length
}

/// 原片在成品画面里占多大；四周有透明填充的平台才与整张不同
fn content_in(request: &Request) -> Size {
    let (task, mode) = (&request.task, request.mode);
    let source = content_size(task);
    let video = task.info.is_video;
    let (content, canvas) = match mode.target() {
        Some(t) => if video { t.motion } else { t.still }.sizes(source, 1.0),
        None => {
            let content = if video { video_content_size(source, mode) } else { static_content_size(source, mode) };
            (content, canvas_size(content, mode))
        }
    };
    // 为了压进体积而缩小过的，没有填充
    if canvas == request.size { content } else { request.size }
}

/// 相差越多越亮，差别放大了几倍才看得清
fn subtract(a: &Picture, b: &Picture) -> Picture {
    const GAIN: i32 = 4;
    let solid = |p: &[u8; 4], c: usize| i32::from(p[c]) * i32::from(p[3]) / 255;
    let pixels = a.rgba.as_chunks::<4>().0.iter().zip(b.rgba.as_chunks::<4>().0);
    let rgba = pixels.flat_map(|(p, q)| {
        let alpha = (i32::from(p[3]) - i32::from(q[3])).abs();
        let [r, g, b] = [0, 1, 2].map(|c| ((solid(p, c) - solid(q, c)).abs().max(alpha) * GAIN).min(255) as u8);
        [r, g, b, 255]
    });
    Picture { width: a.width, height: a.height, rgba: rgba.collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_follows_real_time_and_speed() {
        let after = |at, ms, speed| advance(at, Duration::from_millis(ms), speed, 2.0);
        for (got, want) in
            [(after(0.5, 100, 1.0), 0.6), (after(0.5, 100, 3.0), 0.8), (after(1.9, 200, 1.0), 0.1), (after(0.5, 5000, 1.0), 1.5)]
        {
            assert!((got - want).abs() < 1e-9, "{got} {want}");
        }
    }

    #[test]
    fn difference_shows_colour_and_transparency() {
        let of = |rgba: [u8; 4]| Picture { width: 1, height: 1, rgba: rgba.to_vec() };
        let diff = |a, b| subtract(&of(a), &of(b)).rgba;
        assert_eq!(diff([10, 20, 30, 255], [10, 25, 30, 255]), [0, 20, 0, 255]);
        assert_eq!(diff([0, 0, 0, 255], [0, 0, 0, 0]), [255; 4]);
        // 完全透明的地方，底下是什么颜色不要紧
        assert_eq!(diff([200, 0, 0, 0], [0, 90, 0, 0]), [0, 0, 0, 255]);
    }
}
