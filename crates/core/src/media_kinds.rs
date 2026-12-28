//! 按扩展名与文件头判断素材类型

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MediaKind {
    #[default]
    Unsupported,
    Video,
    AnimatedImage,
    StaticImage,
}

const VIDEO: &[&str] = &["mp4", "mkv", "webm", "mov", "avi", "flv", "m4v"];
const IMAGE: &[&str] = &["png", "apng", "jpg", "jpeg", "webp", "gif", "bmp", "tiff", "tif", "ico", "heic", "heif"];

/// 支持的视频扩展名（小写）
pub fn video_extensions() -> &'static [&'static str] {
    VIDEO
}

/// 支持的图片与动图扩展名（小写）
pub fn image_extensions() -> &'static [&'static str] {
    IMAGE
}

/// 打开文件对话框“媒体文件”过滤器的扩展名（视频在前）
pub fn open_file_filter() -> Vec<&'static str> {
    [VIDEO, IMAGE].concat()
}

// 不用 Path::extension：旧版把 ".png" 这样的文件名也视为 png
fn extension_of(path: &Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    name.rsplit_once('.').map(|(_, ext)| ext.to_lowercase()).unwrap_or_default()
}

/// 素材类型；png / webp 会读文件头区分动图
pub fn classify(path: &Path) -> MediaKind {
    let ext = extension_of(path);
    let ext = ext.as_str();
    let still_or_animated = |animated| if animated { MediaKind::AnimatedImage } else { MediaKind::StaticImage };
    match ext {
        _ if VIDEO.contains(&ext) => MediaKind::Video,
        "gif" | "apng" => MediaKind::AnimatedImage,
        "png" => still_or_animated(is_animated_png(path)),
        "webp" => still_or_animated(is_animated_webp(path)),
        _ if IMAGE.contains(&ext) => MediaKind::StaticImage,
        _ => MediaKind::Unsupported,
    }
}

/// 扩展名是否受支持
pub fn is_supported_media(path: &Path) -> bool {
    let ext = extension_of(path);
    VIDEO.contains(&ext.as_str()) || IMAGE.contains(&ext.as_str())
}

/// .zip / .json
pub fn is_import_file(path: &Path) -> bool {
    matches!(extension_of(path).as_str(), "zip" | "json")
}

/// 读文件头判断 PNG 是否为动图
pub fn is_animated_png(path: &Path) -> bool {
    // acTL 必须出现在第一个 IDAT 之前
    let scan = || -> std::io::Result<bool> {
        let mut file = File::open(path)?;
        let mut header = [0u8; 8];
        file.read_exact(&mut header)?;
        if &header != b"\x89PNG\r\n\x1a\n" {
            return Ok(false);
        }
        loop {
            file.read_exact(&mut header)?;
            match &header[4..] {
                b"acTL" => return Ok(true),
                b"IDAT" | b"IEND" => return Ok(false),
                _ => {}
            }
            let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
            file.seek(SeekFrom::Current(i64::from(length) + 4))?; // 数据 + CRC
        }
    };
    scan().unwrap_or(false)
}

/// 判断 WebP 是否为动图；用动图格式存的单帧图片算静态图
pub fn is_animated_webp(path: &Path) -> bool {
    let count = || -> std::io::Result<usize> {
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(12))?;
        let (mut frames, mut header) = (0, [0u8; 8]);
        while frames < 2 && file.read_exact(&mut header).is_ok() {
            frames += usize::from(&header[..4] == b"ANMF");
            let length = i64::from(u32::from_le_bytes([header[4], header[5], header[6], header[7]]));
            file.seek(SeekFrom::Current(length + (length & 1)))?;
        }
        Ok(frames)
    };
    is_webp_animation_format(path) && count().is_ok_and(|n| n != 1)
}

/// WebP 是否用动图格式存放，不管有几帧；FFmpeg 读不了这种格式
pub fn is_webp_animation_format(path: &Path) -> bool {
    let mut head = [0u8; 21];
    if File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_err() {
        return false;
    }
    // 扩展格式 VP8X 的标志字节里 bit1 表示动画
    head.starts_with(b"RIFF") && &head[8..16] == b"WEBPVP8X" && head[20] & 0x02 != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_by_extension_and_header() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, data: &[u8]| {
            let p = dir.path().join(name);
            std::fs::write(&p, data).unwrap();
            p
        };
        let still = write("still.png", b"\x89PNG\r\n\x1a\n\0\0\0\0IDAT\0\0\0\0");
        assert_eq!(classify(&still), MediaKind::StaticImage);
        let apng = write("anim.PNG", b"\x89PNG\r\n\x1a\n\0\0\0\x01junk\0\0\0\0\0\0\0\0\x08acTL");
        assert!(is_animated_png(&apng));
        assert_eq!(classify(&apng), MediaKind::AnimatedImage);
        let webp = write("a.webp", b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\x02");
        assert_eq!(classify(&webp), MediaKind::AnimatedImage);
        let lossy = write("b.webp", b"RIFF\0\0\0\0WEBPVP8 \x0a\0\0\0\x02");
        assert_eq!(classify(&lossy), MediaKind::StaticImage);
        assert_eq!(classify(Path::new("a.MKV")), MediaKind::Video);
        assert_eq!(classify(Path::new("a.gif")), MediaKind::AnimatedImage);
        assert_eq!(classify(Path::new("a.txt")), MediaKind::Unsupported);
        assert!(is_supported_media(Path::new("x/a.HEIC")));
        assert!(is_import_file(Path::new("a.ZIP")) && is_import_file(Path::new("a.json")));
        assert!(!is_import_file(Path::new("a.png")));
        assert_eq!(open_file_filter().len(), 19);
    }
}
