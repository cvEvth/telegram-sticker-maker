//! 外观：白边、阴影、文字。改动对选中的每一张都生效；剪辑页里选中的就是当前片段。

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use tsm_core::look::{CAPTION_SIZES, Caption, OUTLINES};
use tsm_core::model::{Size, StickerTask};
use tsm_core::mosaic;
use tsm_core::tr;
use tsm_media::decor::caption_image;
use tsm_media::render::preview_sizes;

use crate::app::{App, post, spawn, with};
use crate::caption;
use crate::grid::to_image;
use crate::*;

const COLORS: [[u8; 3]; 8] =
    [[255, 255, 255], [24, 22, 26], [255, 217, 61], [255, 140, 66], [255, 82, 96], [255, 128, 186], [150, 120, 255], [64, 156, 255]];
/// 上、中、下
const PLACES: [f64; 3] = [0.12, 0.5, 0.88];

#[derive(Default)]
pub struct Captions {
    /// 上次用的样式，给下一张写字时接着用
    style: Caption,
    fonts: Option<Vec<String>>,
    query: String,
}

/// 剪辑画面上那段文字：画好的图片只在内容或大小变了时重画，拖动时不用
#[derive(Default)]
pub struct Overlay {
    drawn: Option<(Caption, Size, Size)>,
    drag: Option<(f64, f64)>,
}

/// 每一张都一样时给出这个值
pub fn common<T: PartialEq>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.all(|v| v == first).then_some(first)
}

/// 最接近的一档
fn outline_step(px: i32) -> i32 {
    (0..OUTLINES.len()).min_by_key(|i| (OUTLINES[*i] - px).abs()).unwrap_or(0) as i32
}

pub fn index_of<T: PartialEq>(all: &[T], one: Option<T>) -> i32 {
    one.and_then(|v| all.iter().position(|a| *a == v)).map_or(-1, |i| i as i32)
}

fn place_step(c: &Caption) -> i32 {
    if c.x == 0.5 { index_of(&PLACES, Some(c.y)) } else { -1 }
}

fn find_fonts(all: &[String], query: &str) -> Vec<String> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return std::iter::once(String::new()).chain(all.iter().cloned()).collect();
    }
    all.iter().filter(|n| n.to_lowercase().contains(&query)).cloned().collect()
}

impl App {
    fn open_look(&mut self) {
        self.ui.global::<Inspector>().set_page(2);
        self.set_side(0);
    }

    pub fn sync_look(&self) {
        let tasks = self.selected_tasks();
        let ui = self.ui.global::<LookView>();
        ui.set_outline(common(tasks.iter().map(|t| outline_step(t.look.outline))).unwrap_or(-1));
        let shadow = common(tasks.iter().map(|t| t.look.shadow));
        ui.set_shadow(shadow == Some(true));
        ui.set_shadow_mixed(shadow.is_none() && !tasks.is_empty());

        let text = common(tasks.iter().map(|t| t.look.caption.as_ref().map_or("", |c| c.text.as_str())));
        ui.set_text_mixed(text.is_none() && !tasks.is_empty());
        ui.set_text(text.unwrap_or_default().into());
        let written: Vec<&Caption> = tasks.iter().filter_map(|t| t.look.caption.as_ref()).collect();
        ui.set_has_text(!written.is_empty());
        let Some(first) = written.first() else { return };
        let font = common(written.iter().map(|c| c.font.as_str()));
        ui.set_font_mixed(font.is_none());
        if ui.get_font() != font.unwrap_or_default() {
            ui.set_font(font.unwrap_or_default().into());
            self.show_fonts();
        }
        let (small, big) = (*CAPTION_SIZES.start(), *CAPTION_SIZES.end());
        ui.set_size(((first.size - small) / (big - small)) as f32);
        ui.set_color(index_of(&COLORS, common(written.iter().map(|c| c.color))));
        ui.set_stroke(common(written.iter().map(|c| c.stroke)).unwrap_or(-1));
        ui.set_place(common(written.iter().map(|c| place_step(c))).unwrap_or(-1));
    }

    /// 改选中的每一张；`group` 相同的连续改动合并成一步撤销
    pub fn restyle(&mut self, label: String, group: Option<&str>, change: impl Fn(&mut StickerTask)) {
        let ids = self.selected_ids();
        if self.doc.update(label, group, &ids, change) {
            self.changed();
        }
    }

    /// 改文字的样式：写了字的才改，没写的不动
    fn restyle_text(&mut self, label: String, group: Option<&str>, change: impl Fn(&mut Caption)) {
        change(&mut self.captions.style);
        self.restyle(label, group, |t| {
            if let Some(c) = &mut t.look.caption {
                change(c);
            }
        });
    }

    fn set_text(&mut self, text: String) {
        let style = self.captions.style.clone();
        self.restyle(tr!("文字"), Some("caption-text"), |t| {
            t.look.caption = (!text.trim().is_empty()).then(|| {
                let old = t.look.caption.clone().unwrap_or_else(|| style.clone());
                Caption { text: text.clone(), ..old }
            });
        });
    }

    fn load_fonts(&mut self) {
        if self.captions.fonts.is_some() {
            return;
        }
        self.ui.global::<LookView>().set_fonts_busy(true);
        spawn("读取字体列表", || {
            let names = caption::font_names();
            post(move |a| {
                a.captions.fonts = Some(names);
                a.show_fonts();
                a.ui.global::<LookView>().set_fonts_busy(false);
            });
        });
    }

    fn show_fonts(&self) {
        let Some(all) = &self.captions.fonts else { return };
        let ui = self.ui.global::<LookView>();
        let names = find_fonts(all, &self.captions.query);
        let used = (!ui.get_font_mixed()).then(|| ui.get_font().to_string());
        ui.set_font_at(index_of(&names, used));
        ui.set_fonts(ModelRc::new(VecModel::from(names.into_iter().map(SharedString::from).collect::<Vec<_>>())));
    }

    // ------------------------------------------------------------ 剪辑画面上的文字

    /// 文字能放的范围（画面连同白边）在原片上的位置：左上角、宽高，原片像素
    fn caption_area(&self, t: &StickerTask) -> [f64; 4] {
        let shown = self.tiling(t).map_or_else(|| StickerTask { mosaic: None, ..t.clone() }, |m| m.whole(t));
        let crop = mosaic::area_of(&shown);
        // 按成品的尺寸算出白边占多宽，再换算回原片像素
        let (content, canvas) = preview_sizes(&shown, Size::new(2048, 2048));
        let edge = f64::from(t.look.margin(canvas.w.max(canvas.h))) * f64::from(crop.w) / f64::from(content.w.max(1));
        [f64::from(crop.x) - edge, f64::from(crop.y) - edge, f64::from(crop.w) + 2.0 * edge, f64::from(crop.h) + 2.0 * edge]
    }

    /// 文字范围在屏幕上有多少像素，以及一个原片像素对应几个屏幕像素
    fn caption_scale(&self, t: &StickerTask) -> (Size, f64) {
        let (canvas, frame) = (self.editor.canvas_size(), t.info.size());
        let k = (f64::from(canvas.w) / f64::from(frame.w.max(1))).min(f64::from(canvas.h) / f64::from(frame.h.max(1)));
        let [_, _, w, h] = self.caption_area(t);
        (Size::new((w * k).round().max(1.0) as i32, (h * k).round().max(1.0) as i32), k)
    }

    pub fn sync_caption(&mut self, t: &StickerTask) {
        let ui = self.ui.global::<Editor>();
        let Some(c) = &t.look.caption else {
            self.editor.overlay.drawn = None;
            ui.set_has_caption(false);
            return;
        };
        let (area, k) = self.caption_scale(t);
        let still = Caption { x: 0.0, y: 0.0, ..c.clone() };
        let ink = match &self.editor.overlay.drawn {
            Some((what, room, ink)) if *what == still && *room == area => *ink,
            _ => {
                let Some(p) = caption_image(c, area) else {
                    ui.set_has_caption(false);
                    return;
                };
                let ink = Size::new(p.width as i32, p.height as i32);
                ui.set_caption(to_image(&p));
                self.editor.overlay.drawn = Some((still, area, ink));
                ink
            }
        };
        let (left, top) = c.place(area, ink);
        let [x, y, w, _] = self.caption_area(t);
        ui.set_caption_x((x + f64::from(left) / k) as f32);
        ui.set_caption_y((y + f64::from(top) / k) as f32);
        ui.set_caption_w((f64::from(ink.w) / k) as f32);
        ui.set_caption_h((f64::from(ink.h) / k) as f32);
        ui.set_caption_middle(if c.x == 0.5 { (x + w / 2.0) as f32 } else { -1.0 });
        ui.set_has_caption(true);
    }

    fn caption_press(&mut self) {
        let Some(t) = self.editing() else { return };
        self.editor.overlay.drag = t.look.caption.as_ref().map(|c| (c.x, c.y));
        self.focus();
    }

    /// 从按下的地方拖了多远，原片像素
    fn caption_move(&mut self, dx: f32, dy: f32) {
        let (Some((x, y)), Some(t)) = (self.editor.overlay.drag, self.editing()) else { return };
        let Some((_, _, ink)) = self.editor.overlay.drawn else { return };
        let (area, _) = self.caption_scale(&t);
        let [_, _, w, h] = self.caption_area(&t);
        let to = (x + f64::from(dx) / w, y + f64::from(dy) / h);
        self.restyle(tr!("移动文字"), Some("caption-move"), |t| {
            if let Some(c) = &mut t.look.caption {
                c.moved_to(to, area, ink);
            }
        });
    }

    fn caption_release(&mut self) {
        self.editor.overlay.drag = None;
        self.doc.end_group();
    }
}

pub fn connect(ui: &AppWindow) {
    let v = ui.global::<LookView>();
    v.set_colors(ModelRc::new(VecModel::from(COLORS.map(|[r, g, b]| slint::Color::from_rgb_u8(r, g, b)).to_vec())));
    v.on_open(|| with(App::open_look));
    v.on_set_outline(|i| {
        with(move |a| {
            let px = OUTLINES[(i as usize).min(OUTLINES.len() - 1)];
            a.restyle(tr!("白边"), None, |t| t.look.outline = px);
        })
    });
    v.on_set_shadow(|on| with(move |a| a.restyle(tr!("阴影"), None, |t| t.look.shadow = on)));

    v.on_set_text(|text| with(move |a| a.set_text(text.to_string())));
    v.on_end_text(|| with(|a| a.doc.end_group()));
    v.on_leave_text(|| with(|a| a.focus()));
    v.on_set_font(|name| with(move |a| a.restyle_text(tr!("字体"), None, |c| c.font = name.to_string())));
    v.on_set_size(|v| {
        with(move |a| {
            let (small, big) = (*CAPTION_SIZES.start(), *CAPTION_SIZES.end());
            let size = ((small + f64::from(v) * (big - small)) * 1000.0).round() / 1000.0;
            a.restyle_text(tr!("文字大小"), Some("caption-size"), |c| c.size = size);
        })
    });
    v.on_end_size(|| {
        with(|a| {
            a.doc.end_group();
            a.focus();
        })
    });
    v.on_set_color(|i| with(move |a| a.restyle_text(tr!("文字颜色"), None, |c| c.color = COLORS[(i as usize).min(COLORS.len() - 1)])));
    v.on_set_stroke(|i| with(move |a| a.restyle_text(tr!("描边"), None, |c| c.stroke = i)));
    v.on_set_place(|i| with(move |a| a.restyle_text(tr!("移动文字"), None, |c| (c.x, c.y) = (0.5, PLACES[(i as usize).min(2)]))));
    v.on_load_fonts(|| with(App::load_fonts));
    v.on_filter_fonts(|query| {
        with(move |a| {
            a.captions.query = query.to_string();
            a.show_fonts();
        })
    });

    let e = ui.global::<Editor>();
    e.on_caption_press(|| with(App::caption_press));
    e.on_caption_move(|x, y| with(move |a| a.caption_move(x, y)));
    e.on_caption_release(|| with(App::caption_release));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fonts_can_be_searched() {
        let all = ["楷体", "Arial", "Arial Black"].map(String::from);
        assert_eq!(find_fonts(&all, " ").len(), 4, "第一项是默认字体");
        assert_eq!(find_fonts(&all, "ARIAL"), ["Arial", "Arial Black"]);
        assert_eq!(index_of(&find_fonts(&all, ""), Some("楷体".into())), 1);
    }

    #[test]
    fn mixed_values_have_no_common_one() {
        assert_eq!((common([1, 1].into_iter()), common([1, 2].into_iter()), common(std::iter::empty::<i32>())), (Some(1), None, None));
    }
}
