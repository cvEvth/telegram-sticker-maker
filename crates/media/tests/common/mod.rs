//! 测试共用的素材。第 n 帧亮度是 20 + n % 25 * 8，看亮度就知道取到了哪一帧。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

use csm_media::export;

const PATTERN: &str = "geq=lum='20+mod(N,25)*8':cb=128:cr=128";

struct Media {
    dir: tempfile::TempDir,
}

fn ffmpeg(dir: &Path, args: &str, output: &str) {
    // 随程序分发的 ffmpeg 没有生成素材要用的编码器
    let full = std::env::var_os("CSM_TEST_FFMPEG").map(PathBuf::from).filter(|p| p.is_file());
    let status = Command::new(full.unwrap_or_else(export::ffmpeg_path))
        .current_dir(dir)
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(args.split('|').map(str::trim))
        .arg(output)
        .status()
        .expect("需要 ffmpeg");
    assert!(status.success(), "生成 {output} 失败");
}

static MEDIA: LazyLock<Media> = LazyLock::new(|| {
    csm_media::av::init();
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
    // 圆形从左往右移，其余透明；第 n 帧圆心在 (20 + 8n, 60)
    let ball = "format=rgba,geq=r=250:g=120:b=40:a='if(lt(hypot(X-20-8*N,Y-60),14),255,0)'";
    ffmpeg(d, &format!("-f|lavfi|-i|nullsrc=s=200x120:r=20,{ball}|-t|1|-c:v|apng|-f|apng"), "ball.png");
    ffmpeg(d, "-f|lavfi|-i|testsrc2=s=640x360:r=30,noise=alls=50:allf=t|-t|3|-c:v|mpeg4|-q:v|3", "noisy.mp4");
    Media { dir }
});

pub fn file(name: &str) -> PathBuf {
    MEDIA.dir.path().join(name)
}

pub fn luma_index(rgba: &[u8], pixel: usize) -> i32 {
    // 限制范围的亮度 16~235 换算成 0~255 的 RGB
    let v = f64::from(rgba[pixel * 4]) * 219.0 / 255.0 + 16.0;
    ((v - 20.0) / 8.0).round() as i32
}
