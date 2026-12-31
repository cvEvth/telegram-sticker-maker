//! 右键菜单和“添加”“更多”菜单。

use std::sync::Arc;

use csm_core::model::StickerTask;
use csm_core::spec::OutputMode;
use csm_core::tr;
use slint::{Color, ComponentHandle, Image, Model, ModelRc, VecModel};

use crate::app::{App, SITE_URL, with};
use crate::*;

#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    None,
    AddFiles,
    AddFolder,
    AddLinks,
    Paste,
    Edit,
    Emoji,
    Ai,
    ConvertSelected,
    Duplicate,
    Mosaic,
    ShowSource,
    Relink,
    SelectAll,
    Invert,
    Remove,
    ExportSources,
    ExportTrimmed,
    OpenOutput,
    Site,
    Log,
    Clear,
    Platform(OutputMode),
}

struct Item {
    action: Action,
    text: String,
    icon: Option<Image>,
    /// 图标颜色；透明 = 用默认的
    tint: Color,
    hint: String,
    checked: bool,
    danger: bool,
    enabled: bool,
}

fn item(action: Action, icon: Image, text: String, hint: &'static str) -> Item {
    Item { action, text, icon: Some(icon), hint: hint.into(), enabled: true, ..line() }
}

fn line() -> Item {
    Item {
        action: Action::None,
        text: String::new(),
        icon: None,
        tint: Color::default(),
        hint: String::new(),
        checked: false,
        danger: false,
        enabled: false,
    }
}

impl App {
    fn show_menu(&mut self, items: Vec<Item>, x: f32, y: f32) {
        self.menu = items.iter().map(|i| i.action).collect();
        let checkable = items.iter().any(|i| i.checked);
        let entries: Vec<MenuEntry> = items
            .into_iter()
            .map(|i| MenuEntry {
                separator: i.action == Action::None,
                has_icon: i.icon.is_some(),
                icon: i.icon.unwrap_or_default(),
                text: i.text.into(),
                tint: i.tint,
                hint: i.hint.into(),
                checked: i.checked,
                danger: i.danger,
                disabled: !i.enabled,
            })
            .collect();
        let m = self.ui.global::<Menu>();
        m.set_entries(ModelRc::new(VecModel::from(entries)));
        m.set_checkable(checkable);
        m.set_x(x);
        m.set_y(y);
        m.set_open(true);
        self.focus();
    }

    pub fn card_menu(&mut self, x: f32, y: f32) {
        let n = self.select.ids.len();
        let Some(t) = self.current_task() else { return };
        let icons = self.ui.global::<Icons>();
        let missing = self.is_missing(&t);
        let mut items = Vec::new();
        if missing {
            items.push(item(Action::Relink, icons.get_search(), tr!("重新指定原文件…"), ""));
            items.push(line());
        }
        if n == 1 {
            items.push(Item { enabled: !missing, ..item(Action::Edit, icons.get_scissors(), tr!("剪辑与裁切"), "Enter") });
        }
        items.push(item(Action::Emoji, icons.get_smile(), tr!("选表情"), "E"));
        items.push(item(Action::Ai, icons.get_sparkles(), tr!("AI 选表情"), ""));
        items.push(line());
        let convert = if n == 1 { tr!("仅转换并输出此贴纸") } else { tr!("仅转换并输出选中的 {n} 张", n = n) };
        items.push(Item { enabled: !self.converter.is_busy(), ..item(Action::ConvertSelected, icons.get_package(), convert, "") });
        items.push(item(Action::Duplicate, icons.get_copy(), tr!("复制一份"), "Ctrl+D"));
        if !missing {
            let cut = if t.mosaic.is_some() { tr!("修改表情拼图…") } else { tr!("切成表情拼图…") };
            items.push(item(Action::Mosaic, icons.get_grid(), cut, ""));
        }
        if n == 1 && !missing {
            items.push(item(Action::ShowSource, icons.get_folder(), tr!("定位原文件"), ""));
        }
        items.push(line());
        items.push(item(Action::SelectAll, icons.get_grid(), tr!("全选"), "Ctrl+A"));
        items.push(item(Action::Invert, icons.get_repeat(), tr!("反选"), ""));
        items.push(line());
        let remove = if n == 1 { tr!("移除") } else { tr!("移除选中的 {n} 张", n = n) };
        items.push(Item { danger: true, ..item(Action::Remove, icons.get_trash(), remove, "Del") });
        self.show_menu(items, x, y);
    }

    fn add_menu(&mut self, x: f32, y: f32) {
        let icons = self.ui.global::<Icons>();
        let items = vec![
            item(Action::AddFiles, icons.get_plus(), tr!("选择文件…"), "Ctrl+O"),
            item(Action::AddFolder, icons.get_folder(), tr!("选择文件夹…"), "Ctrl+Shift+O"),
            item(Action::AddLinks, icons.get_link(), tr!("从链接导入…"), "Ctrl+L"),
            item(Action::Paste, icons.get_copy(), tr!("从剪贴板粘贴"), "Ctrl+V"),
        ];
        self.show_menu(items, x, y);
    }

    fn more_menu(&mut self, x: f32, y: f32) {
        let some = !self.doc.tasks().is_empty();
        let icons = self.ui.global::<Icons>();
        let items = vec![
            Item { enabled: some, ..item(Action::ExportSources, icons.get_export(), tr!("导出原片和编辑记录…"), "") },
            Item { enabled: some, ..item(Action::ExportTrimmed, icons.get_scissors(), tr!("导出原画质片段"), "") },
            line(),
            item(Action::OpenOutput, icons.get_folder(), tr!("打开输出文件夹"), ""),
            item(Action::Site, icons.get_external(), tr!("在线创建贴纸包"), ""),
            item(Action::Log, icons.get_info(), tr!("运行日志"), ""),
            line(),
            Item { danger: true, enabled: some, ..item(Action::Clear, icons.get_trash(), tr!("清空列表"), "") },
        ];
        self.show_menu(items, x, y);
    }

    /// 输出给哪个平台
    fn platform_menu(&mut self, x: f32, y: f32) {
        let platforms = self.ui.global::<Icons>().get_platforms();
        let now = self.settings.output_mode;
        let mut items = Vec::new();
        for mode in OutputMode::ALL {
            // Telegram 的两种单独一组，通用 GIF 也单独一组
            if matches!(mode, OutputMode::Wechat | OutputMode::Gif) {
                items.push(line());
            }
            let platform = platforms.row_data(mode as usize).unwrap_or_default();
            let entry = item(Action::Platform(mode), platform.icon, mode.name(), "");
            items.push(Item { tint: platform.color, hint: mode.size_label(), checked: mode == now, ..entry });
        }
        self.show_menu(items, x, y);
    }

    fn run(&mut self, action: Action) {
        let ids = self.selected_ids();
        match action {
            Action::None => {}
            Action::AddFiles => self.pick_files(),
            Action::AddFolder => self.pick_folder(),
            Action::AddLinks => self.open_links(),
            Action::Paste => self.paste(),
            Action::Edit => self.edit_current(),
            Action::Emoji => self.open_emoji(),
            Action::Ai => self.start_ai(ids),
            Action::ConvertSelected => self.start_batch(Some(ids)),
            Action::Duplicate => self.duplicate(),
            Action::Mosaic => self.open_mosaic(),
            Action::ShowSource => {
                if let Some(t) = self.current_task() {
                    platform::reveal(t.input_path.as_ref());
                }
            }
            Action::Relink => {
                if let Some(id) = self.select.current.clone() {
                    self.relink(&id);
                }
            }
            Action::SelectAll => self.select_all(),
            Action::Invert => self.invert_selection(),
            Action::Remove => self.remove(&ids),
            Action::ExportSources => self.export(false),
            Action::ExportTrimmed => self.export(true),
            Action::OpenOutput => self.open_output(),
            Action::Site => platform::open_url(SITE_URL),
            Action::Log => self.open_layer(Layer::Log),
            Action::Platform(mode) => self.set(|s| s.output_mode = mode),
            Action::Clear => {
                let all: Vec<String> = self.doc.tasks().iter().map(|t| t.id.clone()).collect();
                self.remove(&all);
            }
        }
    }

    /// 上次的输出还在就定位到它，否则打开输出文件夹
    pub fn open_output(&mut self) {
        match &self.last_output {
            Some(place) if place.exists() => platform::reveal(place),
            _ => {
                let dir = self.settings.effective_output_dir();
                let _ = std::fs::create_dir_all(&dir);
                platform::open_path(&dir);
            }
        }
    }

    /// 在原位置后面各加一份，方便从同一段素材做出不同的贴纸
    pub fn duplicate(&mut self) {
        let ids = self.selected_ids();
        let mut copies = Vec::new();
        let done = self.doc.edit(tr!("复制贴纸"), None, |tasks| {
            for id in &ids {
                let Some(i) = tasks.iter().position(|t| t.id == *id) else { continue };
                let copy = StickerTask { id: StickerTask::new_id(), clip_id: String::new(), ..(*tasks[i]).clone() };
                copies.push(copy.id.clone());
                tasks.insert(i + 1, Arc::new(copy));
            }
        });
        if done {
            self.select.set(copies);
            self.grid.animate();
            self.changed();
        }
    }
}

pub fn connect(ui: &AppWindow) {
    ui.global::<Menu>().on_pick(|i| {
        with(move |a| {
            if let Some(&action) = a.menu.get(i as usize) {
                a.run(action);
            }
        })
    });
    let m = ui.global::<Main>();
    m.on_add_menu(|x, y| with(move |a| a.add_menu(x, y)));
    m.on_more_menu(|x, y| with(move |a| a.more_menu(x, y)));
    m.on_platform_menu(|x, y| with(move |a| a.platform_menu(x, y)));
}
