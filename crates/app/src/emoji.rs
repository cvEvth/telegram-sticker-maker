//! 选表情页。数据是 Unicode CLDR 的名称和关键词，中、英、俄都能搜。

use std::rc::Rc;
use std::sync::OnceLock;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use tsm_core::ai_emoji::MAX_EMOJI_CHARS;
use tsm_core::tr;
use unicode_segmentation::UnicodeSegmentation;

use crate::app::{App, strings, with};
use crate::*;

const PER_ROW: usize = 7;
const RECENT_KEPT: usize = 21;
/// 还没有使用记录时，先给出做贴纸最常用的
const COMMON: [&str; 21] =
    ["😂", "🤣", "😭", "🥺", "😡", "😱", "😴", "🤔", "😎", "🥰", "😍", "😘", "😳", "🙄", "😏", "👍", "👋", "🙏", "❤️", "🎉", "❓"];

struct Emoji {
    group: usize,
    symbol: &'static str,
    words: &'static str,
}

fn table() -> &'static [Emoji] {
    static TABLE: OnceLock<Vec<Emoji>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let parse = |line: &'static str| {
            let mut f = line.splitn(3, '\t');
            Some(Emoji { group: f.next()?.parse().ok()?, symbol: f.next()?, words: f.next()? })
        };
        // 英格兰等三面旗编码太长，超过一张贴纸的表情上限
        let fits = |e: &Emoji| e.symbol.encode_utf16().count() <= MAX_EMOJI_CHARS;
        include_str!("../assets/emoji.tsv").lines().filter_map(parse).filter(fits).collect()
    })
}

fn group_name(group: usize) -> String {
    match group {
        0 => tr!("表情"),
        1 => tr!("人物和手势"),
        2 => tr!("动物和自然"),
        3 => tr!("食物"),
        4 => tr!("出行和地点"),
        5 => tr!("活动"),
        6 => tr!("物品"),
        7 => tr!("符号"),
        _ => tr!("旗帜"),
    }
}

/// 匹配程度，越小越好：整词、词的一部分、每个汉字都出现过（“爱心”能找到写着“爱 红心”的）
fn rank(words: &str, query: &str) -> Option<u8> {
    if words.split(' ').any(|w| w == query) {
        Some(0)
    } else if words.contains(query) {
        Some(1)
    } else {
        let han = |c: char| ('\u{4E00}'..='\u{9FFF}').contains(&c);
        query.chars().all(|c| han(c) && words.contains(c)).then_some(2)
    }
}

/// 每个词都要匹配上
pub fn search(query: &str) -> Vec<&'static str> {
    let query = query.trim().to_lowercase();
    let score = |e: &Emoji| query.split_whitespace().map(|q| rank(e.words, q)).try_fold(0, |worst, r| r.map(|r| worst.max(r)));
    let mut found: Vec<(u8, &str)> = table().iter().filter_map(|e| Some((score(e)?, e.symbol))).collect();
    found.sort_by_key(|f| f.0);
    found.into_iter().map(|f| f.1).collect()
}

fn rows<'a>(symbols: impl Iterator<Item = &'a str>) -> Vec<EmojiRow> {
    let all: Vec<SharedString> = symbols.map(SharedString::from).collect();
    all.chunks(PER_ROW).map(|c| EmojiRow { title: "".into(), cells: ModelRc::new(VecModel::from(c.to_vec())) }).collect()
}

fn header(title: String) -> EmojiRow {
    EmojiRow { title: title.into(), cells: ModelRc::default() }
}

/// 点了一个表情之后的新值：已有就去掉，没有就加上；加不下时返回 None
fn toggled(current: &str, symbol: &str) -> Option<String> {
    let mut list: Vec<&str> = current.graphemes(true).collect();
    if let Some(i) = list.iter().position(|g| *g == symbol) {
        list.remove(i);
        return Some(list.concat());
    }
    let next = format!("{current}{symbol}");
    (next.encode_utf16().count() <= MAX_EMOJI_CHARS).then_some(next)
}

impl App {
    fn recent(&self) -> Vec<&str> {
        let used = self.settings.recent_emoji.iter().map(String::as_str);
        let mut list: Vec<&str> = used.collect();
        list.extend(COMMON.iter().filter(|c| !self.settings.recent_emoji.iter().any(|r| r == *c)));
        list.truncate(RECENT_KEPT);
        list
    }

    pub fn open_emoji(&mut self) {
        if self.select.ids.is_empty() {
            return;
        }
        let ui = self.ui.global::<Inspector>();
        ui.set_side(0);
        ui.set_advance(self.settings.emoji_advance);
        ui.set_emoji_note("".into());
        self.show_emoji("");
        self.ui.global::<Inspector>().set_page(1);
        self.touch();
    }

    fn show_emoji(&mut self, query: &str) {
        let list = if query.trim().is_empty() {
            let mut list = vec![header(tr!("最近用过"))];
            list.extend(rows(self.recent().into_iter()));
            for group in 0..9 {
                list.push(header(group_name(group)));
                list.extend(rows(table().iter().filter(|e| e.group == group).map(|e| e.symbol)));
            }
            list
        } else {
            let found = search(query);
            let mut list =
                vec![header(if found.is_empty() { tr!("没找到，换个词试试") } else { tr!("找到 {n} 个", n = found.len()) })];
            list.extend(rows(found.into_iter()));
            list
        };
        self.ui.global::<Inspector>().set_rows(ModelRc::from(Rc::new(VecModel::from(list))));
    }

    /// 分类标题所在的行；0 是“最近用过”
    fn emoji_row(&self, tab: usize) -> i32 {
        let mut row = 0;
        if tab > 0 {
            row += 1 + self.recent().len().div_ceil(PER_ROW);
            for group in 0..tab - 1 {
                row += 1 + table().iter().filter(|e| e.group == group).count().div_ceil(PER_ROW);
            }
        }
        row as i32
    }

    pub fn sync_picked(&self, emoji: &str) {
        let ui = self.ui.global::<Inspector>();
        if let Some(model) = strings(ui.get_picked(), emoji.graphemes(true).map(str::to_owned).collect()) {
            ui.set_picked(model);
        }
    }

    fn pick_emoji(&mut self, symbol: &str) {
        let ids = self.selected_ids();
        let ui = self.ui.global::<Inspector>();
        let advance = ui.get_advance() && !self.editor.is_open();
        ui.set_emoji_note("".into());
        // 逐张快速挑选时直接换掉旧的；否则可以给一张配好几个
        let next = if advance { Some(symbol.to_owned()) } else { toggled(&ui.get_emoji(), symbol) };
        let Some(next) = next else {
            ui.set_emoji_note(tr!("一张贴纸放不下更多表情了").into());
            return;
        };
        self.set_emoji(&ids, &next);
        self.settings.recent_emoji.retain(|e| e != symbol);
        self.settings.recent_emoji.insert(0, symbol.to_owned());
        self.settings.recent_emoji.truncate(RECENT_KEPT);
        self.save_settings();
        if advance {
            self.next_sticker(1);
        }
    }

    fn unpick_emoji(&mut self, index: usize) {
        let current = self.ui.global::<Inspector>().get_emoji();
        let mut list: Vec<&str> = current.graphemes(true).collect();
        if index < list.len() {
            list.remove(index);
            self.set_emoji(&self.selected_ids(), &list.concat());
        }
    }

    fn next_sticker(&mut self, by: i32) {
        let before = self.select.current.clone();
        self.move_selection(i64::from(by), false);
        if by > 0 && self.select.current == before {
            self.toast(tr!("已经是最后一张了"));
        }
    }
}

pub fn connect(ui: &AppWindow) {
    let i = ui.global::<Inspector>();
    i.on_search(|text| with(move |a| a.show_emoji(&text)));
    i.on_pick_first(|text| {
        with(move |a| {
            if let Some(first) = search(&text).first() {
                a.pick_emoji(first);
            }
            a.show_emoji("");
        })
    });
    i.on_jump(|tab| crate::app::ask(|a| a.emoji_row(tab as usize)));
    i.on_pick(|e| with(move |a| a.pick_emoji(&e)));
    i.on_unpick(|n| with(move |a| a.unpick_emoji(n as usize)));
    i.on_next(|by| {
        with(move |a| {
            a.settings.emoji_advance = a.ui.global::<Inspector>().get_advance();
            a.next_sticker(by);
        })
    });
}

#[cfg(test)]
mod tests {
    use tsm_core::ai_emoji::extract_emoji;

    use super::*;

    #[test]
    fn finds_in_three_languages() {
        for (query, expected) in [("猫", "🐱"), ("cat", "🐱"), ("кот", "🐱"), ("爱心", "❤️"), ("thumbs up", "👍")] {
            assert!(search(query).contains(&expected), "{query}: {:?}", search(query).iter().take(9).collect::<Vec<_>>());
        }
        assert!(search("zzzz").is_empty());
        assert!(table().len() > 1500);
    }

    #[test]
    fn every_symbol_survives_the_filter() {
        // 选得出来的就必须存得下
        let lost: Vec<&str> = table().iter().map(|e| e.symbol).filter(|s| extract_emoji(s, false) != *s).collect();
        assert!(lost.is_empty(), "{lost:?}");
    }

    #[test]
    fn ai_choices_are_in_the_panel() {
        assert!(table().iter().any(|e| e.symbol == tsm_core::mosaic::TILE_EMOJI));
        let missing: Vec<&str> = tsm_core::ai_emoji::choices().filter(|c| !table().iter().any(|e| e.symbol == *c)).collect();
        assert!(missing.is_empty(), "{missing:?}");
    }

    #[test]
    fn toggling() {
        assert_eq!(toggled("", "😀").as_deref(), Some("😀"));
        assert_eq!(toggled("😀❤️", "😀").as_deref(), Some("❤️"));
        assert_eq!(toggled("😀😀😀😀😀😀", "😂"), None);
    }
}
