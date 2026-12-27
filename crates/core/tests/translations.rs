//! 检查译文是否齐全：漏译、多余条目、占位符不一致都会报出来。
//!
//! 设环境变量 `TSM_DUMP_STRINGS=文件` 时，把全部源文连同所在文件写成 JSON，方便翻译。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

type Sources = BTreeMap<String, BTreeSet<String>>;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
    for item in std::fs::read_dir(dir).unwrap().flatten() {
        let path = item.path();
        if path.is_dir() {
            walk(&path, found);
        } else {
            found.push(path);
        }
    }
}

/// 从 `rest` 开头的字符串字面量取出内容；不是字面量时返回 None
fn literal(rest: &str) -> Option<String> {
    let mut chars = rest.trim_start().strip_prefix('"')?.chars();
    let mut text = String::new();
    loop {
        match chars.next()? {
            '"' => return Some(text),
            '\\' => match chars.next()? {
                'n' => text.push('\n'),
                't' => text.push('\t'),
                '\n' => {
                    let left = chars.as_str().trim_start();
                    chars = left.chars();
                }
                c => text.push(c),
            },
            c => text.push(c),
        }
    }
}

fn sources() -> Sources {
    let mut files = Vec::new();
    for dir in ["core/src", "services/src", "media/src", "app/src", "app/ui"] {
        walk(&root().join("crates").join(dir), &mut files);
    }
    let mut found = Sources::new();
    for path in files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let markers: &[&str] = match path.extension().and_then(|e| e.to_str()) {
            Some("rs") if name != "i18n.rs" => &["tr!(", "tr_key!("],
            Some("slint") => &["T.t("],
            _ => continue,
        };
        let text = std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
        for marker in markers {
            for (i, _) in text.match_indices(marker) {
                // include_str!( 的结尾也长这样
                if text[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                if let Some(source) = literal(&text[i + marker.len()..]) {
                    found.entry(source).or_default().insert(name.clone());
                }
            }
        }
    }
    found
}

fn placeholders(text: &str) -> BTreeSet<&str> {
    text.split('{').skip(1).filter_map(|p| p.split_once('}')).map(|p| p.0).collect()
}

fn check(lang: &str, forms: &[&str]) {
    let sources = sources();
    let text = std::fs::read_to_string(root().join(format!("translations/{lang}.json"))).unwrap();
    let catalog: BTreeMap<String, Value> = serde_json::from_str(&text).unwrap();
    let mut problems = Vec::new();
    for (source, files) in &sources {
        let expected = placeholders(source);
        match catalog.get(source) {
            None => problems.push(format!("漏译: {source}  ({files:?})")),
            Some(Value::String(t)) if t.trim().is_empty() => problems.push(format!("空译文: {source}")),
            Some(Value::String(t)) => {
                if placeholders(t) != expected {
                    problems.push(format!("占位符不一致: {source} → {t}"));
                }
            }
            Some(Value::Object(o)) => {
                if !expected.contains("n") {
                    problems.push(format!("没有 {{n}} 却用了复数: {source}"));
                }
                if o.keys().map(String::as_str).collect::<BTreeSet<_>>() != forms.iter().copied().collect() {
                    problems.push(format!("复数形式应为 {forms:?}: {source}"));
                }
                for (form, t) in o {
                    let mut got = placeholders(t.as_str().unwrap_or(""));
                    // 单数可以直接写成 “a sticker”
                    if form == "one" {
                        got.insert("n");
                    }
                    if got != expected {
                        problems.push(format!("占位符不一致: {source} [{form}] → {t}"));
                    }
                }
            }
            Some(_) => problems.push(format!("格式不对: {source}")),
        }
    }
    problems.extend(catalog.keys().filter(|k| !sources.contains_key(*k)).map(|k| format!("源码里已经没有: {k}")));
    assert!(problems.is_empty(), "{lang}: {} 处问题\n{}", problems.len(), problems.join("\n"));
}

#[test]
fn english_is_complete() {
    check("en", &["one", "many"]);
}

#[test]
fn russian_is_complete() {
    check("ru", &["one", "few", "many"]);
}

#[test]
fn dump() {
    let sources = sources();
    assert!(sources.len() > 200, "只找到 {} 条，扫描规则可能失效了", sources.len());
    if let Some(path) = std::env::var_os("TSM_DUMP_STRINGS") {
        std::fs::write(path, serde_json::to_string_pretty(&sources).unwrap()).unwrap();
    }
}
