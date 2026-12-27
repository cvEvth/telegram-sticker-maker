//! 贴纸关键词规则：每个贴纸最多 20 个，合计不超过 64 个字符。

use std::cmp::Reverse;
use std::collections::HashMap;

use crate::spec::{MAX_KEYWORD_CHARS, MAX_KEYWORDS};
use crate::tr;

// 与旧版 QRegularExpression 的 \s 一致（不开 Unicode 属性时只含 ASCII 空白）
fn is_separator(c: char) -> bool {
    matches!(c, ',' | '，' | '、' | ';' | '；' | ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

/// 按逗号（中英文）、顿号、分号（中英文）、空白拆分，去掉空项
pub fn split(input: &str) -> Vec<String> {
    input.split(is_separator).map(str::trim).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

/// 字符数（按 Unicode 码点计，一个 Emoji 算一个）
pub fn char_count(text: &str) -> usize {
    text.chars().count()
}

/// 全部关键词的字符数之和
pub fn total_chars(keywords: &[String]) -> usize {
    keywords.iter().map(|k| char_count(k)).sum()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AddResult {
    pub added: Vec<String>,
    /// 第一条提示，如 "「哈哈」已存在"；全部成功时为空
    pub error: String,
}

/// 把一次输入里的词逐个加入 keywords；放不下的跳过并给出提示
pub fn add(keywords: &mut Vec<String>, input: &str) -> AddResult {
    let mut result = AddResult::default();
    let fail = |error: &mut String, message: String| {
        if error.is_empty() {
            *error = message;
        }
    };
    for word in split(input) {
        if keywords.contains(&word) {
            fail(&mut result.error, tr!("「{word}」已存在", word = word));
            continue;
        }
        if keywords.len() >= MAX_KEYWORDS {
            fail(&mut result.error, tr!("最多 {max} 个关键词", max = MAX_KEYWORDS));
            break;
        }
        let used = total_chars(keywords);
        if used >= MAX_KEYWORD_CHARS {
            fail(&mut result.error, tr!("总长度已达 {max} 字符上限", max = MAX_KEYWORD_CHARS));
            break;
        }
        let remaining = MAX_KEYWORD_CHARS - used;
        let need = char_count(&word);
        if need > remaining {
            fail(&mut result.error, tr!("「{word}」需 {need} 字符，剩余 {left}", word = word, need = need, left = remaining));
            continue; // 后面更短的词也许还放得下
        }
        keywords.push(word.clone());
        result.added.push(word);
    }
    result
}

/// 数量或总长度已到上限
pub fn is_full(keywords: &[String]) -> bool {
    keywords.len() >= MAX_KEYWORDS || total_chars(keywords) >= MAX_KEYWORD_CHARS
}

/// 正在打的最后一个词从哪里开始
fn last_word(text: &str) -> usize {
    text.char_indices().rfind(|(_, c)| is_separator(*c)).map_or(0, |(i, c)| i + c.len_utf8())
}

/// 输入时的候选词：`used` 是各贴纸的关键词，`taken` 是不用再列的，按 `text` 里最后一个词筛选。
/// 开头就匹配的在前，其次用得多的在前
pub fn suggest<'a>(used: impl IntoIterator<Item = &'a [String]>, taken: &[String], text: &str) -> Vec<String> {
    let (typed, query) = text.split_at(last_word(text));
    let (typed, query) = (split(typed), query.to_lowercase());
    let mut counts: Vec<(&str, usize)> = Vec::new();
    let mut index = HashMap::new();
    for word in used.into_iter().flatten() {
        let i = *index.entry(word.as_str()).or_insert_with(|| {
            counts.push((word, 0));
            counts.len() - 1
        });
        counts[i].1 += 1;
    }
    let mut found: Vec<_> = counts
        .into_iter()
        .filter(|(w, _)| !taken.iter().chain(&typed).any(|t| t == w))
        .filter_map(|(w, n)| w.to_lowercase().find(&query).map(|at| (at > 0, Reverse(n), w)))
        .collect();
    found.sort_by_key(|&(inside, n, _)| (inside, n));
    found.into_iter().map(|(.., w)| w.to_owned()).collect()
}

/// 用选中的候选词换掉正在打的最后一个词
pub fn complete(text: &str, word: &str) -> String {
    format!("{}{word}", &text[..last_word(text)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn keyword_split() {
        assert_eq!(split("哈哈, 笑死，绝了、好耶;ok；  yes\tno"), list(&["哈哈", "笑死", "绝了", "好耶", "ok", "yes", "no"]));
        assert!(split(" ,， ").is_empty());
        assert_eq!(char_count("😂a"), 2);
    }

    #[test]
    fn keyword_suggest() {
        let used = [list(&["笑死", "哈哈"]), list(&["哈哈", "OK"]), list(&["大笑", "ok啦"]), vec![]];
        let suggest = |taken: &[&str], text: &str| suggest(used.iter().map(Vec::as_slice), &list(taken), text);
        assert_eq!(suggest(&[], ""), list(&["哈哈", "笑死", "OK", "大笑", "ok啦"]));
        assert_eq!(suggest(&["哈哈"], "")[0], "笑死");
        assert_eq!(suggest(&[], "笑"), list(&["笑死", "大笑"]));
        assert_eq!(suggest(&[], "哈哈，o"), list(&["OK", "ok啦"]));
        assert_eq!(suggest(&[], "笑死，")[0], "哈哈");
        assert!(!suggest(&[], "笑死，").contains(&"笑死".to_owned()));
        assert!(suggest(&[], "没有").is_empty());
        assert_eq!(complete("哈哈，o", "OK"), "哈哈，OK");
        assert_eq!(complete("笑", "大笑"), "大笑");
    }

    #[test]
    fn keyword_add_rules() {
        let mut l = Vec::new();
        let r = add(&mut l, "哈哈 笑死");
        assert_eq!(r.added.len(), 2);
        assert!(r.error.is_empty());

        let r = add(&mut l, "哈哈，新词");
        assert_eq!(r.added, list(&["新词"]));
        assert_eq!(r.error, "「哈哈」已存在");

        let mut long = vec!["a".repeat(60)];
        let r = add(&mut long, "bbbbb cc");
        assert_eq!(r.error, "「bbbbb」需 5 字符，剩余 4");
        assert_eq!(r.added, list(&["cc"]));
        let r = add(&mut long, "dd ee");
        assert_eq!(r.added, list(&["dd"]));
        assert_eq!(r.error, "总长度已达 64 字符上限");
        assert!(is_full(&long));

        let mut many: Vec<String> = (0..20).map(|i| i.to_string()).collect();
        let r = add(&mut many, "x");
        assert!(r.added.is_empty());
        assert_eq!(r.error, "最多 20 个关键词");
        assert!(is_full(&many));
    }
}
