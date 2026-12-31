//! 顺序读取与精确定位。时间一律用秒，以文件开头为 0。

use std::path::{Path, PathBuf};

use csm_core::media_kinds::{MediaKind, classify, is_webp_animation_format};
use csm_core::tr;

use crate::av::{self, Cancel, Decoder, Error, Frame, Graph, Input, Packet, Pull, Result, Rotation, Source, TileGrid};
use crate::ffi::*;
use crate::webp;

/// 一帧画面及其显示区间
#[derive(Clone)]
pub struct Timed {
    pub frame: Frame,
    pub at: f64,
    pub end: f64,
}

pub enum Event {
    Video(Timed),
    Audio { frame: Frame, at: f64 },
    End,
}

#[derive(Clone, Copy, Default)]
pub struct Options {
    /// 解码线程数，0 为自动
    pub threads: i32,
    pub audio: bool,
}

const EPS: f64 = 1e-4;

pub struct Reader {
    path: PathBuf,
    options: Options,
    cancel: Cancel,
    source: Kind,
    /// 解码出的画面还要这样转才是正的
    pub rotation: Rotation,
    pending: Option<Timed>,
}

enum Kind {
    Av(Box<AvSource>),
    Webp(webp::Animation),
    Still(Option<Frame>),
}

fn is_webp(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("webp"))
}

impl Reader {
    pub fn open(path: &Path, options: Options, cancel: &Cancel) -> Result<Self> {
        let (source, rotation) = Self::open_source(path, options, cancel)?;
        Ok(Self { path: path.to_path_buf(), options, cancel: cancel.clone(), source, rotation, pending: None })
    }

    fn open_source(path: &Path, options: Options, cancel: &Cancel) -> Result<(Kind, Rotation)> {
        match classify(path) {
            MediaKind::AnimatedImage if is_webp(path) => Ok((Kind::Webp(webp::Animation::open(path)?), Rotation::None)),
            MediaKind::StaticImage => {
                let (frame, rotation) = load_still(path, cancel)?;
                Ok((Kind::Still(Some(frame)), rotation))
            }
            kind => {
                let av = AvSource::open(path, options, kind == MediaKind::Video, cancel)?;
                let rotation = av.rotation;
                Ok((Kind::Av(Box::new(av)), rotation))
            }
        }
    }

    /// 有声音且要求读取
    pub fn has_audio(&self) -> bool {
        matches!(&self.source, Kind::Av(s) if s.audio.is_some())
    }

    fn check_cancel(&self) -> Result<()> {
        if self.cancel.load(std::sync::atomic::Ordering::Relaxed) { Err(Error::cancelled()) } else { Ok(()) }
    }

    pub fn next_event(&mut self) -> Result<Event> {
        self.check_cancel()?;
        if let Some(t) = self.pending.take() {
            return Ok(Event::Video(t));
        }
        match &mut self.source {
            Kind::Av(s) => s.next_event(),
            Kind::Webp(a) => Ok(match a.next_frame()? {
                Some((frame, from, to)) => Event::Video(Timed { frame, at: from as f64 / 1e3, end: to as f64 / 1e3 }),
                None => Event::End,
            }),
            Kind::Still(f) => Ok(match f.take() {
                Some(frame) => Event::Video(Timed { frame, at: 0.0, end: f64::INFINITY }),
                None => Event::End,
            }),
        }
    }

    /// 下一帧画面
    pub fn next_frame(&mut self) -> Result<Option<Timed>> {
        loop {
            match self.next_event()? {
                Event::Video(t) => return Ok(Some(t)),
                Event::Audio { .. } => {}
                Event::End => return Ok(None),
            }
        }
    }

    /// 回到开头
    fn rewind(&mut self) -> Result<()> {
        self.pending = None;
        if let Kind::Webp(a) = &mut self.source {
            a.rewind();
            return Ok(());
        }
        let (source, _) = Self::open_source(&self.path, self.options, &self.cancel)?;
        self.source = source;
        Ok(())
    }

    /// 定位到 `t` 时正在显示的那一帧；接下来的 `next_frame` 从它开始。
    /// 超过末尾时停在最后一帧，文件里没有画面时返回 false。
    pub fn seek(&mut self, t: f64) -> Result<bool> {
        let t = t.max(0.0);
        if let Kind::Av(s) = &mut self.source
            && s.seekable
        {
            // 索引按解码顺序排列，带 B 帧时可能落在目标之后；依次往前多退一些
            self.pending = None;
            for back in [0.0, 0.5, 3.0, 15.0] {
                let from = (t - back).max(0.0);
                if s.seek(from, t).is_err() {
                    break;
                }
                if let Some(found) = forward_to(s, t)?
                    && found.at <= t + 0.001
                {
                    self.pending = Some(found);
                    return Ok(true);
                }
                if from == 0.0 {
                    break;
                }
            }
        }
        self.rewind()?;
        if let Kind::Av(s) = &mut self.source {
            s.skip_until = t;
        }
        let mut last: Option<Timed> = None;
        while let Some(f) = self.next_frame()? {
            let covers = f.end > t + EPS || f.at > t;
            last = Some(f);
            if covers {
                break;
            }
        }
        self.pending = last;
        Ok(self.pending.is_some())
    }

    /// `t` 时显示的画面。向前不远时接着解码，不重新定位。
    pub fn frame_at(&mut self, t: f64, previous: Option<&Timed>) -> Result<Option<Timed>> {
        if let Some(p) = previous {
            if p.at <= t + EPS && t < p.end - EPS {
                return Ok(Some(p.clone()));
            }
            if t > p.at && t - p.at < 1.0 {
                while let Some(f) = self.next_frame()? {
                    if f.end > t + EPS {
                        return Ok(Some(f));
                    }
                }
            }
        }
        self.seek(t)?;
        self.next_frame()
    }
}

fn forward_to(s: &mut AvSource, t: f64) -> Result<Option<Timed>> {
    let mut last = None;
    loop {
        match s.next_event()? {
            Event::Video(f) => {
                let covers = f.end > t + EPS;
                last = Some(f);
                if covers {
                    return Ok(last);
                }
            }
            Event::Audio { .. } => {}
            Event::End => return Ok(last),
        }
    }
}

struct AvSource {
    input: Input,
    video: Decoder,
    video_index: usize,
    video_base: f64,
    audio: Option<(Decoder, usize, f64)>,
    start: f64,
    rotation: Rotation,
    /// 动图每帧只存变化部分，跳着读会花屏，只能从头解码
    seekable: bool,
    frame_time: f64,
    clock: f64,
    skip_until: f64,
    skipping: bool,
    packet: Packet,
    flushed: bool,
    video_done: bool,
    audio_done: bool,
}

impl AvSource {
    fn open(path: &Path, options: Options, is_video: bool, cancel: &Cancel) -> Result<Self> {
        let mut input = Input::open(path, cancel)?;
        let video_index = input.video_stream(is_video).ok_or_else(|| Error::new(tr!("未找到视频或图像流"), 0))?;
        let audio_index = if options.audio { input.audio_stream() } else { None };
        input.keep_only(&[Some(video_index), audio_index].into_iter().flatten().collect::<Vec<_>>());
        let stream = input.stream(video_index);
        let fps = [stream.avg_fps(), stream.real_fps()].into_iter().find(|f| (1.0..=240.0).contains(f)).unwrap_or(30.0);
        let (video_base, rotation) = (av::q2d(stream.time_base()), stream.rotation());
        let video = Decoder::new(&input, video_index, options.threads)?;
        // 声音解不了就当没有，不影响画面
        let audio = audio_index.and_then(|i| Some((Decoder::new(&input, i, 1).ok()?, i, av::q2d(input.stream(i).time_base()))));
        Ok(Self {
            video,
            video_index,
            video_base,
            start: input.start_us() as f64 / 1e6,
            rotation,
            seekable: is_video,
            frame_time: 1.0 / fps,
            clock: 0.0,
            skip_until: 0.0,
            skipping: false,
            packet: Packet::default(),
            flushed: false,
            video_done: false,
            audio_done: audio.is_none(),
            audio,
            input,
        })
    }

    fn seek(&mut self, from: f64, target: f64) -> Result<()> {
        self.input.seek_us((from * 1e6) as i64)?;
        self.video.flush();
        if let Some((a, ..)) = &mut self.audio {
            a.flush();
        }
        self.clock = from;
        self.skip_until = target;
        self.flushed = false;
        self.video_done = false;
        self.audio_done = self.audio.is_none();
        Ok(())
    }

    fn next_event(&mut self) -> Result<Event> {
        let mut frame = Frame::new();
        loop {
            if !self.video_done {
                match self.video.receive(&mut frame)? {
                    Pull::Got => {
                        let pts = frame.best_pts();
                        let at = if pts == NOPTS { self.clock } else { pts as f64 * self.video_base - self.start };
                        let shown = if frame.duration() > 0 { frame.duration() as f64 * self.video_base } else { self.frame_time };
                        self.clock = at + shown;
                        return Ok(Event::Video(Timed { frame, at, end: at + shown }));
                    }
                    Pull::Eof => self.video_done = true,
                    Pull::Again => {}
                }
            }
            if let Some((decoder, _, base)) = &mut self.audio
                && !self.audio_done
            {
                match decoder.receive(&mut frame)? {
                    Pull::Got => {
                        let pts = frame.best_pts();
                        let at = if pts == NOPTS { self.clock } else { pts as f64 * *base - self.start };
                        return Ok(Event::Audio { frame, at });
                    }
                    Pull::Eof => self.audio_done = true,
                    Pull::Again => {}
                }
            }
            if self.video_done && self.audio_done {
                return Ok(Event::End);
            }
            if self.flushed {
                // 冲刷之后解码器只会给出剩余画面或结束
                continue;
            }
            if !self.input.read(&mut self.packet)? {
                self.flushed = true;
                self.video.send(None)?;
                if let Some((a, ..)) = &mut self.audio {
                    a.send(None)?;
                }
                continue;
            }
            let index = self.packet.stream();
            if index == self.video_index {
                // 离目标还远时丢掉不被参考的帧，定位更快
                let time = self.packet.pts_us(self.input.stream(index).time_base()).map(|us| us as f64 / 1e6 - self.start);
                let skip = time.is_some_and(|t| t < self.skip_until - 0.4);
                if skip != self.skipping {
                    self.video.skip_non_ref(skip);
                    self.skipping = skip;
                }
                self.video.send(Some(&self.packet))?;
            } else if let Some((a, i, _)) = &mut self.audio
                && index == *i
            {
                a.send(Some(&self.packet))?;
            }
        }
    }
}

/// 解码静态图片；HEIC 的小块会拼成整图
pub fn load_still(path: &Path, cancel: &Cancel) -> Result<(Frame, Rotation)> {
    if is_webp(path) && is_webp_animation_format(path) {
        let first = webp::Animation::open(path)?.next_frame()?;
        let (frame, ..) = first.ok_or_else(|| Error::new(tr!("无法读取画面"), 0))?;
        return Ok((frame, Rotation::None));
    }
    let mut input = Input::open(path, cancel)?;
    if let Some(grid) = input.tile_grid()
        && !grid.tiles.is_empty()
    {
        return Ok((assemble(&mut input, &grid)?, grid.rotation));
    }
    let index = input.video_stream(false).ok_or_else(|| Error::new(tr!("未找到视频或图像流"), 0))?;
    let frame = first_frames(&mut input, &[index])?.remove(0);
    let rotation = frame.rotation().unwrap_or_else(|| input.stream(index).rotation());
    Ok((frame, rotation))
}

/// 每条流各取第一帧
fn first_frames(input: &mut Input, streams: &[usize]) -> Result<Vec<Frame>> {
    let missing = || Error::new(tr!("无法读取画面"), 0);
    input.keep_only(streams);
    let mut decoders = streams.iter().map(|&s| Decoder::new(input, s, 0)).collect::<Result<Vec<_>>>()?;
    let mut frames: Vec<Option<Frame>> = streams.iter().map(|_| None).collect();
    let mut packet = Packet::default();
    let take = |k: usize, d: &mut Decoder, frames: &mut Vec<Option<Frame>>| -> Result<()> {
        let mut f = Frame::new();
        if frames[k].is_none() && d.receive(&mut f)? == Pull::Got {
            frames[k] = Some(f);
        }
        Ok(())
    };
    while frames.iter().any(Option::is_none) && input.read(&mut packet)? {
        let Some(k) = streams.iter().position(|&s| s == packet.stream()) else { continue };
        if frames[k].is_none() {
            decoders[k].send(Some(&packet))?;
            take(k, &mut decoders[k], &mut frames)?;
        }
    }
    for (k, d) in decoders.iter_mut().enumerate() {
        if frames[k].is_none() {
            d.send(None)?;
            take(k, d, &mut frames)?;
        }
    }
    frames.into_iter().map(|f| f.ok_or_else(missing)).collect()
}

fn assemble(input: &mut Input, grid: &TileGrid) -> Result<Frame> {
    // 同一条流可能被多个位置引用
    let mut streams: Vec<usize> = grid.tiles.iter().map(|t| t.0).collect();
    streams.sort_unstable();
    streams.dedup();
    let frames = first_frames(input, &streams)?;
    let tiles: Vec<&Frame> = grid.tiles.iter().map(|t| &frames[streams.iter().position(|s| *s == t.0).unwrap()]).collect();

    let crop = format!("crop={}:{}:{}:{}", grid.width, grid.height, grid.offset.0, grid.offset.1);
    let description = if tiles.len() == 1 {
        format!("[in0]{crop}[out]")
    } else {
        let labels: String = (0..tiles.len()).map(|i| format!("[in{i}]")).collect();
        let layout = grid.tiles.iter().map(|t| format!("{}_{}", t.1, t.2)).collect::<Vec<_>>().join("|");
        format!("{labels}xstack=inputs={}:layout={layout},{crop}[out]", tiles.len())
    };
    let sources: Vec<_> = tiles.iter().map(|&like| Source::Video { like, time_base: TIME_BASE_Q }).collect();
    let mut graph = Graph::new(&description, &sources, 0)?;
    for (i, tile) in tiles.iter().enumerate() {
        let mut f = (*tile).clone();
        f.set_pts(0);
        graph.push(i, Some(&f))?;
        graph.push(i, None)?;
    }
    let mut out = Frame::new();
    match graph.pull(&mut out)? {
        Pull::Got => Ok(out),
        _ => Err(Error::new(tr!("无法读取画面"), 0)),
    }
}
