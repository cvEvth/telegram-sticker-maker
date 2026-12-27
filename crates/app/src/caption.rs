//! 把贴纸上的文字画成图片：parley 排版（缺字时自动换用系统里有这个字的字体），Skia 上色。
//! 彩色 emoji 也能写。

use std::sync::LazyLock;

use parking_lot::Mutex;
use parley::fontique::{Collection, GenericFamily, Synthesis};
use parley::style::{FontFamily, FontFamilyName, FontWeight, OverflowWrap, StyleProperty};
use parley::{Alignment, AlignmentOptions, FontContext, FontData, LayoutContext, PositionedLayoutItem};
use skia_safe as sk;
use tsm_core::look::Caption;
use tsm_media::stills::Picture;

/// 没选字体时用的
const DEFAULT_FONT: &str = "Microsoft YaHei";

struct Fonts {
    fonts: FontContext,
    layouts: LayoutContext<()>,
}

// 列出系统字体要几十毫秒，整个程序共用一份
static FONTS: LazyLock<Mutex<Fonts>> = LazyLock::new(|| Mutex::new(Fonts { fonts: FontContext::new(), layouts: LayoutContext::new() }));

/// 字高 `px`、最宽 `width` 像素；写不出来时返回 None
pub fn paint(caption: &Caption, px: f32, width: f32) -> Option<Picture> {
    let text = caption.text.trim();
    if text.is_empty() || px < 1.0 {
        return None;
    }
    let mut shared = FONTS.lock();
    let Fonts { fonts, layouts } = &mut *shared;
    let mut builder = layouts.ranged_builder(fonts, text, 1.0, false);
    let first = if caption.font.is_empty() { DEFAULT_FONT } else { &caption.font };
    let family = [
        FontFamilyName::named(first),
        FontFamilyName::named(DEFAULT_FONT),
        FontFamilyName::Generic(GenericFamily::SansSerif),
        FontFamilyName::Generic(GenericFamily::Emoji),
    ];
    builder.push_default(StyleProperty::FontFamily(FontFamily::List(family.as_slice().into())));
    builder.push_default(StyleProperty::FontSize(px));
    builder.push_default(StyleProperty::FontWeight(FontWeight::BOLD));
    builder.push_default(StyleProperty::OverflowWrap(OverflowWrap::Anywhere));
    let mut layout = builder.build(text);
    layout.break_all_lines(Some(width.max(px)));
    layout.align(Alignment::Center, AlignmentOptions::default());
    drop(shared);

    // 手写体的笔画会伸出字框，四周多留些
    let pad = (px * 0.5).ceil();
    let (w, h) = ((layout.full_width().max(width) + 2.0 * pad).ceil() as i32, (layout.height() + 2.0 * pad).ceil() as i32);
    let mut surface = sk::surfaces::raster_n32_premul((w, h))?;
    let [r, g, b] = caption.color;
    let mut brush = sk::Paint::default();
    brush.set_anti_alias(true).set_color(sk::Color::from_rgb(r, g, b));
    let faces = sk::FontMgr::new();
    for line in layout.lines() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(run) = item else { continue };
            let Some(face) = typeface(&faces, run.run().font(), &run.run().synthesis()) else { continue };
            let mut font = sk::Font::from_typeface(face, run.run().font_size());
            font.set_subpixel(true).set_edging(sk::font::Edging::AntiAlias);
            let (ids, at): (Vec<sk::GlyphId>, Vec<sk::Point>) =
                run.positioned_glyphs().map(|g| (g.id as sk::GlyphId, sk::Point::new(g.x + pad, g.y + pad))).unzip();
            surface.canvas().draw_glyphs_at(&ids, sk::canvas::GlyphPositions::Points(&at), sk::Point::default(), &font, &brush);
        }
    }
    let info = sk::ImageInfo::new((w, h), sk::ColorType::RGBA8888, sk::AlphaType::Unpremul, None);
    let mut rgba = vec![0; (w * h * 4) as usize];
    surface.read_pixels(&info, &mut rgba, w as usize * 4, (0, 0)).then_some(Picture { width: w as u32, height: h as u32, rgba })
}

fn typeface(faces: &sk::FontMgr, font: &FontData, wanted: &Synthesis) -> Option<sk::Typeface> {
    let index = (font.index > 0).then_some(font.index);
    let face = faces.new_from_data(sk::Data::new_with_owner(font.data.clone()), index)?;
    let axes = wanted.variation_settings();
    if axes.is_empty() {
        return Some(face);
    }
    // 粗细可变的字体：按排版时选定的粗细来画
    let at: Vec<_> = axes
        .iter()
        .map(|(tag, value)| sk::font_arguments::variation_position::Coordinate {
            axis: sk::FourByteTag::new(u32::from_be_bytes(tag.to_be_bytes())),
            value: *value,
        })
        .collect();
    let position = sk::font_arguments::VariationPosition { coordinates: &at };
    face.clone_with_arguments(&sk::FontArguments::new().set_variation_design_position(position)).or(Some(face))
}

fn known(fonts: &mut Collection, name: &str) -> bool {
    fonts.family_id(name).is_some()
}

/// 系统里装了的字体，中文名的排在前面
pub fn font_names() -> Vec<String> {
    let mut shared = FONTS.lock();
    let fonts = &mut shared.fonts.collection;
    let mut names = crate::platform::font_families();
    if names.is_empty() {
        names = fonts.family_names().map(str::to_owned).collect();
    }
    names.retain(|n| known(fonts, n));
    names.sort_by_key(|n| (n.is_ascii(), n.to_lowercase()));
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_text_in_the_asked_color() {
        let c = Caption { text: "晚安 ok😴".into(), color: [255, 0, 0], ..Default::default() };
        let p = paint(&c, 40.0, 400.0).unwrap();
        let pixels = p.rgba.as_chunks::<4>().0;
        let solid = pixels.iter().filter(|p| p[3] == 255).count();
        assert!(solid > 500, "{solid}");
        assert!(pixels.contains(&[255, 0, 0, 255]));
        // emoji 用自己的颜色
        assert!(pixels.iter().any(|p| p[3] == 255 && p[1] > 120), "没有画出彩色 emoji");
        assert!(paint(&Caption { text: "  ".into(), ..c }, 40.0, 400.0).is_none());
    }

    #[test]
    fn long_text_wraps() {
        let c = Caption { text: "这是一句很长很长需要换行的话".into(), ..Default::default() };
        let (one, two) = (paint(&c, 20.0, 1000.0).unwrap(), paint(&c, 20.0, 100.0).unwrap());
        assert!(two.height > one.height * 2 && two.width < 130, "{} {} {}", one.height, two.height, two.width);
    }

    #[test]
    fn lists_installed_fonts() {
        let names = font_names();
        assert!(names.len() > 5 && names.iter().all(|n| !n.starts_with('@')));
    }
}
