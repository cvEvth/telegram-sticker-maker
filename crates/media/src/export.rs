//! 导出“已裁切的源文件”：按片段剪切并应用裁切、圆角、镜像，保持高画质，不压到贴纸体积。
//! 要混流声音、处理各种容器，用随程序附带的 ffmpeg 命令行最稳妥。

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::Ordering;

use tsm_core::filter_graph::{build, round_mask};
use tsm_core::model::{Size, StickerTask};
use tsm_core::spec::EncodePreset;
use tsm_core::tr;

use crate::av::{Cancel, Error, Result};
use crate::reader::{Options, Reader};
use crate::render::{Renderer, content_size, full_sizes, render_clip, spec_for};
use crate::webp;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// 原样复制
    CopyWhole,
    /// 不重新编码直接剪切
    StreamCut,
    /// 重新编码为高画质 VP9 WebM，保留透明
    Reencode,
    /// 图片处理后按扩展名保存
    RenderImage,
}

#[derive(Clone, Debug)]
pub struct Trimmed {
    pub file: PathBuf,
    /// 不带点
    pub extension: String,
    /// `file` 就是用户的源文件，不能移动
    pub is_source_copy: bool,
    pub note: String,
}

/// 按素材类型和改动决定导出方式与扩展名
pub fn decide(task: &StickerTask) -> (Method, String) {
    let ext = Path::new(&task.input_path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let changed = task.crop.is_some() || task.crop_radius > 0.0 || task.mirror || !task.look.is_plain();
    if task.info.is_video {
        return match (changed, task.is_trimmed()) {
            (true, _) => (Method::Reencode, "webm".into()),
            // 动图每帧只存变化部分，直接剪切会花屏
            (false, true) if task.info.is_animated_image => (Method::Reencode, "webm".into()),
            (false, true) => (Method::StreamCut, ext),
            (false, false) => (Method::CopyWhole, ext),
        };
    }
    if !changed {
        return (Method::CopyWhole, ext);
    }
    let solid = task.crop_radius <= 0.0 && task.look.margin(512) == 0;
    let keep = solid && matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp");
    (Method::RenderImage, if keep { ext } else { "png".into() })
}

/// 随程序附带的 ffmpeg；开发时取 FFMPEG_ROOT，最后找 PATH
pub fn ffmpeg_path() -> PathBuf {
    let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let beside = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join(name)));
    let dev = std::env::var_os("FFMPEG_ROOT").map(|r| Path::new(&r).join("bin").join(name));
    [beside, dev].into_iter().flatten().find(|p| p.is_file()).unwrap_or_else(|| name.into())
}

/// 运行 ffmpeg；进度按输出时长换算成 0~1
fn run_ffmpeg(args: &[String], duration: f64, cancel: &Cancel, progress: &mut dyn FnMut(f64)) -> Result<()> {
    run_ffmpeg_fed(args, duration, cancel, progress, None)
}

/// 往 ffmpeg 的标准输入写画面
type Feed<'a> = &'a mut (dyn FnMut(ChildStdin) -> Result<()> + Send);

fn run_ffmpeg_fed(args: &[String], duration: f64, cancel: &Cancel, progress: &mut dyn FnMut(f64), feed: Option<Feed<'_>>) -> Result<()> {
    let mut command = Command::new(ffmpeg_path());
    command
        .args(["-hide_banner", "-nostdin", "-y", "-loglevel", "error", "-progress", "pipe:1", "-stats_period", "0.1"])
        .args(args)
        .stdin(if feed.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(|e| Error::new(tr!("无法启动 ffmpeg: {reason}", reason = e), 0))?;
    let mut stderr = child.stderr.take().expect("已设为管道");
    let errors = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
        String::from_utf8_lossy(&text).into_owned()
    });
    let (stdin, stdout) = (child.stdin.take(), child.stdout.take().expect("已设为管道"));
    let fed = std::thread::scope(|scope| {
        let feeding = feed.zip(stdin).map(|(feed, stdin)| scope.spawn(move || feed(stdin)));
        for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                break;
            }
            if let Some(us) = line.strip_prefix("out_time_us=").and_then(|v| v.trim().parse::<f64>().ok())
                && duration > 0.0
            {
                progress((us / 1e6 / duration).clamp(0.0, 1.0));
            }
        }
        feeding.map_or(Ok(()), |f| f.join().unwrap_or_else(|_| Err(Error::new("ffmpeg", 0))))
    });
    let status = child.wait().map_err(|e| Error::new(e.to_string(), 0))?;
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::cancelled());
    }
    if status.success() {
        return fed;
    }
    let text = errors.join().unwrap_or_default();
    let last = text.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("ffmpeg").trim().to_owned();
    Err(Error::new(last, 0))
}

/// 同步执行，只在工作线程调用。`output_base` 不含扩展名；进度为百分比
pub fn trim(task: &StickerTask, work_dir: &Path, output_base: &Path, cancel: &Cancel, progress: &dyn Fn(u8, &str)) -> Result<Trimmed> {
    let source = Path::new(&task.input_path);
    if !source.is_file() {
        return Err(Error::new(tr!("源文件缺失"), 0));
    }
    let io = |e: std::io::Error| Error::new(e.to_string(), 0);
    std::fs::create_dir_all(work_dir).map_err(io)?;
    if let Some(dir) = output_base.parent() {
        std::fs::create_dir_all(dir).map_err(io)?;
    }
    let (method, extension) = decide(task);
    // 文件名里可能有点号，不能用 with_extension
    let mut output = output_base.as_os_str().to_owned();
    output.push(format!(".{extension}"));
    let output = PathBuf::from(output);
    let whole = |note: String| Trimmed { file: source.into(), extension: extension.clone(), is_source_copy: true, note };
    let made = |note: String| Trimmed { file: output.clone(), extension: extension.clone(), is_source_copy: false, note };
    match method {
        Method::CopyWhole => {
            Ok(whole(if task.info.is_video { tr!("已导出（整段复制）") } else { tr!("已导出（原图复制）") }))
        }
        Method::StreamCut => {
            if stream_cut(task, &output, cancel, progress)? {
                return Ok(made(tr!("已导出（直接剪切）")));
            }
            let _ = std::fs::remove_file(&output);
            Ok(whole(tr!("已导出（无法剪切，已复制整个文件）")))
        }
        Method::Reencode => {
            if let Err(e) = reencode(task, work_dir, &output, cancel, progress) {
                let _ = std::fs::remove_file(&output);
                return Err(if e.is_cancelled() { e } else { Error::new(tr!("编码失败: {reason}", reason = e), 0) });
            }
            Ok(made(tr!("已导出（高画质 WebM）")))
        }
        Method::RenderImage => {
            render_image(task, &extension, &output, cancel, progress)?;
            Ok(made(tr!("已导出（已裁切图片）")))
        }
    }
}

fn text(v: impl ToString) -> String {
    v.to_string()
}

fn seconds(v: f64) -> String {
    format!("{v:.3}")
}

fn stream_cut(task: &StickerTask, output: &Path, cancel: &Cancel, progress: &dyn Fn(u8, &str)) -> Result<bool> {
    let duration = task.effective_duration();
    let label = tr!("直接剪切...");
    progress(5, &label);
    for maps in [&["-map", "0:v:0", "-map", "0:a?"][..], &["-map", "0"][..]] {
        let mut args = vec![text("-ss"), seconds(task.start()), text("-i"), task.input_path.clone(), text("-t"), seconds(duration)];
        args.extend(maps.iter().map(text));
        args.extend(["-c", "copy", "-avoid_negative_ts", "make_zero"].map(text));
        args.push(output.to_string_lossy().into_owned());
        match run_ffmpeg(&args, duration, cancel, &mut |f| progress(5 + (f * 90.0) as u8, &label)) {
            Ok(()) if std::fs::metadata(output).is_ok_and(|m| m.len() > 0) => return Ok(true),
            Err(e) if e.is_cancelled() => return Err(e),
            _ => {}
        }
    }
    Ok(false)
}

/// ffmpeg 解不了动态 WebP：把片段内的画面解出来，写成它能读的 APNG 式帧序列
fn webp_frames(task: &StickerTask, work_dir: &Path, cancel: &Cancel) -> Result<PathBuf> {
    let io = |e: std::io::Error| Error::new(tr!("无法写入临时文件: {reason}", reason = e), 0);
    let (start, end) = (task.start(), task.start() + task.effective_duration());
    let mut reader = Reader::open(Path::new(&task.input_path), Options::default(), cancel)?;
    reader.seek(start)?;
    let mut list = String::from("ffconcat version 1.0\n");
    let mut last = String::new();
    let mut i = 0;
    while let Some(f) = reader.next_frame()? {
        if f.at >= end {
            break;
        }
        last = format!("f{i:05}.png");
        let (w, h) = (f.frame.width() as u32, f.frame.height() as u32);
        image::save_buffer(work_dir.join(&last), &f.frame.packed(4), w, h, image::ColorType::Rgba8)
            .map_err(|e| Error::new(tr!("无法写入临时文件: {reason}", reason = e), 0))?;
        list += &format!("file '{last}'\nduration {:.3}\n", (f.end.min(end) - f.at.max(start)).max(0.001));
        i += 1;
    }
    // 最后一帧再写一次，它的时长才会生效
    list += &format!("file '{last}'\n");
    let path = work_dir.join("frames.ffconcat");
    std::fs::write(&path, list).map_err(io)?;
    Ok(path)
}

/// 加了白边、阴影这些外观的，滤镜做不出来：自己画好每一帧交给 ffmpeg 编码，声音仍取自原片
fn reencode_decorated(task: &StickerTask, output: &Path, cancel: &Cancel, progress: &dyn Fn(u8, &str)) -> Result<()> {
    let (start, duration) = (task.start(), task.effective_duration());
    let fps = if task.info.fps > 0.0 { task.info.fps.min(60.0) } else { 30.0 };
    let (content, canvas) = full_sizes(task);
    let spec = spec_for(task, content, canvas, EncodePreset::Fast, true);
    let label = tr!("高画质编码...");
    progress(5, &label);

    let mut args = ["-f", "rawvideo", "-pix_fmt", "rgba"].map(text).to_vec();
    args.extend([
        text("-video_size"),
        format!("{}x{}", canvas.w, canvas.h),
        text("-framerate"),
        format!("{fps:.3}"),
        text("-i"),
        text("pipe:0"),
    ]);
    let sound = !task.info.is_animated_image;
    if sound {
        args.extend([text("-ss"), seconds(start), text("-t"), seconds(duration), text("-i"), task.input_path.clone()]);
    }
    let format = if spec.alpha_output { "yuva420p" } else { "yuv420p" };
    args.extend([text("-vf"), format!("scale=out_color_matrix=bt709:out_range=tv,format={format}"), text("-map"), text("0:v")]);
    if sound {
        args.extend([text("-map"), text("1:a:0?")]);
    }
    args.extend(ENCODING.map(text));
    args.push(output.to_string_lossy().into_owned());
    let mut feed = |mut stdin: ChildStdin| {
        let mut raw = Vec::new();
        render_clip(task, &spec, duration, fps, 4, cancel, &mut |_| {}, &mut |f| {
            f.write_raw(&mut raw);
            // ffmpeg 提前退出时，原因看它自己的报错
            stdin.write_all(&raw).map_err(|e| Error::new(e.to_string(), 0))
        })
    };
    run_ffmpeg_fed(&args, duration, cancel, &mut |f| progress(5 + (f * 90.0) as u8, &label), Some(&mut feed))
}

const ENCODING: [&str; 16] = [
    "-c:v",
    "libvpx-vp9",
    "-crf",
    "18",
    "-b:v",
    "0",
    "-deadline",
    "good",
    "-cpu-used",
    "2",
    "-row-mt",
    "1",
    "-c:a",
    "libopus",
    "-b:a",
    "128k",
];

fn reencode(task: &StickerTask, work_dir: &Path, output: &Path, cancel: &Cancel, progress: &dyn Fn(u8, &str)) -> Result<()> {
    if !task.look.is_plain() {
        return reencode_decorated(task, output, cancel, progress);
    }
    let (start, duration) = (task.start(), task.effective_duration());
    let size = content_size(task);
    let content = Size::new(size.w & !1, size.h & !1);
    let spec = spec_for(task, content, content, EncodePreset::Fast, false);
    let label = tr!("高画质编码...");
    progress(5, &label);

    let mut args = Vec::new();
    if task.info.video_codec == "webp" {
        args.extend([text("-f"), text("concat"), text("-safe"), text("0"), text("-i")]);
        args.push(webp_frames(task, work_dir, cancel)?.to_string_lossy().into_owned());
    } else {
        // 动图只能从头解码，用输出端定位
        if start > 0.0 && !task.info.is_animated_image {
            args.extend([text("-ss"), seconds(start)]);
        }
        // FFmpeg 自带的 VP8/VP9 解码器会丢掉透明通道
        match task.info.video_codec.as_str() {
            "vp9" if task.info.has_alpha => args.extend([text("-c:v"), text("libvpx-vp9")]),
            "vp8" if task.info.has_alpha => args.extend([text("-c:v"), text("libvpx")]),
            _ => {}
        }
        args.extend([text("-i"), task.input_path.clone()]);
    }
    if spec.round_mask {
        let path = work_dir.join("mask.png");
        image::save_buffer(&path, &round_mask(content, task.crop_radius), content.w as u32, content.h as u32, image::ColorType::L8)
            .map_err(|_| Error::new(tr!("无法生成圆角遮罩"), 0))?;
        args.extend([text("-i"), path.to_string_lossy().into_owned()]);
    }
    args.extend([text("-filter_complex"), build(&spec), text("-map"), text("[out]"), text("-map"), text("0:a:0?")]);
    if start > 0.0 && task.info.is_animated_image && task.info.video_codec != "webp" {
        args.extend([text("-ss"), seconds(start)]);
    }
    args.extend([text("-t"), seconds(duration)]);
    args.extend(ENCODING.map(text));
    args.extend([text("-pix_fmt"), text(if spec.alpha_output { "yuva420p" } else { "yuv420p" })]);
    args.push(output.to_string_lossy().into_owned());
    run_ffmpeg(&args, duration, cancel, &mut |f| progress(5 + (f * 90.0) as u8, &label))
}

fn render_image(task: &StickerTask, extension: &str, output: &Path, cancel: &Cancel, progress: &dyn Fn(u8, &str)) -> Result<()> {
    progress(10, &tr!("处理画面..."));
    let (content, canvas) = if task.look.is_plain() { (content_size(task), content_size(task)) } else { full_sizes(task) };
    let mut reader = Reader::open(Path::new(&task.input_path), Options::default(), cancel)?;
    let shot = reader.next_frame()?.ok_or_else(|| Error::new(tr!("无法读取画面"), 0))?;
    let spec = spec_for(task, content, canvas, EncodePreset::Fast, true);
    let frame = Renderer::new(&spec, task, reader.rotation, 0).once(&shot.frame)?;
    let (w, h, rgba) = (frame.width() as u32, frame.height() as u32, frame.packed(4));
    let failed = |_| Error::new(tr!("无法写入输出文件"), 0);
    progress(60, &tr!("处理画面..."));
    match extension {
        "webp" => std::fs::write(output, webp::encode(&rgba, w as i32, h as i32, webp::Mode::Lossless { effort: 4 })?)
            .map_err(|_| Error::new(tr!("无法写入输出文件"), 0)),
        "jpg" | "jpeg" => {
            let rgb = crate::stills::flatten(&rgba);
            let file = std::fs::File::create(output).map_err(|_| Error::new(tr!("无法写入输出文件"), 0))?;
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(file), 95);
            encoder.encode(&rgb, w, h, image::ExtendedColorType::Rgb8).map_err(failed)
        }
        _ => image::save_buffer(output, &rgba, w, h, image::ColorType::Rgba8).map_err(failed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tsm_core::model::{MediaInfo, Rect};

    fn task(path: &str, video: bool) -> StickerTask {
        let info = MediaInfo { is_video: video, width: 100, height: 100, duration: 5.0, ..Default::default() };
        StickerTask::from_media(path, info)
    }

    #[test]
    fn decide_method_and_extension() {
        let is = |t: &StickerTask, m, e: &str| assert_eq!(decide(t), (m, e.to_owned()));
        let mut v = task("a/b.MOV", true);
        is(&v, Method::CopyWhole, "mov");
        v.end_time = Some(2.0);
        is(&v, Method::StreamCut, "mov");
        v.mirror = true;
        is(&v, Method::Reencode, "webm");

        let mut gif = task("a.gif", true);
        gif.info.is_animated_image = true;
        is(&gif, Method::CopyWhole, "gif");
        gif.end_time = Some(2.0);
        is(&gif, Method::Reencode, "webm");

        let mut p = task("a.jpg", false);
        is(&p, Method::CopyWhole, "jpg");
        p.crop = Some(Rect::new(0, 0, 50, 50));
        is(&p, Method::RenderImage, "jpg");
        p.crop_radius = 0.5;
        is(&p, Method::RenderImage, "png");
        let mut h = task("a.heic", false);
        h.mirror = true;
        is(&h, Method::RenderImage, "png");
    }
}
