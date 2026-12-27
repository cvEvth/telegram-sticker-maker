//! 输出命名规则

use std::collections::HashSet;
use std::path::Path;

/// 去掉文件名非法字符与控制字符
pub fn sanitize_emoji(emoji: &str) -> String {
    let kept: String = emoji.chars().filter(|&c| c >= ' ' && !"<>:\"/\\|?*".contains(c)).collect();
    kept.trim().trim_end_matches('.').trim().to_owned()
}

/// "001_😂.webm"；无 Emoji 时 "001.webm"
pub fn sticker_file_name(index: usize, emoji: &str, extension: &str) -> String {
    let clean = sanitize_emoji(emoji);
    if clean.is_empty() { format!("{index:03}.{extension}") } else { format!("{index:03}_{clean}.{extension}") }
}

/// "TG_Stickers_20261017_143000"；`stamp` 为已格式化的 yyyyMMdd_HHmmss
pub fn timestamped_name(prefix: &str, stamp: &str) -> String {
    format!("{prefix}_{stamp}")
}

fn first_free_name(file_name: &str, is_taken: impl Fn(&str) -> bool) -> String {
    if !is_taken(file_name) {
        return file_name.to_owned();
    }
    let (base, ext) = match file_name.rfind('.') {
        Some(dot) if dot > 0 => file_name.split_at(dot),
        _ => (file_name, ""),
    };
    let mut n = 2u64;
    loop {
        let candidate = format!("{base}_{n}{ext}");
        if !is_taken(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// 与 `taken_lower`（已占用名称的小写形式）重名时追加 _2、_3……
pub fn unique_name(file_name: &str, taken_lower: &HashSet<String>) -> String {
    first_free_name(file_name, |c| taken_lower.contains(&c.to_lowercase()))
}

/// 同 [`unique_name`]，但检查磁盘上的目录内容
pub fn unique_file_name(dir: &Path, file_name: &str) -> String {
    first_free_name(file_name, |c| dir.join(c).exists())
}

/// 按顺序分成几个包，每包不超过 `limit` 个。`sizes` 是每张贴纸的文件数，同一张（拼图）不拆到两个包里
pub fn split_into_sets(sizes: &[usize], limit: usize) -> Vec<std::ops::Range<usize>> {
    let (mut sets, mut from, mut total) = (Vec::new(), 0, 0);
    for (i, &n) in sizes.iter().enumerate() {
        if total > 0 && total + n > limit {
            sets.push(from..i);
            (from, total) = (i, 0);
        }
        total += n;
    }
    if from < sizes.len() {
        sets.push(from..sizes.len());
    }
    sets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names() {
        assert_eq!(sticker_file_name(3, "😂", "webm"), "003_😂.webm");
        assert_eq!(sticker_file_name(1, "", "webp"), "001.webp");
        assert_eq!(sticker_file_name(12, "a/b", "webm"), "012_ab.webm");
        assert_eq!(sticker_file_name(1000, "👍", "webm"), "1000_👍.webm");
    }

    #[test]
    fn sanitize() {
        assert_eq!(sanitize_emoji("😂<>:\"/\\|?*"), "😂");
        assert_eq!(sanitize_emoji("  🙂\t "), "🙂");
        assert_eq!(sanitize_emoji("🙂."), "🙂");
    }

    #[test]
    fn unique_names() {
        let taken: HashSet<String> = ["001.webm", "001_2.webm"].map(String::from).into();
        assert_eq!(unique_name("001.webm", &taken), "001_3.webm");
        assert_eq!(unique_name("002.webm", &taken), "002.webm");
        assert_eq!(unique_name("001.WEBM", &taken), "001_3.WEBM");
        let folders: HashSet<String> = ["tg_stickers_20261017_143000".to_owned()].into();
        assert_eq!(unique_name("TG_Stickers_20261017_143000", &folders), "TG_Stickers_20261017_143000_2");
    }

    #[test]
    fn timestamped() {
        assert_eq!(timestamped_name("TG_Stickers", "20261017_143005"), "TG_Stickers_20261017_143005");
    }

    #[test]
    fn unique_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.zip"), b"x").unwrap();
        assert_eq!(unique_file_name(dir.path(), "a.zip"), "a_2.zip");
        assert_eq!(unique_file_name(dir.path(), "b.zip"), "b.zip");
    }

    #[test]
    fn sets_keep_order_and_never_cut_a_mosaic() {
        assert_eq!(split_into_sets(&[], 200), []);
        assert_eq!(split_into_sets(&[1; 200], 200), [0..200]);
        assert_eq!(split_into_sets(&[1; 201], 200), [0..200, 200..201]);
        assert_eq!(split_into_sets(&[100, 60, 1, 100, 100, 1], 200), [0..3, 3..5, 5..6]);
    }
}
