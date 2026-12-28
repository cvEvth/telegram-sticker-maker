//! 表情拼图：整张画面只解码、处理一次，切成小块放着，各块编码时直接取用。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;

use parking_lot::Mutex;
use tsm_core::encode_plan::{self, Plan};
use tsm_core::model::{Size, StickerTask};
use tsm_core::spec::{EMOJI_SIDE, EncodePreset, OutputMode};
use tsm_core::tr;

use crate::av::{Cancel, Error, Frame, Result};
use crate::encoder::input_for;
use crate::ffi::*;
use crate::motion::Motion;
use crate::reader::{Options, Reader};
use crate::render::{Renderer, render_clip, spec_for};

/// 整张画面放在内存里的上限，再多就写临时文件
const MEMORY_LIMIT: usize = 256 << 20;

/// 同一张拼图的各块共用的画面，由第一个用到的来准备
#[derive(Default)]
pub struct Shared(Mutex<Option<Arc<Sheet>>>);

/// 拼图里的一块。任务要给整张的（[`tsm_core::mosaic::Mosaic::whole`]）
#[derive(Clone, Copy)]
pub struct Tile<'a> {
    pub shared: &'a Shared,
    pub cols: i32,
    pub rows: i32,
    /// 从左到右、从上到下
    pub index: usize,
}

impl Shared {
    pub(crate) fn get(&self, prepare: impl FnOnce() -> Result<Sheet>) -> Result<Arc<Sheet>> {
        let mut ready = self.0.lock();
        if ready.is_none() {
            *ready = Some(Arc::new(prepare()?));
        }
        Ok(ready.as_ref().unwrap().clone())
    }
}

pub(crate) struct Sheet {
    /// 每块的编码参数都一样；静态图没有
    pub plan: Option<Plan>,
    pub fps: f64,
    pub count: usize,
    format: AVPixelFormat,
    /// 一块的一帧占多少字节
    bytes: usize,
    /// 每块各自从头到尾的画面
    memory: Vec<Vec<u8>>,
    /// 太长时放在这里，排列同上
    disk: Option<Mutex<File>>,
    /// 按几帧一块给 `disk` 留的位置
    room: usize,
    /// 自始至终没有透明像素的块
    solid: Vec<bool>,
}

fn disk_error(e: std::io::Error) -> Error {
    Error::new(tr!("无法写入临时文件: {reason}", reason = e), 0)
}

impl Sheet {
    pub fn prepare(
        task: &StickerTask,
        tile: &Tile<'_>,
        preset: EncodePreset,
        threads: i32,
        cancel: &Cancel,
        progress: &mut dyn FnMut(f32),
    ) -> Result<Self> {
        let size = Size::new(EMOJI_SIDE * tile.cols, EMOJI_SIDE * tile.rows);
        let tiles = (tile.cols * tile.rows) as usize;
        let video = task.info.is_video;
        let mut input = input_for(task, Size::new(EMOJI_SIDE, EMOJI_SIDE), OutputMode::Emoji, preset, 0.0);
        let spec = spec_for(task, size, size, preset, !video);
        let format = match (video, spec.alpha_output) {
            (false, _) => AV_PIX_FMT_RGBA,
            (true, true) => AV_PIX_FMT_YUVA420P,
            (true, false) => AV_PIX_FMT_YUV420P,
        };
        let bytes = Frame::video(format, EMOJI_SIDE, EMOJI_SIDE).bytes();
        let (fps, duration) =
            if video { (encode_plan::highest_fps(input.source_fps), encode_plan::plan(&input).duration) } else { (0.0, 0.0) };
        let room = ((duration * fps).ceil() as usize).max(1);
        let mut sheet =
            Self { plan: None, fps, count: 0, format, bytes, memory: vec![Vec::new(); tiles], disk: None, room, solid: vec![true; tiles] };
        if room * bytes * tiles > MEMORY_LIMIT {
            sheet.disk = Some(Mutex::new(tempfile::tempfile().map_err(disk_error)?));
        }
        if video {
            let mut motion = Motion::default();
            render_clip(task, &spec, duration, fps, threads, cancel, progress, &mut |f| {
                motion.add(&f);
                sheet.add(&f, tile.cols)
            })?;
            // 各块要一样流畅，按整张画面定一次
            input.speed = motion.speed(fps);
            sheet.plan = Some(encode_plan::plan(&input));
        } else {
            let mut reader = Reader::open(Path::new(&task.input_path), Options::default(), cancel)?;
            let shot = reader.next_frame()?.ok_or_else(|| Error::new(tr!("无法读取画面"), 0))?;
            sheet.add(&Renderer::new(&spec, task, reader.rotation, 0).once(&shot.frame)?, tile.cols)?;
        }
        Ok(sheet)
    }

    fn add(&mut self, frame: &Frame, cols: i32) -> Result<()> {
        if self.count >= self.room {
            return Ok(());
        }
        let mut raw = Vec::with_capacity(self.bytes);
        for i in 0..self.memory.len() {
            raw.clear();
            frame.append_part(i as i32 % cols * EMOJI_SIDE, i as i32 / cols * EMOJI_SIDE, Size::new(EMOJI_SIDE, EMOJI_SIDE), &mut raw);
            self.solid[i] = self.solid[i]
                && match self.format {
                    AV_PIX_FMT_YUVA420P => raw[self.bytes - (EMOJI_SIDE * EMOJI_SIDE) as usize..].iter().all(|a| *a == 255),
                    AV_PIX_FMT_RGBA => raw.iter().skip(3).step_by(4).all(|a| *a == 255),
                    _ => true,
                };
            match &self.disk {
                Some(file) => {
                    let mut file = file.lock();
                    file.seek(SeekFrom::Start(((i * self.room + self.count) * self.bytes) as u64)).map_err(disk_error)?;
                    file.write_all(&raw).map_err(disk_error)?;
                }
                None => self.memory[i].extend_from_slice(&raw),
            }
        }
        self.count += 1;
        Ok(())
    }

    /// 这一块编码时用的格式；不透明的块不带透明通道，更小也更快
    pub fn format_of(&self, index: usize) -> AVPixelFormat {
        if self.format == AV_PIX_FMT_YUVA420P && self.solid[index] { AV_PIX_FMT_YUV420P } else { self.format }
    }

    /// 某一块的某一帧，像素连续存放。透明通道排在最后，不需要时不看它就行
    pub fn read(&self, index: usize, at: usize, raw: &mut Vec<u8>) -> Result<()> {
        raw.resize(self.bytes, 0);
        let Some(file) = &self.disk else {
            raw.copy_from_slice(&self.memory[index][at * self.bytes..][..self.bytes]);
            return Ok(());
        };
        let failed = |e: std::io::Error| Error::new(tr!("无法读取临时文件: {reason}", reason = e), 0);
        let mut file = file.lock();
        file.seek(SeekFrom::Start(((index * self.room + at) * self.bytes) as u64)).map_err(failed)?;
        file.read_exact(raw).map_err(failed)
    }

    /// 帧率降到 `fps` 时用哪几帧：每一格取它中间时刻正在显示的画面
    pub fn frames_at(&self, fps: f64) -> Vec<usize> {
        frames_at(self.count, self.fps, fps)
    }
}

/// 每秒 `from` 帧的 `count` 帧画面，改成每秒 `to` 帧时用哪几帧
pub(crate) fn frames_at(count: usize, from: f64, to: f64) -> Vec<usize> {
    let wanted = ((count as f64 * to / from - 1e-3).ceil() as usize).max(1);
    (0..wanted).map(|n| (((n as f64 + 0.5) / to * from - 1e-6).max(0.0) as usize).min(count - 1)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lower_frame_rate_picks_even_steps() {
        let sheet = Sheet {
            plan: None,
            fps: 30.0,
            count: 90,
            format: AV_PIX_FMT_YUV420P,
            bytes: 0,
            memory: Vec::new(),
            disk: None,
            room: 90,
            solid: Vec::new(),
        };
        assert_eq!(sheet.frames_at(30.0), (0..90).collect::<Vec<_>>());
        let half = sheet.frames_at(15.0);
        assert_eq!((half.len(), half[0], half[44]), (45, 0, 88));
        let some = sheet.frames_at(24.0);
        assert!(some.len() == 72 && some.is_sorted() && *some.last().unwrap() <= 89);
        // 60 帧的原片挑 20 帧，间隔处处相同
        assert!(frames_at(120, 60.0, 20.0).windows(2).all(|w| w[1] - w[0] == 3));
    }
}
