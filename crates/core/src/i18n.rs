//! 多语言。源文是简体中文，译文在仓库根目录 `translations/en.json`、`ru.json`。
//!
//! 用法：`tr!("已添加 {n} 项", n = 3)`。译文写成对象时按参数 `n` 选复数形式：
//! `{"one": "...", "few": "...", "many": "..."}`（英语只需 one / many）。

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Lang {
    Zh = 0,
    En = 1,
    Ru = 2,
}

impl Lang {
    /// 设置里保存的代码；空或不认识的返回 None（跟随系统）
    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "zh_CN" | "zh" => Some(Self::Zh),
            "en" => Some(Self::En),
            "ru" => Some(Self::Ru),
            _ => None,
        }
    }

    /// 系统语言标识（如 "zh-CN"、"ru-RU"）对应的界面语言，其他一律用英语
    pub fn from_locale(locale: &str) -> Self {
        let l = locale.to_ascii_lowercase();
        if l.starts_with("zh") {
            Self::Zh
        } else if l.starts_with("ru") {
            Self::Ru
        } else {
            Self::En
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Entry {
    Plain(String),
    Plural(HashMap<String, String>),
}

type Catalog = HashMap<String, Entry>;

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn set_lang(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

pub fn lang() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::En,
        2 => Lang::Ru,
        _ => Lang::Zh,
    }
}

fn catalog(lang: Lang) -> Option<&'static Catalog> {
    static EN: OnceLock<Catalog> = OnceLock::new();
    static RU: OnceLock<Catalog> = OnceLock::new();
    let load = |text: &str| serde_json::from_str(text).expect("译文文件格式错误");
    match lang {
        Lang::Zh => None,
        Lang::En => Some(EN.get_or_init(|| load(include_str!("../../../translations/en.json")))),
        Lang::Ru => Some(RU.get_or_init(|| load(include_str!("../../../translations/ru.json")))),
    }
}

/// CLDR 复数类别
fn plural_category(lang: Lang, n: i64) -> &'static str {
    let n = n.abs();
    match lang {
        Lang::Zh => "many",
        Lang::En => {
            if n == 1 {
                "one"
            } else {
                "many"
            }
        }
        Lang::Ru => match (n % 10, n % 100) {
            (1, r) if r != 11 => "one",
            (2..=4, r) if !(12..=14).contains(&r) => "few",
            _ => "many",
        },
    }
}

/// 翻译并填入参数；没有译文时用源文
pub fn translate(source: &str, args: &[(&str, String)]) -> String {
    let lang = lang();
    let mut text = match catalog(lang).and_then(|c| c.get(source)) {
        None => source.to_owned(),
        Some(Entry::Plain(t)) => t.clone(),
        Some(Entry::Plural(forms)) => {
            let n = args.iter().find(|(k, _)| *k == "n").and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
            forms.get(plural_category(lang, n)).or_else(|| forms.get("many")).cloned().unwrap_or_else(|| source.to_owned())
        }
    };
    for (key, value) in args {
        text = text.replace(&format!("{{{key}}}"), value);
    }
    text
}

#[macro_export]
macro_rules! tr {
    ($source:literal) => { $crate::i18n::translate($source, &[]) };
    ($source:literal, $($key:ident = $value:expr),+ $(,)?) => {
        $crate::i18n::translate($source, &[$((stringify!($key), ($value).to_string())),+])
    };
}

/// 只登记一条要翻译的文字，本身不翻译；显示时再用 [`translate`] 查
#[macro_export]
macro_rules! tr_key {
    ($source:literal) => {
        $source
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn russian_plurals() {
        let cat = |n| plural_category(Lang::Ru, n);
        assert_eq!([cat(1), cat(2), cat(5), cat(11), cat(12), cat(21), cat(22)], ["one", "few", "many", "many", "many", "one", "few"]);
    }

    #[test]
    fn falls_back_to_source() {
        assert_eq!(translate("没有这条 {a}", &[("a", "x".into())]), "没有这条 x");
    }
}
