//! AI 超分：编码前先把画面（已镜像、裁切）用 Real-CUGAN 放大，存成新的素材，再走原来的流程。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use csm_core::encode_plan::{static_content_size, video_content_size};
use csm_core::model::{Size, StickerTask};
use csm_core::spec::{EMOJI_SIDE, EncodePreset, OutputMode};
use csm_core::tr;
use parking_lot::Mutex;

use crate::av::{Cancel, Error, Result};
use crate::encoder::check;
use crate::export::join_frames;
use crate::reader::{Options, Reader};
use crate::render::{Renderer, content_size, spec_for};
use crate::stills::Picture;

/// 送进模型的尺寸和放大倍数
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub input: Size,
    pub factor: i32,
}

/// 再多就要占几百 MB 磁盘、处理好几分钟
const MAX_FRAMES: usize = 600;
/// 放大后的素材总共留这么多
const KEEP_BYTES: u64 = 1 << 30;

/// 同时只放大一个：显存有限，一起跑并不会更快；拼图的各块也正好共用第一块做好的
static BUSY: Mutex<()> = Mutex::new(());

/// `tiles` 是拼图的列数和行数，这时 `task` 是整张
pub fn plan(task: &StickerTask, mode: OutputMode, tiles: Option<(i32, i32)>) -> Plan {
    plan_for(content_size(task), task.info.is_video, mode, tiles)
}

fn plan_for(content: Size, video: bool, mode: OutputMode, tiles: Option<(i32, i32)>) -> Plan {
    let output = match (tiles, mode.target()) {
        (Some((cols, rows)), _) => Size::new(EMOJI_SIDE * cols, EMOJI_SIDE * rows),
        // 有的平台不放大小图，按放得足够大之后的尺寸来算
        (None, Some(t)) => {
            let large = Size::new(content.w * 64, content.h * 64);
            if video { t.motion } else { t.still }.sizes(large, 1.0).0
        }
        (None, None) if video => video_content_size(content, mode),
        (None, None) => static_content_size(content, mode),
    };
    let side = |s: Size| f64::from(s.w.max(s.h).max(1));
    let zoom = side(output) / side(content);
    // 比成品还大的先缩到成品大小：再大也看不出来，只会更慢
    let shrink = |v: i32| ((f64::from(v) * zoom.min(1.0)).round() as i32).max(1);
    Plan { input: Size::new(shrink(content.w), shrink(content.h)), factor: ((zoom - 0.02).ceil() as i32).clamp(2, 4) }
}

/// 放大后的素材，按 `name` 缓存在 `dir`；返回改用它的任务，裁切和镜像已经做好
pub fn apply(
    task: &StickerTask,
    plan: Plan,
    program: &Path,
    dir: &Path,
    name: &str,
    cancel: &Cancel,
    progress: &mut dyn FnMut(f32),
) -> Result<StickerTask> {
    let extension = if task.info.is_video { "mkv" } else { "png" };
    let output = dir.join(format!("{name}.{extension}"));
    let _turn = loop {
        check(cancel)?;
        if let Some(turn) = BUSY.try_lock_for(Duration::from_millis(100)) {
            break turn;
        }
    };
    if output.is_file() {
        // 记下最近用过，清理时最后才轮到它
        let _ = std::fs::File::options().write(true).open(&output).and_then(|f| f.set_modified(SystemTime::now()));
    } else {
        std::fs::create_dir_all(dir).map_err(io)?;
        prune(dir);
        let work = tempfile::Builder::new().prefix("work-").tempdir_in(dir).map_err(io)?;
        let made = make(task, plan, program, work.path(), cancel, progress)?;
        std::fs::rename(made, &output).map_err(io)?;
    }
    let mut done = task.clone();
    done.input_path = output.to_string_lossy().into_owned();
    (done.crop, done.mirror, done.upscale) = (None, false, false);
    (done.info.width, done.info.height) = (plan.input.w * plan.factor, plan.input.h * plan.factor);
    if done.info.is_video {
        done.info.duration = task.effective_duration();
        (done.start_time, done.end_time) = (Some(0.0), Some(done.info.duration));
        done.info.is_animated_image = false;
    }
    Ok(done)
}

fn io(e: std::io::Error) -> Error {
    Error::new(tr!("无法写入临时文件: {reason}", reason = e), 0)
}

/// 删掉最久没用的，直到总量不超过上限
fn prune(dir: &Path) {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
        .filter_map(|e| e.metadata().ok().filter(|m| m.is_file()).and_then(|m| Some((m.modified().ok()?, m.len(), e.path()))))
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    let mut total = 0;
    for (_, size, path) in files {
        total += size;
        if total > KEEP_BYTES {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn make(task: &StickerTask, plan: Plan, program: &Path, work: &Path, cancel: &Cancel, progress: &mut dyn FnMut(f32)) -> Result<PathBuf> {
    let (from, to) = (work.join("in"), work.join("out"));
    std::fs::create_dir_all(&from).map_err(io)?;
    std::fs::create_dir_all(&to).map_err(io)?;
    let times = extract(task, plan.input, &from, cancel)?;
    progress(0.05);
    run(program, plan.factor, &from, &to, times.len(), cancel, &mut |f| progress(0.05 + 0.9 * f))?;
    let frames: Vec<(PathBuf, u32)> = times.into_iter().enumerate().map(|(i, ms)| (to.join(frame_name(i)), ms)).collect();
    let expected = (plan.input.w as u32 * plan.factor as u32, plan.input.h as u32 * plan.factor as u32);
    if frames.iter().any(|(path, _)| image::image_dimensions(path).ok() != Some(expected)) {
        return Err(Error::new(tr!("AI 超分失败"), 0));
    }
    if !task.info.is_video {
        return Ok(frames[0].0.clone());
    }
    let joined = work.join("joined.mkv");
    join_frames(&frames, &joined, cancel).map_err(|e| check(cancel).err().unwrap_or_else(|| Error::new(e, 0)))?;
    Ok(joined)
}

fn frame_name(i: usize) -> String {
    format!("{i:06}.png")
}

/// 把片段里的每一帧存成 PNG，返回各帧显示多少毫秒
fn extract(task: &StickerTask, size: Size, dir: &Path, cancel: &Cancel) -> Result<Vec<u32>> {
    let video = task.info.is_video;
    let (start, length) = if video { (task.start(), task.effective_duration()) } else { (0.0, 1.0) };
    let mut reader = Reader::open(Path::new(&task.input_path), Options::default(), cancel)?;
    if video {
        reader.seek(start)?;
    }
    // 圆角留到最后按成品尺寸来做，边缘才干净
    let mut spec = spec_for(task, size, size, EncodePreset::Fast, true);
    spec.round_mask = false;
    let mut starts: Vec<u32> = Vec::new();
    while let Some(shot) = reader.next_frame()? {
        check(cancel)?;
        let at = ((shot.at - start).max(0.0) * 1000.0).round() as u32;
        if shot.at - start >= length - 5e-4 {
            break;
        }
        // 同一毫秒里的只留一张
        if starts.last().is_some_and(|last| at <= *last) {
            continue;
        }
        if starts.len() == MAX_FRAMES {
            return Err(Error::new(tr!("AI 超分最多处理 {n} 帧，请截短片段", n = MAX_FRAMES), 0));
        }
        let frame = Renderer::new(&spec, task, reader.rotation, 0).once(&shot.frame)?;
        Picture::from_frame(&frame).save_png(&dir.join(frame_name(starts.len()))).map_err(|e| Error::new(e, 0))?;
        starts.push(if starts.is_empty() { 0 } else { at });
        if !video {
            break;
        }
    }
    if starts.is_empty() {
        return Err(Error::new(tr!("无法读取画面"), 0));
    }
    let end = ((length * 1000.0).round() as u32).max(starts.last().unwrap() + 1);
    Ok(starts.iter().zip(starts.iter().skip(1).chain([&end])).map(|(a, b)| b - a).collect())
}

fn run(program: &Path, factor: i32, from: &Path, to: &Path, count: usize, cancel: &Cancel, progress: &mut dyn FnMut(f32)) -> Result<()> {
    let mut command = Command::new(program);
    // 最强一档降噪：小图大多压缩过，不去掉的话噪点会被当成细节画出来
    command.arg("-i").arg(from).arg("-o").arg(to).args(["-f", "png", "-n", "3", "-s", &factor.to_string(), "-m"]);
    command.arg(program.with_file_name("models-se")).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
        if let Some(driver) = nvidia_driver() {
            command.env("VK_ADD_DRIVER_FILES", driver);
        }
    }
    let mut child = command.spawn().map_err(|e| Error::new(tr!("无法启动超分组件: {reason}", reason = e), 0))?;
    let mut stderr = child.stderr.take().expect("已设为管道");
    let errors = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
        String::from_utf8_lossy(&text).into_owned()
    });
    let status = loop {
        if let Some(status) = child.try_wait().map_err(io)? {
            break status;
        }
        if let Err(e) = check(cancel) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        let done = std::fs::read_dir(to).map_or(0, Iterator::count);
        progress(done as f32 / count as f32);
        std::thread::sleep(Duration::from_millis(100));
    };
    let errors = errors.join().unwrap_or_default();
    log::debug!("超分 {factor} 倍，{count} 帧：{}", errors.lines().filter(|l| !l.ends_with('%')).collect::<Vec<_>>().join(" | "));
    if status.success() { Ok(()) } else { Err(Error::new(tr!("AI 超分失败"), 0)) }
}

/// NVIDIA 的驱动有时没有登记 Vulkan，组件找不到显卡就会改用 CPU，慢好几倍；直接告诉它驱动在哪
#[cfg(windows)]
fn nvidia_driver() -> Option<PathBuf> {
    let store = PathBuf::from(std::env::var_os("SystemRoot")?).join(r"System32\DriverStore\FileRepository");
    let packages = std::fs::read_dir(store).ok()?.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("nv"));
    let found = packages.map(|e| e.path().join("nv-vk64.json")).filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)));
    found.max().map(|f| f.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enlarges_just_enough() {
        let plan = |w, h, video, mode| plan_for(Size::new(w, h), video, mode, None);
        let same = |w, h, factor| Plan { input: Size::new(w, h), factor };
        assert_eq!(plan(162, 162, true, OutputMode::Sticker), same(162, 162, 4));
        assert_eq!(plan(256, 100, false, OutputMode::Sticker), same(256, 100, 2));
        assert_eq!(plan(200, 200, false, OutputMode::Sticker), same(200, 200, 3));
        assert_eq!(plan(40, 40, false, OutputMode::Sticker), same(40, 40, 4));
        // 已经够大的，按成品大小处理
        assert_eq!(plan(1920, 1080, true, OutputMode::Gif), same(512, 288, 2));
        assert_eq!(plan(162, 162, true, OutputMode::Emoji), same(100, 100, 2));
        // 这些平台平时不放大小图
        assert_eq!(plan(162, 162, true, OutputMode::Wechat), same(162, 162, 4));
        assert_eq!(plan_for(Size::new(200, 100), true, OutputMode::Emoji, Some((6, 3))), same(200, 100, 3));
    }
}
