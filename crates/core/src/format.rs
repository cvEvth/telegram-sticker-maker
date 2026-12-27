//! 体积、时间码、帧率的文本格式化与解析。

/// 定点小数。Rust 的 `{:.n}` 在恰好一半时取偶数，这里改为远离零进位，与旧版显示一致
pub(crate) fn fixed(value: f64, decimals: usize) -> String {
    let scale = 10f64.powi(decimals as i32);
    let abs = value.abs();
    let product = abs * scale;
    // mul_add 为零说明乘法没有舍入误差，这时才是真正的“恰好一半”
    let tie = abs.mul_add(scale, -product) == 0.0 && product - product.floor() == 0.5;
    let value = if tie { ((product.floor() + 1.0) / scale).copysign(value) } else { value };
    format!("{value:.decimals$}")
}

/// "512 B" / "183.4 KB" / "12.3 MB"
pub fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;
    let v = bytes as f64;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        format!("{} KB", fixed(v / KB as f64, 1))
    } else if bytes < GB {
        format!("{} MB", fixed(v / MB as f64, 1))
    } else {
        format!("{} GB", fixed(v / GB as f64, 2))
    }
}

/// MM:SS.mmm，超过 1 小时为 HH:MM:SS.mmm
pub fn format_timecode(seconds: f64) -> String {
    let seconds = if seconds > 0.0 && seconds.is_finite() { seconds } else { 0.0 };
    let total = (seconds * 1000.0).round() as i64;
    let (h, m, s, ms) = (total / 3_600_000, total / 60_000 % 60, total / 1000 % 60, total % 1000);
    if h > 0 { format!("{h:02}:{m:02}:{s:02}.{ms:03}") } else { format!("{m:02}:{s:02}.{ms:03}") }
}

/// 支持 01:23:45.678、14:23.5、23.5、23.5s、863
pub fn parse_timecode(text: &str) -> Option<f64> {
    let t = text.trim();
    let t = t.strip_suffix(['s', 'S']).unwrap_or(t).trim();
    if t.is_empty() {
        return None;
    }
    let parts: Vec<&str> = t.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    let mut total = 0.0;
    for (i, part) in parts.iter().enumerate() {
        let v: f64 = part.trim().parse().ok()?;
        if v < 0.0 || !v.is_finite() {
            return None;
        }
        // 只有最后一段允许小数
        if i != parts.len() - 1 && v != v.floor() {
            return None;
        }
        // 分、秒必须小于 60
        if i > 0 && v >= 60.0 {
            return None;
        }
        total = total * 60.0 + v;
    }
    Some(total)
}

/// 最多两位小数并去掉末尾的 0："2.5"、"3"
pub fn format_seconds_short(seconds: f64) -> String {
    trim_zeros(fixed(seconds, 2))
}

/// 去掉小数末尾多余的 0 和小数点
pub(crate) fn trim_zeros(mut s: String) -> String {
    let len = s.trim_end_matches('0').trim_end_matches('.').len();
    s.truncate(len);
    s
}

/// 29.97 → 30、23.976 → 24，其余保持
pub fn normalize_frame_rate(fps: f64) -> f64 {
    if !(fps > 0.0 && fps.is_finite()) {
        return 0.0;
    }
    let rounded = fps.round();
    if (fps - rounded).abs() < 0.05 { rounded } else { fps }
}

/// 帧率文本
pub fn format_fps(fps: f64) -> String {
    format_seconds_short(fps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(187801), "183.4 KB");
        assert_eq!(format_bytes(12897484), "12.3 MB");
        assert_eq!(format_bytes(1280), "1.3 KB"); // 恰好一半时进位
    }

    #[test]
    fn timecode() {
        assert_eq!(format_timecode(1.2), "00:01.200");
        assert_eq!(format_timecode(83.456), "01:23.456");
        assert_eq!(format_timecode(3723.5), "01:02:03.500");
        assert_eq!(format_timecode(-1.0), "00:00.000");
    }

    #[test]
    fn parse() {
        let cases = [
            ("01:23:45.678", Some(5025.678)),
            ("14:23.5", Some(863.5)),
            ("23.5", Some(23.5)),
            ("23.5s", Some(23.5)),
            ("863", Some(863.0)),
            ("  00:01.200 ", Some(1.2)),
            ("", None),
            ("abc", None),
            ("1:2:3:4", None),
            ("-1", None),
            ("1:75", None),
            ("1.5:10", None),
        ];
        for (input, want) in cases {
            let got = parse_timecode(input);
            assert_eq!(got.is_some(), want.is_some(), "{input:?}");
            if let (Some(g), Some(w)) = (got, want) {
                assert!((g - w).abs() < 1e-9, "{input:?} → {g}");
            }
        }
    }

    #[test]
    fn frame_rate() {
        assert_eq!(normalize_frame_rate(29.97), 30.0);
        assert_eq!(normalize_frame_rate(23.976), 24.0);
        assert_eq!(normalize_frame_rate(25.0), 25.0);
        assert_eq!(normalize_frame_rate(12.5), 12.5);
        assert_eq!(normalize_frame_rate(0.0), 0.0);
        assert_eq!(format_fps(30.0), "30");
        assert_eq!(format_fps(12.5), "12.5");
    }
}
