//! 预览播放器。
//!
//! 解码线程把画面缩到显示尺寸，提前备好若干帧；显示线程按时钟取帧。
//! 看过的帧也保留一小段，逐帧后退和小范围拖动不用重新解码。
//! 循环播放时，时钟一直向前走，每轮的画面依次排在后面，衔接处没有停顿。

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex, MutexGuard};
use tsm_core::model::{Size, StickerTask};
use tsm_core::spec::EncodePreset;

use crate::audio::{Clock, Speaker};
use crate::av::{Cancel, Frame, Graph, Pull, Result, Rotation, Source};
use crate::reader::{Event, Options, Reader};
use crate::render::{Renderer, preview_sizes, spec_for};
use crate::stills::fit_within;

pub enum Update {
    /// RGBA 画面、它在文件中的时刻、属于第几次打开（与 [`Player::open`] 的返回值对应）
    Frame(Frame, f64, u64),
    /// 播放到结尾自己停下
    Stopped,
    Failed(String),
}

type Sink = dyn Fn(Update) + Send + Sync;

/// 提前备好的帧数
const AHEAD: usize = 10;
/// 所有保留画面的内存上限
const KEEP_BYTES: usize = 96 << 20;
const KEEP_FRAMES: usize = 90;
const EPS: f64 = 1e-4;

struct Shown {
    frame: Frame,
    at: f64,
    end: f64,
    /// 循环偏移：时钟位置 = at + lap
    lap: f64,
}

impl Shown {
    fn due(&self) -> f64 {
        self.at + self.lap
    }
}

struct State {
    /// 每次重新定位加一，过期的解码结果据此丢弃
    generation: u64,
    /// 第几次打开素材
    opened: u64,
    audio: bool,
    path: Option<PathBuf>,
    source: Size,
    /// 照它成品的样子显示；None 时显示整幅原片
    look: Option<Arc<StickerTask>>,
    bounds: Size,
    target: f64,
    range: Option<(f64, f64)>,
    clock: Clock,
    volume: f32,
    frames: VecDeque<Shown>,
    /// 正在显示的帧；None 表示还没有显示
    current: Option<usize>,
    /// 需要立刻显示 `current`（定位之后）
    refresh: bool,
    /// 后面没有画面了
    ended: bool,
    cancel: Cancel,
    quit: bool,
}

struct Shared {
    state: Mutex<State>,
    decode: Condvar,
    present: Condvar,
    speaker: Mutex<Option<Speaker>>,
}

pub struct Player {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl Drop for Player {
    fn drop(&mut self) {
        {
            let mut s = self.shared.state.lock();
            s.quit = true;
            s.cancel.store(true, Ordering::Relaxed);
        }
        self.shared.decode.notify_all();
        self.shared.present.notify_all();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Player {
    /// `sink` 在播放器自己的线程上调用；`audio` 为 false 时完全不碰声音设备
    pub fn new(audio: bool, sink: impl Fn(Update) + Send + Sync + 'static) -> Self {
        let clock = Clock { base: 0.0, since: Instant::now(), speed: 1.0, running: false };
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                generation: 0,
                opened: 0,
                audio,
                path: None,
                source: Size::default(),
                look: None,
                bounds: Size::new(640, 640),
                target: 0.0,
                range: None,
                clock,
                volume: 1.0,
                frames: VecDeque::new(),
                current: None,
                refresh: false,
                ended: true,
                cancel: Cancel::default(),
                quit: false,
            }),
            decode: Condvar::new(),
            present: Condvar::new(),
            speaker: Mutex::new(None),
        });
        let sink: Arc<Sink> = Arc::new(sink);
        let spawn = |name: &str, f: fn(&Shared, &Sink)| {
            let (shared, sink) = (shared.clone(), sink.clone());
            std::thread::Builder::new().name(name.into()).spawn(move || f(&shared, &*sink)).expect("无法创建线程")
        };
        let threads = vec![spawn("预览解码", decode_loop), spawn("预览显示", present_loop)];
        Self { shared, threads }
    }

    /// 打开素材并显示 `at` 处的画面。`source` 为摆正后的画面尺寸
    pub fn open(&self, path: &Path, source: Size, at: f64, range: Option<(f64, f64)>) -> u64 {
        self.begin(path, source, at, range, None)
    }

    /// 打开素材，照这张贴纸成品的样子显示
    pub fn open_finished(&self, task: &Arc<StickerTask>, at: f64, range: Option<(f64, f64)>) -> u64 {
        let (_, canvas) = preview_sizes(task, Size::new(i32::MAX, i32::MAX));
        self.begin(Path::new(&task.input_path), canvas, at, range, Some(task.clone()))
    }

    fn begin(&self, path: &Path, source: Size, at: f64, range: Option<(f64, f64)>, look: Option<Arc<StickerTask>>) -> u64 {
        let mut s = self.shared.state.lock();
        s.opened += 1;
        let opened = s.opened;
        s.path = Some(path.to_path_buf());
        s.source = source;
        s.look = look;
        s.range = range;
        s.clock.running = false;
        self.jump(s, at);
        opened
    }

    pub fn close(&self) {
        let mut s = self.shared.state.lock();
        s.path = None;
        s.clock.running = false;
        self.jump(s, 0.0);
        *self.shared.speaker.lock() = None;
    }

    /// 显示区域的像素尺寸，画面缩到这个范围内
    pub fn set_bounds(&self, bounds: Size) {
        let s = &mut *self.shared.state.lock();
        if s.bounds != bounds && bounds.is_valid() {
            let changed = fit_within(s.source, bounds) != fit_within(s.source, s.bounds);
            s.bounds = bounds;
            if changed && s.path.is_some() {
                let at = position(s);
                self.restart(s, at);
            }
        }
    }

    pub fn seek(&self, t: f64) {
        let mut s = self.shared.state.lock();
        // 已经解码过的直接显示
        let lap = s.current.and_then(|i| s.frames.get(i)).map(|f| f.lap);
        if let Some(lap) = lap
            && let Some(i) = s.frames.iter().position(|f| f.lap == lap && f.at <= t + EPS && t < f.end - EPS)
        {
            s.current = Some(i);
            s.refresh = true;
            let at = t + lap;
            retime(&mut s, at);
            self.sync_audio(&s, true);
            drop(s);
            self.wake();
            return;
        }
        self.jump(s, t);
    }

    /// 前进或后退若干帧
    pub fn step(&self, frames: i32) {
        let s = self.shared.state.lock();
        let Some(f) = s.current.and_then(|i| s.frames.get(i)) else { return };
        let (at, length) = (f.at, (f.end - f.at).clamp(0.001, 1.0));
        drop(s);
        // 落在目标帧的中间，不受时间戳取整影响
        self.seek((at + length * (f64::from(frames) + 0.5)).max(0.0));
    }

    /// 循环播放的区间
    pub fn set_range(&self, range: Option<(f64, f64)>) {
        let mut s = self.shared.state.lock();
        if s.range == range {
            return;
        }
        s.range = range;
        let at = position(&s);
        let inside = range.is_none_or(|(a, b)| at >= a - EPS && at < b);
        if s.clock.running {
            let to = if inside { at } else { range.unwrap().0 };
            self.jump(s, to);
        } else {
            // 暂停时画面不动，丢掉按旧区间备好的帧
            self.jump(s, at);
        }
    }

    pub fn set_playing(&self, playing: bool) {
        let mut s = self.shared.state.lock();
        if s.path.is_none() || s.clock.running == playing {
            return;
        }
        let at = position(&s);
        if playing {
            // 停在结尾或区间外时从头开始
            let (from, to) = s.range.unwrap_or((0.0, f64::INFINITY));
            let finished = s.ended && s.current.is_some_and(|i| i + 1 >= s.frames.len());
            s.clock.since = Instant::now();
            s.clock.running = true;
            if at < from - EPS || at >= to - EPS || (finished && s.range.is_none()) {
                self.jump(s, from);
                return;
            }
        } else {
            let now = s.clock.now();
            s.clock.base = now;
            s.clock.running = false;
        }
        self.sync_audio(&s, false);
        drop(s);
        self.wake();
    }

    pub fn is_playing(&self) -> bool {
        self.shared.state.lock().clock.running
    }

    pub fn set_speed(&self, speed: f64) {
        let mut s = self.shared.state.lock();
        if (s.clock.speed - speed).abs() > EPS && speed > 0.0 {
            let at = position(&s);
            s.clock.speed = speed;
            self.jump(s, at);
        }
    }

    pub fn set_volume(&self, volume: f32) {
        self.shared.state.lock().volume = volume;
        if let Some(sp) = &*self.shared.speaker.lock() {
            sp.queue.lock().volume = volume;
        }
    }

    /// 当前位置（秒），播放时连续变化
    pub fn position(&self) -> f64 {
        position(&self.shared.state.lock())
    }

    fn wake(&self) {
        self.shared.decode.notify_all();
        self.shared.present.notify_all();
    }

    fn jump(&self, mut s: MutexGuard<'_, State>, to: f64) {
        self.restart(&mut s, to);
    }

    /// 从 `to` 重新解码
    fn restart(&self, s: &mut State, to: f64) {
        s.generation += 1;
        s.target = to.max(0.0);
        s.frames.clear();
        s.current = None;
        s.ended = s.path.is_none();
        s.clock.base = s.target;
        s.clock.since = Instant::now();
        // 正在进行的解码已经没用了
        s.cancel.store(true, Ordering::Relaxed);
        self.sync_audio(s, true);
        self.wake();
    }

    fn sync_audio(&self, s: &State, clear: bool) {
        sync_audio(&self.shared, s, clear);
    }
}

fn sync_audio(shared: &Shared, s: &State, clear: bool) {
    if let Some(sp) = &*shared.speaker.lock() {
        let mut q = sp.queue.lock();
        q.clock = s.clock;
        // 第一帧出来之前时钟不算数
        q.clock.running &= s.current.is_some();
        if clear && s.current.is_none() {
            q.clear();
        }
    }
}

fn retime(s: &mut State, base: f64) {
    s.clock.base = base;
    s.clock.since = Instant::now();
}

fn position(s: &State) -> f64 {
    let Some(f) = s.current.and_then(|i| s.frames.get(i)) else { return s.target };
    let t = s.clock.now() - f.lap;
    match s.range {
        // 新一轮的第一帧还没换上时，时钟已经越过区间终点
        Some((a, b)) if t >= b && s.clock.running => (a + (t - b)).min(b),
        _ => t.clamp(0.0, f.end.max(f.at)),
    }
}

// ------------------------------------------------------------------ 显示

fn present_loop(shared: &Shared, sink: &Sink) {
    let mut s = shared.state.lock();
    let mut generation = u64::MAX;
    while !s.quit {
        if generation != s.generation {
            generation = s.generation;
            s.refresh = false;
        }
        // 定位后的第一帧立刻显示，时钟从这时开始走
        if s.current.is_none() && !s.frames.is_empty() {
            s.current = Some(0);
            s.refresh = true;
            let base = s.target.max(s.frames[0].due());
            retime(&mut s, base);
            sync_audio(shared, &s, false);
        }
        let Some(mut i) = s.current else {
            shared.present.wait(&mut s);
            continue;
        };
        let mut wait = None;
        let mut stopped = false;
        if s.clock.running {
            let now = s.clock.now();
            while i + 1 < s.frames.len() && s.frames[i + 1].due() <= now + 0.001 {
                i += 1;
            }
            if i + 1 < s.frames.len() {
                wait = Some((s.frames[i + 1].due() - now) / s.clock.speed);
            } else if s.ended {
                let end = s.frames[i].end + s.frames[i].lap;
                if now >= end {
                    s.clock.running = false;
                    s.clock.base = end;
                    stopped = true;
                } else {
                    wait = Some((end - now) / s.clock.speed);
                }
            } else {
                // 解码跟不上：时钟停在这一帧末尾等，恢复后不会快进
                let end = s.frames[i].end + s.frames[i].lap;
                if now > end + 0.02 {
                    retime(&mut s, end);
                    sync_audio(shared, &s, false);
                }
            }
        }
        if s.current != Some(i) || s.refresh {
            s.current = Some(i);
            s.refresh = false;
            trim(&mut s);
            let shown = &s.frames[s.current.unwrap()];
            let (frame, at, opened) = (shown.frame.clone(), shown.at, s.opened);
            shared.decode.notify_all();
            MutexGuard::unlocked(&mut s, || sink(Update::Frame(frame, at, opened)));
            continue;
        }
        if stopped {
            sync_audio(shared, &s, false);
            MutexGuard::unlocked(&mut s, || sink(Update::Stopped));
            continue;
        }
        match wait {
            Some(t) if t.is_finite() => {
                shared.present.wait_for(&mut s, Duration::from_secs_f64(t.clamp(0.0005, 0.25)));
            }
            _ => shared.present.wait(&mut s),
        }
    }
}

/// 丢掉太旧的画面
fn trim(s: &mut State) {
    let size = s.frames.front().map_or(0, |f| f.frame.bytes()).max(1);
    let keep = (KEEP_BYTES / size).clamp(2, KEEP_FRAMES);
    while s.frames.len() > keep && s.current.is_some_and(|c| c > 1) {
        s.frames.pop_front();
        s.current = s.current.map(|c| c - 1);
    }
}

// ------------------------------------------------------------------ 解码

struct Session {
    path: PathBuf,
    reader: Reader,
    renderer: Renderer,
    scale: Size,
    look: Option<Arc<StickerTask>>,
    tone: Option<Tone>,
    lap: f64,
    lap_frames: usize,
    video_past: bool,
    audio_past: bool,
}

fn decode_loop(shared: &Shared, sink: &Sink) {
    let mut generation = 0;
    let mut session: Option<Session> = None;
    loop {
        let mut s = shared.state.lock();
        while !s.quit && generation == s.generation && (s.ended || s.path.is_none() || enough(shared, &s)) {
            // 声音消耗不会发通知，隔一会儿看一次
            if s.ended || s.path.is_none() || !s.clock.running {
                shared.decode.wait(&mut s);
            } else {
                shared.decode.wait_for(&mut s, Duration::from_millis(40));
            }
        }
        if s.quit {
            return;
        }
        let restart = generation != s.generation;
        generation = s.generation;
        let Some(path) = s.path.clone() else {
            session = None;
            continue;
        };
        let (range, target, speed) = (s.range, s.target, s.clock.speed);
        let (scale, look) = (fit_within(s.source, s.bounds), s.look.clone());
        if restart {
            s.cancel.store(false, Ordering::Relaxed);
        }
        let (cancel, clock, volume, audio) = (s.cancel.clone(), s.clock, s.volume, s.audio);
        drop(s);

        let result = (|| -> Result<Option<Step>> {
            if restart {
                if session.as_ref().is_none_or(|x| x.path != path) {
                    session = None;
                    let reader = Reader::open(&path, Options { threads: 0, audio }, &cancel)?;
                    let tone =
                        if reader.has_audio() { open_speaker(shared, clock, volume).map(|rate| Tone::new(rate, speed)) } else { None };
                    if tone.is_none() {
                        *shared.speaker.lock() = None;
                    }
                    let renderer = renderer_for(look.as_deref(), scale, reader.rotation);
                    session = Some(Session {
                        path,
                        reader,
                        renderer,
                        scale,
                        look: look.clone(),
                        tone,
                        lap: 0.0,
                        lap_frames: 0,
                        video_past: false,
                        audio_past: false,
                    });
                }
                let x = session.as_mut().unwrap();
                if x.scale != scale || x.look != look {
                    x.renderer = renderer_for(look.as_deref(), scale, x.reader.rotation);
                    (x.scale, x.look) = (scale, look);
                }
                x.begin_lap(target, speed)?;
                x.lap = 0.0;
            }
            session.as_mut().map(|x| x.step(range, speed)).transpose()
        })();

        let mut s = shared.state.lock();
        if s.generation != generation {
            continue;
        }
        match result {
            Ok(Some(Step::Frame(f))) => {
                s.frames.push_back(f);
                shared.present.notify_all();
            }
            Ok(Some(Step::Sound(chunks))) => {
                drop(s);
                if let Some(sp) = &*shared.speaker.lock() {
                    let mut q = sp.queue.lock();
                    chunks.iter().for_each(|(at, samples)| q.append(*at, samples));
                }
            }
            Ok(Some(Step::Nothing)) => {}
            Ok(Some(Step::End)) | Ok(None) => {
                s.ended = true;
                shared.present.notify_all();
            }
            Err(e) if e.is_cancelled() => {}
            Err(e) => {
                s.ended = true;
                session = None;
                drop(s);
                log::warn!("预览失败: {e}");
                sink(Update::Failed(e.to_string()));
            }
        }
    }
}

fn renderer_for(look: Option<&StickerTask>, scale: Size, rotation: Rotation) -> Renderer {
    let Some(task) = look else { return Renderer::preview(scale, rotation, 4) };
    let (content, canvas) = preview_sizes(task, scale);
    Renderer::new(&spec_for(task, content, canvas, EncodePreset::Fast, true), task, rotation, 4)
}

fn enough(shared: &Shared, s: &State) -> bool {
    let ahead = s.frames.len() - s.current.map_or(0, |c| c + 1).min(s.frames.len());
    if ahead < AHEAD {
        return false;
    }
    // 画面够了但声音还不够时继续读，最多再多备两倍
    let sound = shared.speaker.lock().as_ref().is_none_or(|sp| {
        let q = sp.queue.lock();
        q.tail() - s.clock.now() > 0.3 * s.clock.speed
    });
    sound || ahead >= AHEAD * 3
}

fn open_speaker(shared: &Shared, clock: Clock, volume: f32) -> Option<i32> {
    let mut slot = shared.speaker.lock();
    if slot.is_none() {
        *slot = Speaker::open(Clock { running: false, ..clock }, volume);
    }
    slot.as_ref().map(|sp| sp.queue.lock().rate)
}

enum Step {
    Frame(Shown),
    Sound(Vec<(f64, Vec<f32>)>),
    Nothing,
    End,
}

impl Session {
    fn begin_lap(&mut self, from: f64, speed: f64) -> Result<()> {
        self.reader.seek(from)?;
        if let Some(t) = &mut self.tone {
            t.restart(from, speed);
        }
        (self.video_past, self.audio_past, self.lap_frames) = (false, self.tone.is_none(), 0);
        Ok(())
    }

    fn step(&mut self, range: Option<(f64, f64)>, speed: f64) -> Result<Step> {
        let (from, to) = range.unwrap_or((0.0, f64::INFINITY));
        match self.reader.next_event()? {
            Event::Video(v) => {
                if v.at >= to - EPS {
                    self.video_past = true;
                    // 声音交错得太远就不等了
                    self.audio_past |= v.at > to + 1.0;
                    return self.finish_lap(from, to, speed);
                }
                self.renderer.push(&v.frame, v.at)?;
                let Some((frame, _)) = self.renderer.pull()? else { return Ok(Step::Nothing) };
                self.lap_frames += 1;
                Ok(Step::Frame(Shown { frame, at: v.at, end: v.end.min(to), lap: self.lap }))
            }
            Event::Audio { frame, at } => {
                let Some(tone) = &mut self.tone else { return Ok(Step::Nothing) };
                if at >= to {
                    self.audio_past = true;
                    return self.finish_lap(from, to, speed);
                }
                Ok(Step::Sound(tone.feed(&frame, at, to, self.lap)?))
            }
            Event::End => {
                (self.video_past, self.audio_past) = (true, true);
                self.finish_lap(from, to, speed)
            }
        }
    }

    fn finish_lap(&mut self, from: f64, to: f64, speed: f64) -> Result<Step> {
        if !self.video_past || !self.audio_past {
            return Ok(Step::Nothing);
        }
        if !to.is_finite() || self.lap_frames == 0 {
            return Ok(Step::End);
        }
        let rest = match &mut self.tone {
            Some(t) => t.finish(self.lap)?,
            None => Vec::new(),
        };
        self.lap += to - from;
        self.begin_lap(from, speed)?;
        Ok(if rest.is_empty() { Step::Nothing } else { Step::Sound(rest) })
    }
}

/// 声音处理：统一采样率 → 按区间裁剪 → 变速不变调
struct Tone {
    rate: i32,
    speed: f64,
    from: f64,
    convert: Option<Graph>,
    tempo: Option<Graph>,
    /// 下一个输出样本的媒体时刻
    cursor: Option<f64>,
}

impl Tone {
    fn new(rate: i32, speed: f64) -> Self {
        Self { rate, speed, from: 0.0, convert: None, tempo: None, cursor: None }
    }

    fn restart(&mut self, from: f64, speed: f64) {
        (self.from, self.speed, self.tempo, self.cursor, self.convert) = (from, speed, None, None, None);
    }

    fn feed(&mut self, frame: &Frame, at: f64, to: f64, lap: f64) -> Result<Vec<(f64, Vec<f32>)>> {
        if self.convert.is_none() {
            let chain = format!("[in0]aresample={},aformat=sample_fmts=flt:channel_layouts=stereo[out]", self.rate);
            self.convert = Some(Graph::new(&chain, &[Source::Audio { like: frame }], 1)?);
        }
        let g = self.convert.as_mut().unwrap();
        g.push(0, Some(frame))?;
        let mut samples = Vec::new();
        let mut out = Frame::new();
        while g.pull(&mut out)? == Pull::Got {
            samples.extend_from_slice(out.audio_f32(2));
        }
        let rate = f64::from(self.rate);
        let index = |t: f64| ((t.max(0.0) * rate).round() as usize).min(samples.len() / 2) * 2;
        let (a, b) = (index(self.from - at), index(to - at));
        if a >= b {
            return Ok(Vec::new());
        }
        let start = at + (a / 2) as f64 / rate;
        self.stretch(&samples[a..b], start, lap)
    }

    fn stretch(&mut self, samples: &[f32], start: f64, lap: f64) -> Result<Vec<(f64, Vec<f32>)>> {
        if (self.speed - 1.0).abs() < EPS {
            return Ok(vec![(start + lap, samples.to_vec())]);
        }
        let mut frame = Frame::stereo_f32(self.rate, samples);
        if self.tempo.is_none() {
            // atempo 每级限 0.5~2 时音质最好
            let mut chain = Vec::new();
            let mut left = self.speed;
            while left < 0.5 {
                chain.push("atempo=0.5".to_owned());
                left /= 0.5;
            }
            while left > 2.0 {
                chain.push("atempo=2".to_owned());
                left /= 2.0;
            }
            chain.push(format!("atempo={left:.4}"));
            let text = format!("[in0]{},aformat=sample_fmts=flt:channel_layouts=stereo[out]", chain.join(","));
            self.tempo = Some(Graph::new(&text, &[Source::Audio { like: &frame }], 1)?);
            self.cursor = Some(start);
        }
        frame.set_pts(((start - self.from) * f64::from(self.rate)).round() as i64);
        self.tempo.as_mut().unwrap().push(0, Some(&frame))?;
        self.drain(lap)
    }

    fn drain(&mut self, lap: f64) -> Result<Vec<(f64, Vec<f32>)>> {
        let mut chunks = Vec::new();
        let (Some(g), Some(cursor)) = (&mut self.tempo, &mut self.cursor) else { return Ok(chunks) };
        let mut out = Frame::new();
        while g.pull(&mut out)? == Pull::Got {
            let samples = out.audio_f32(2).to_vec();
            let at = *cursor;
            *cursor += (samples.len() / 2) as f64 / f64::from(self.rate) * self.speed;
            chunks.push((at + lap, samples));
        }
        Ok(chunks)
    }

    fn finish(&mut self, lap: f64) -> Result<Vec<(f64, Vec<f32>)>> {
        if let Some(g) = &mut self.tempo {
            g.push(0, None)?;
        }
        self.drain(lap)
    }
}
