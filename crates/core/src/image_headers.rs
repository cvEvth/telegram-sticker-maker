//! 读 GIF / PNG(APNG) / WebP 文件头：
//!  - 透明：GIF 调色板透明（图形控制扩展的透明标记）、PNG 带 Alpha 的颜色类型或 tRNS、WebP 的 Alpha 标记；
//!  - 动图：逐帧时长累加（单帧缺省或为 0 时按 100ms）。

use std::fs::File;
use std::io::Read;
use std::path::Path;

pub const DEFAULT_FRAME_MS: i64 = 100;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Info {
    pub parsed: bool,
    pub has_alpha: bool,
    pub animated: bool,
    pub width: i32,
    pub height: i32,
    pub frames: i32,
    /// 动图逐帧时长之和
    pub duration_ms: i64,
}

impl Info {
    pub fn duration_seconds(&self) -> f64 {
        self.duration_ms as f64 / 1000.0
    }

    pub fn fps(&self) -> f64 {
        if self.duration_ms > 0 { f64::from(self.frames) * 1000.0 / self.duration_ms as f64 } else { 0.0 }
    }

    // 非动图统一为：解析成功算 1 帧，没有时长
    fn settle_still(&mut self) {
        if !self.animated {
            self.frames = i32::from(self.parsed);
            self.duration_ms = 0;
        }
    }
}

fn le16(p: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([p[at], p[at + 1]])
}

fn le24(p: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([p[at], p[at + 1], p[at + 2], 0])
}

fn le32(p: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([p[at], p[at + 1], p[at + 2], p[at + 3]])
}

fn be16(p: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([p[at], p[at + 1]])
}

fn be32(p: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([p[at], p[at + 1], p[at + 2], p[at + 3]])
}

fn or_default(ms: i64) -> i64 {
    if ms > 0 { ms } else { DEFAULT_FRAME_MS }
}

// 跳过一串数据子块，返回结束后的位置；越界返回 None
fn skip_sub_blocks(p: &[u8], mut at: usize) -> Option<usize> {
    while at < p.len() {
        let size = usize::from(p[at]);
        at += 1;
        if size == 0 {
            return Some(at);
        }
        at += size;
    }
    None
}

/// 解析 GIF
pub fn scan_gif(p: &[u8]) -> Info {
    let mut info = Info::default();
    let n = p.len();
    if n < 13 || !(p.starts_with(b"GIF87a") || p.starts_with(b"GIF89a")) {
        return info;
    }
    info.width = le16(p, 6).into();
    info.height = le16(p, 8).into();
    let mut pos = 13;
    if p[10] & 0x80 != 0 {
        pos += 3 * (1usize << ((p[10] & 0x07) + 1)); // 全局调色板
    }

    // 透明看合成后的画面：编码器常把后续帧没变化的像素标成透明（表示"保留上一帧"），这不算透明。
    // 算透明的情况：首帧带透明色或没铺满画布、或某帧处理方式为"恢复为背景"（露出透明背景）
    let mut pending_delay: i64 = -1;
    let mut pending_transparent = false;
    let mut pending_disposal = 0u8;
    while pos < n {
        let marker = p[pos];
        if marker == 0x3B {
            break;
        }
        if marker == 0x21 && pos + 1 < n {
            if p[pos + 1] == 0xF9 && pos + 7 < n && p[pos + 2] == 4 {
                // 图形控制扩展：透明标记 + 帧延迟（1/100 秒）
                let packed = p[pos + 3];
                pending_delay = i64::from(le16(p, pos + 4)) * 10;
                pending_transparent = packed & 0x01 != 0;
                pending_disposal = (packed >> 2) & 0x07;
            }
            match skip_sub_blocks(p, pos + 2) {
                Some(next) => pos = next,
                None => break,
            }
            continue;
        }
        if marker == 0x2C && pos + 10 <= n {
            let packed = p[pos + 9];
            if info.frames == 0 {
                let covers_canvas = le16(p, pos + 1) == 0
                    && le16(p, pos + 3) == 0
                    && i32::from(le16(p, pos + 5)) >= info.width
                    && i32::from(le16(p, pos + 7)) >= info.height;
                if pending_transparent || !covers_canvas {
                    info.has_alpha = true;
                }
            }
            if pending_disposal == 2 {
                info.has_alpha = true;
            }
            pos += 10;
            if packed & 0x80 != 0 {
                pos += 3 * (1usize << ((packed & 0x07) + 1)); // 局部调色板
            }
            pos += 1; // LZW 最小码长
            let next = skip_sub_blocks(p, pos);
            info.frames += 1;
            info.duration_ms += or_default(pending_delay);
            pending_delay = -1;
            pending_transparent = false;
            pending_disposal = 0;
            match next {
                Some(next) => pos = next,
                None => break,
            }
            continue;
        }
        break; // 无法识别的块：截断或损坏，按已读到的为准
    }
    info.parsed = info.frames > 0;
    info.animated = info.frames > 1;
    if !info.animated {
        info.duration_ms = 0;
    }
    info
}

/// 解析 PNG / APNG
pub fn scan_png(p: &[u8]) -> Info {
    let mut info = Info::default();
    let n = p.len();
    if n < 33 || !p.starts_with(b"\x89PNG\r\n\x1a\n") {
        return info;
    }
    let mut declared_frames = 0i32;
    let mut pos = 8;
    while pos + 8 <= n {
        let length = be32(p, pos) as usize;
        let kind = &p[pos + 4..pos + 8];
        let body = pos + 8;
        if length > n - body {
            break;
        }
        let d = &p[body..body + length];
        match kind {
            b"IHDR" if length >= 13 => {
                info.width = be32(d, 0) as i32;
                info.height = be32(d, 4) as i32;
                if d[9] == 4 || d[9] == 6 {
                    info.has_alpha = true; // 灰度 + Alpha / RGBA
                }
                info.parsed = true;
            }
            b"tRNS" => info.has_alpha = true, // 调色板透明或单色透明
            b"acTL" if length >= 8 => declared_frames = be32(d, 0) as i32,
            b"fcTL" if length >= 26 => {
                let num = i64::from(be16(d, 20));
                let den = match be16(d, 22) {
                    0 => 100,
                    den => i64::from(den),
                };
                info.frames += 1;
                info.duration_ms += or_default(num * 1000 / den);
            }
            b"IEND" => break,
            _ => {}
        }
        pos = body + length + 4; // + CRC
    }
    info.animated = declared_frames > 1 && info.frames > 1;
    info.settle_still();
    info
}

/// 解析 WebP
pub fn scan_webp(p: &[u8]) -> Info {
    let mut info = Info::default();
    let n = p.len();
    if n < 20 || !p.starts_with(b"RIFF") || &p[8..12] != b"WEBP" {
        return info;
    }
    let mut pos = 12usize;
    while pos.saturating_add(8) <= n {
        let kind = &p[pos..pos + 4];
        let size = le32(p, pos + 4) as usize;
        let body = pos + 8;
        let d = &p[body..body + size.min(n - body)];
        match kind {
            b"VP8X" if d.len() >= 10 => {
                if d[0] & 0x10 != 0 {
                    info.has_alpha = true;
                }
                if d[0] & 0x02 != 0 {
                    info.animated = true;
                }
                info.width = le24(d, 4) as i32 + 1;
                info.height = le24(d, 7) as i32 + 1;
                info.parsed = true;
            }
            b"ANMF" if d.len() >= 16 => {
                info.frames += 1;
                info.duration_ms += or_default(le24(d, 12).into());
            }
            b"ALPH" => info.has_alpha = true,
            b"VP8L" if d.len() >= 5 && d[0] == 0x2F => {
                let bits = le32(d, 1);
                if !info.parsed {
                    info.width = (bits & 0x3FFF) as i32 + 1;
                    info.height = ((bits >> 14) & 0x3FFF) as i32 + 1;
                    info.parsed = true;
                }
                if (bits >> 28) & 1 != 0 {
                    info.has_alpha = true;
                }
            }
            b"VP8 " if d.len() >= 10 && !info.parsed => {
                info.width = i32::from(le16(d, 6) & 0x3FFF);
                info.height = i32::from(le16(d, 8) & 0x3FFF);
                info.parsed = true;
            }
            _ => {}
        }
        pos = body.saturating_add(size).saturating_add(size & 1); // 块按偶数字节对齐
    }
    if info.animated && info.frames <= 1 {
        info.animated = false;
    }
    info.settle_still();
    info
}

/// 按文件头魔数选择解析器；不是这三种格式时 parsed = false
pub fn scan(data: &[u8]) -> Info {
    if data.starts_with(b"GIF8") {
        scan_gif(data)
    } else if data.starts_with(b"\x89PNG") {
        scan_png(data)
    } else if data.starts_with(b"RIFF") {
        scan_webp(data)
    } else {
        Info::default()
    }
}

/// 读文件并解析；打不开或不是这三种格式时 parsed = false
pub fn scan_file(path: &Path) -> Info {
    // 动图需要遍历所有块；文件头格式都不大，上限 256MB 防止异常文件
    const MAX_SIZE: u64 = 256 << 20;
    let read = || -> std::io::Result<Info> {
        let mut file = File::open(path)?;
        let mut data = Vec::new();
        (&mut file).take(16).read_to_end(&mut data)?;
        let known = data.starts_with(b"GIF8") || data.starts_with(b"\x89PNG") || data.starts_with(b"RIFF");
        if !known || file.metadata()?.len() > MAX_SIZE {
            return Ok(Info::default());
        }
        file.read_to_end(&mut data)?;
        Ok(scan(&data))
    };
    read().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    // 手工拼的 GIF：1x1，全局调色板 2 色
    fn gif(frames: &[Vec<u8>]) -> Vec<u8> {
        let mut g = b"GIF89a".to_vec();
        g.extend([0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0, 0, 0, 255, 255, 255]);
        for f in frames {
            g.extend(f);
        }
        g.push(b';');
        g
    }

    fn frame(delay_cs: u16, transparent: bool, disposal: u8) -> Vec<u8> {
        let mut f = vec![0x21, 0xf9, 0x04, u8::from(transparent) | (disposal << 2)];
        f.extend(delay_cs.to_le_bytes());
        f.extend([0, 0]); // 透明色索引、结束
        f.extend([0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0]); // 图像描述
        f.extend([0x02, 0x02, 0x44, 0x01, 0x00]); // LZW 数据
        f
    }

    #[test]
    fn gif_header_delays_and_transparency() {
        // 首帧延迟 0 按 100ms
        let info = scan(&gif(&[frame(0, false, 1), frame(50, false, 1)]));
        assert!(info.parsed);
        assert!(info.animated);
        assert_eq!(info.frames, 2);
        assert_eq!(info.duration_ms, 600);
        assert!(!info.has_alpha);
        assert!(!scan(&gif(&[frame(0, false, 1), frame(50, true, 1)])).has_alpha);
        assert!(scan(&gif(&[frame(0, true, 1), frame(50, false, 1)])).has_alpha);
        assert!(scan(&gif(&[frame(0, false, 2), frame(50, true, 1)])).has_alpha);
    }

    fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
        let mut c = (data.len() as u32).to_be_bytes().to_vec();
        c.extend(kind);
        c.extend(data);
        c.extend([0; 4]);
        c
    }

    #[test]
    fn png_palette_transparency() {
        let mut ihdr = [0u8; 13];
        ihdr[..4].copy_from_slice(&10u32.to_be_bytes());
        ihdr[4..8].copy_from_slice(&20u32.to_be_bytes());
        ihdr[8] = 8;
        ihdr[9] = 3; // 调色板
        let mut head = b"\x89PNG\r\n\x1a\n".to_vec();
        head.extend(chunk(b"IHDR", &ihdr));
        head.extend(chunk(b"PLTE", &[0; 6]));

        let info = scan(&[head.clone(), chunk(b"IEND", &[])].concat());
        assert!(info.parsed);
        assert!(!info.has_alpha);
        assert_eq!(info.width, 10);
        let data = [head, chunk(b"tRNS", &[0]), chunk(b"IEND", &[])].concat();
        let info = scan(&data);
        assert!(info.has_alpha);
        assert!(!info.animated);

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("p.png");
        std::fs::write(&file, &data).unwrap();
        assert_eq!(scan_file(&file), info);
        assert!(!scan_file(&dir.path().join("none.png")).parsed);
    }

    #[test]
    fn apng_frame_durations() {
        let mut fctl = [0u8; 26];
        fctl[21] = 1; // 1/10 秒
        fctl[23] = 10;
        let mut ihdr = [0u8; 13];
        ihdr[9] = 6;
        let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
        data.extend(chunk(b"IHDR", &ihdr));
        data.extend(chunk(b"acTL", &[0, 0, 0, 10, 0, 0, 0, 0]));
        for _ in 0..10 {
            data.extend(chunk(b"fcTL", &fctl));
        }
        data.extend(chunk(b"IEND", &[]));
        let info = scan(&data);
        assert!(info.animated && info.has_alpha);
        assert_eq!((info.frames, info.duration_ms), (10, 1000));
        assert_eq!(info.fps(), 10.0);
    }

    #[test]
    fn truncated_input_does_not_panic() {
        let full = gif(&[frame(10, true, 1), frame(10, false, 1)]);
        for len in 0..full.len() {
            scan(&full[..len]);
        }
        let webp = b"RIFF\0\0\0\0WEBPVP8X\xff\xff\xff\xff\x12\0\0\0\x07\0\0\x07\0\0";
        for len in 0..=webp.len() {
            scan(&webp[..len]);
        }
    }
}
