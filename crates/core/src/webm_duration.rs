//! 读写 WebM 文件头（Segment → Info → Duration）里记录的总时长。
//! 用于“3 秒破限”：保留全部帧，只把头部时长改写为 2.99 秒。

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::tr;

const EBML_HEADER: u32 = 0x1A45_DFA3;
const SEGMENT: u32 = 0x1853_8067;
const INFO: u32 = 0x1549_A966;
const TIMECODE_SCALE: u32 = 0x2A_D7B1;
const DURATION: u32 = 0x4489;
const CLUSTER: u32 = 0x1F43_B675;

/// 只需要文件开头一段：Info 总在第一个 Cluster 之前
const HEAD_BYTES: u64 = 1024 * 1024;

struct Element {
    id: u32,
    data: u64,
    /// None 表示未知长度
    size: Option<u64>,
}

/// EBML 变长整数。id 保留长度标记位，size 去掉标记位。返回（值，字节数）
fn read_vint(data: &[u8], pos: &mut u64, keep_marker: bool) -> Option<(u64, u32)> {
    let rest = data.get(usize::try_from(*pos).ok()?..)?;
    let first = *rest.first()?;
    let length = first.leading_zeros() + 1;
    if length > 8 {
        return None;
    }
    let bytes = rest.get(..length as usize)?;
    let head = if keep_marker { u64::from(first) } else { u64::from(first) & (0xFF >> length) };
    let value = bytes[1..].iter().fold(head, |v, &b| (v << 8) | u64::from(b));
    *pos += u64::from(length);
    Some((value, length))
}

fn read_element(data: &[u8], pos: &mut u64) -> Option<Element> {
    let (id, id_len) = read_vint(data, pos, true)?;
    if id_len > 4 {
        return None;
    }
    let (size, size_len) = read_vint(data, pos, false)?;
    let all_ones = (1u64 << (7 * size_len)) - 1;
    Some(Element { id: id as u32, data: *pos, size: (size != all_ones).then_some(size) })
}

struct DurationField {
    offset: usize,
    size: usize,
    timecode_scale: u64,
}

fn locate(data: &[u8]) -> Option<DurationField> {
    let data = &data[..data.len().min(HEAD_BYTES as usize)];
    let len = data.len() as u64;
    let mut pos = 0;
    let header = read_element(data, &mut pos)?;
    if header.id != EBML_HEADER {
        return None;
    }
    pos = header.data + header.size?;
    let segment = read_element(data, &mut pos)?;
    if segment.id != SEGMENT {
        return None;
    }

    let mut cursor = segment.data;
    while cursor < len {
        let child = read_element(data, &mut cursor)?;
        if child.id == CLUSTER {
            return None;
        }
        if child.id != INFO {
            cursor = child.data + child.size?;
            continue;
        }
        let end = (child.data + child.size?).min(len);
        let mut scale = 1_000_000;
        let mut duration = None;
        let mut p = child.data;
        while p < end {
            let item = read_element(data, &mut p)?;
            let size = item.size?;
            if item.id == TIMECODE_SCALE {
                let tail = data.get(item.data as usize..).unwrap_or_default();
                scale = tail.iter().take(size as usize).fold(0u64, |v, &b| (v << 8) | u64::from(b));
            } else if item.id == DURATION && (size == 4 || size == 8) {
                duration = Some((item.data, size));
            }
            p = item.data + size;
        }
        let (offset, size) = duration?;
        if scale == 0 || offset + size > len {
            return None;
        }
        return Some(DurationField { offset: offset as usize, size: size as usize, timecode_scale: scale });
    }
    None
}

/// 从内存中的文件头读取时长（秒）
pub fn read_bytes(data: &[u8]) -> Option<f64> {
    let field = locate(data)?;
    let bytes = &data[field.offset..field.offset + field.size];
    let ticks = match field.size {
        4 => f64::from(f32::from_be_bytes(bytes.try_into().ok()?)),
        _ => f64::from_be_bytes(bytes.try_into().ok()?),
    };
    Some(ticks * field.timecode_scale as f64 / 1e9)
}

/// 在内存缓冲里原位改写时长，不改变长度
pub fn write_bytes(data: &mut [u8], seconds: f64) -> Result<(), String> {
    let field = locate(data).ok_or_else(|| tr!("未找到 WebM 时长字段"))?;
    let ticks = seconds * 1e9 / field.timecode_scale as f64;
    let target = &mut data[field.offset..field.offset + field.size];
    match field.size {
        4 => target.copy_from_slice(&(ticks as f32).to_be_bytes()),
        _ => target.copy_from_slice(&ticks.to_be_bytes()),
    }
    Ok(())
}

fn read_head(file: &File) -> io::Result<Vec<u8>> {
    let mut head = Vec::new();
    file.take(HEAD_BYTES).read_to_end(&mut head)?;
    Ok(head)
}

/// 读取文件里记录的时长（秒）
pub fn read(path: &Path) -> Option<f64> {
    read_bytes(&read_head(&File::open(path).ok()?).ok()?)
}

/// 原位改写文件时长，不改变文件大小
pub fn write(path: &Path, seconds: f64) -> Result<(), String> {
    let error = |e: io::Error| e.to_string();
    let mut file = OpenOptions::new().read(true).write(true).open(path).map_err(error)?;
    let mut head = read_head(&file).map_err(error)?;
    write_bytes(&mut head, seconds)?;
    // 只回写时长字段本身
    let field = locate(&head).ok_or_else(|| tr!("未找到 WebM 时长字段"))?;
    file.seek(SeekFrom::Start(field.offset as u64)).map_err(error)?;
    file.write_all(&head[field.offset..field.offset + field.size]).map_err(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;

    /// 最小的 WebM 头：EBML + 未知长度的 Segment + Info
    fn sample(duration: &[u8]) -> Vec<u8> {
        let mut info = vec![0x2A, 0xD7, 0xB1, 0x83, 0x0F, 0x42, 0x40]; // TimecodeScale = 1000000
        info.extend([0x44, 0x89, 0x80 | duration.len() as u8]);
        info.extend(duration);
        let mut data = vec![0x1A, 0x45, 0xDF, 0xA3, 0x80, 0x18, 0x53, 0x80, 0x67, 0xFF];
        data.extend([0x15, 0x49, 0xA9, 0x66, 0x80 | info.len() as u8]);
        data.extend(info);
        data
    }

    #[test]
    fn in_memory_round_trip() {
        for mut data in [sample(&5000f32.to_be_bytes()), sample(&5000f64.to_be_bytes())] {
            let len = data.len();
            assert_eq!(read_bytes(&data), Some(5.0));
            write_bytes(&mut data, 2.99).unwrap();
            assert!((read_bytes(&data).unwrap() - 2.99).abs() < 0.001);
            assert_eq!(data.len(), len);
        }
    }

    #[test]
    fn rejects_garbage_and_truncation() {
        assert_eq!(read_bytes(b""), None);
        assert_eq!(read_bytes(b"not a webm file"), None);
        let full = sample(&5000f64.to_be_bytes());
        for end in 0..full.len() {
            assert_eq!(read_bytes(&full[..end]), None, "截断到 {end}");
        }
        assert_eq!(write_bytes(&mut [0u8; 16], 1.0), Err("未找到 WebM 时长字段".to_owned()));
    }

    fn ffmpeg() -> Option<PathBuf> {
        let env = |name: &str| std::env::var_os(name).map(PathBuf::from);
        let shipped = env("FFMPEG_ROOT").map(|r| r.join("bin").join(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" }));
        [env("CSM_TEST_FFMPEG"), shipped].into_iter().flatten().find(|p| p.is_file())
    }

    #[test]
    fn patches_real_file_in_place() {
        let Some(ffmpeg) = ffmpeg() else {
            eprintln!("跳过：找不到 ffmpeg");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("long.webm");
        let status = Command::new(ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i"])
            .args(["testsrc2=size=64x64:rate=10:duration=5", "-c:v", "libvpx-vp9", "-deadline", "realtime"])
            .arg(&out)
            .status()
            .unwrap();
        assert!(status.success());

        assert!((read(&out).unwrap() - 5.0).abs() < 0.2);
        let before = std::fs::read(&out).unwrap();
        write(&out, 2.99).unwrap();
        assert!((read(&out).unwrap() - 2.99).abs() < 0.001);
        let after = std::fs::read(&out).unwrap();
        assert_eq!(before.len(), after.len());
        // 除时长字段外一个字节都不动
        assert!(before.iter().zip(&after).filter(|(a, b)| a != b).count() <= 8);

        assert!(write(&dir.path().join("missing.webm"), 1.0).is_err());
    }
}
