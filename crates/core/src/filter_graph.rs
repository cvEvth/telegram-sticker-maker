//! FFmpeg 滤镜链拼装与圆角遮罩。
//!
//! 处理顺序：镜像 → 裁切 → Lanczos 缩放 → 预设滤镜 → 帧率 → 圆角透明遮罩，
//! 自定义表情再透明填充到画布中央。输入 `[0:v]` 为素材，`[1:v]` 为圆角遮罩（灰度图）；输出标签 `[out]`。

use crate::crop_math;
use crate::format::{fixed, trim_zeros};
use crate::model::{Rect, Size};
use crate::spec::EncodePreset;

/// 只列带 Alpha 的格式：YUVA 透明视频原样通过，调色板 / 灰度透明图转成 RGBA 系
const ALPHA_FORMATS: &str = "format=pix_fmts=yuva420p|yuva422p|yuva444p|gbrap|rgba|bgra|argb|abgr|ya8";

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Spec {
    pub mirror: bool,
    /// 已偶数对齐（镜像后的画面坐标）
    pub crop: Option<Rect>,
    /// 缩放后的画面尺寸
    pub scale: Size,
    pub preset: EncodePreset,
    /// 0 = 不调整帧率（静态图）
    pub fps: f64,
    /// 是否有 `[1:v]` 圆角遮罩输入
    pub round_mask: bool,
    /// 素材本身带透明
    pub source_alpha: bool,
    /// 视频输出保留透明通道
    pub alpha_output: bool,
    /// 与 `scale` 不同时四周透明填充
    pub canvas: Size,
    /// 静态图输出 RGBA，否则输出 BT.709 TV range 的 YUV 4:2:0
    pub rgba_output: bool,
}

/// 裁切框 x、y、宽、高向下取偶数，并收进画面内（最小 16px）
pub fn even_crop(crop: Rect, frame: Size) -> Rect {
    crop_math::even_aligned(crop.into(), frame)
}

/// 预设滤镜：高画质轻度降噪 / 快速不加滤镜（空串）
pub fn preset_filter(preset: EncodePreset) -> &'static str {
    match preset {
        // hqdn3d 是 GPL 滤镜（LGPL 版 FFmpeg 没有），atadenoise 可保留透明通道
        EncodePreset::Quality => "atadenoise=0a=0.02:0b=0.04:1a=0.02:1b=0.04:2a=0.02:2b=0.04:s=5",
        EncodePreset::Fast => "",
    }
}

/// 圆角遮罩（w×h 的 8 位灰度）：圆角半径 = 短边一半 × radius；255 = 保留，0 = 透明
pub fn round_mask(size: Size, radius: f64) -> Vec<u8> {
    round_mask_part(size, radius, Rect::new(0, 0, size.w, size.h))
}

/// 整个 `size` 的圆角遮罩里 `part` 这一块
pub fn round_mask_part(size: Size, radius: f64, part: Rect) -> Vec<u8> {
    if !size.is_valid() || !part.size().is_valid() {
        return Vec::new();
    }
    let (half_w, half_h) = (f64::from(size.w) / 2.0, f64::from(size.h) / 2.0);
    let r = half_w.min(half_h) * radius.clamp(0.0, 1.0);
    let mut mask = Vec::with_capacity(part.w as usize * part.h as usize);
    for y in part.y..part.y + part.h {
        let qy = (f64::from(y) + 0.5 - half_h).abs() - (half_h - r);
        for x in part.x..part.x + part.w {
            let qx = (f64::from(x) + 0.5 - half_w).abs() - (half_w - r);
            // 像素中心到圆角矩形的有符号距离，换算成覆盖率实现抗锯齿
            let distance = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r;
            mask.push(((0.5 - distance).clamp(0.0, 1.0) * 255.0).round() as u8);
        }
    }
    mask
}

/// 拼出 `-filter_complex` 的内容
pub fn build(spec: &Spec) -> String {
    let mut chain: Vec<String> = Vec::new();
    // 素材带透明时先锁定到带 Alpha 的像素格式。调色板 PNG（pal8 + tRNS）在 FFmpeg 里不算带透明的格式，
    // 缩放到 atadenoise 之间会被协商成 gbrp，透明区域就露出调色板里的底色
    if spec.source_alpha {
        chain.push(ALPHA_FORMATS.into());
    }
    if spec.mirror {
        chain.push("hflip".into());
    }
    if let Some(c) = spec.crop {
        chain.push(format!("crop={}:{}:{}:{}", c.w, c.h, c.x, c.y));
    }
    let Size { w, h } = spec.scale;
    chain.push(format!("scale={w}:{h}:flags=lanczos+accurate_rnd+full_chroma_int+full_chroma_inp"));
    let preset = preset_filter(spec.preset);
    if !preset.is_empty() {
        chain.push(preset.into());
    }
    if spec.fps > 0.0 {
        chain.push(format!("fps={}", trim_zeros(fixed(spec.fps, 3))));
    }
    if spec.rgba_output {
        chain.push("format=rgba".into());
    } else {
        // 色彩统一 BT.709、TV range
        chain.push("scale=out_color_matrix=bt709:out_range=tv:flags=accurate_rnd+full_chroma_int".into());
        chain.push(if spec.alpha_output { "format=yuva420p" } else { "format=yuv420p" }.into());
    }

    let mut current = "[base]";
    let mut graph = vec![format!("[0:v]{}{current}", chain.join(","))];

    if spec.round_mask {
        graph.push(format!("[1:v]format=gray,scale={w}:{h}:flags=bicubic[mask]"));
        if spec.source_alpha {
            // 素材自带透明：把原透明通道与圆角遮罩相乘，避免覆盖原有透明区域
            graph.push(format!("{current}split[rgb][src]"));
            graph.push("[src]alphaextract[srca]".into());
            graph.push("[srca][mask]blend=all_mode=multiply[alpha]".into());
            graph.push("[rgb][alpha]alphamerge[shaped]".into());
        } else {
            graph.push(format!("{current}[mask]alphamerge[shaped]"));
        }
        current = "[shaped]";
    }

    if spec.canvas.is_valid() && spec.canvas != spec.scale {
        let Size { w, h } = spec.canvas;
        graph.push(format!("{current}pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black@0[padded]"));
        current = "[padded]";
    }
    graph.push(format!("{current}null[out]"));
    graph.join(";")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn even_crop_cases() {
        let frame = Size::new(1920, 1080);
        assert_eq!(even_crop(Rect::new(101, 3, 513, 511), frame), Rect::new(100, 2, 512, 510));
        assert_eq!(even_crop(Rect::new(1800, 1000, 512, 512), frame), Rect::new(1408, 568, 512, 512));
        assert_eq!(even_crop(Rect::new(0, 0, 4, 4), frame), Rect::new(0, 0, 16, 16));
    }

    #[test]
    fn filter_graph_order() {
        let s = Spec {
            mirror: true,
            crop: Some(Rect::new(100, 0, 512, 512)),
            scale: Size::new(512, 512),
            canvas: Size::new(512, 512),
            fps: 24.0,
            round_mask: true,
            alpha_output: true,
            ..Default::default()
        };
        let g = build(&s);
        let at = |needle: &str| g.find(needle).unwrap_or_else(|| panic!("缺少 {needle}：{g}"));
        let order =
            [at("hflip"), at("crop=512:512:100:0"), at("scale=512:512:flags=lanczos"), at("atadenoise"), at("fps=24"), at("alphamerge")];
        assert!(order.is_sorted(), "{g}");
        assert!(g.contains("out_color_matrix=bt709:out_range=tv"));
        assert!(g.contains("format=yuva420p"));
        assert!(!g.contains("blend"));
        assert!(g.ends_with("[out]"));
    }

    #[test]
    fn filter_graph_source_alpha_and_pad() {
        let s = Spec {
            scale: Size::new(100, 56),
            canvas: Size::new(100, 100),
            preset: EncodePreset::Fast,
            round_mask: true,
            source_alpha: true,
            alpha_output: true,
            ..Default::default()
        };
        let g = build(&s);
        assert!(g.contains("blend=all_mode=multiply"));
        assert!(g.contains("pad=100:100:(ow-iw)/2:(oh-ih)/2:color=black@0"));
        assert!(!g.contains("unsharp"));
        assert!(!g.contains("atadenoise"));
    }

    // 调色板 PNG 的透明：带透明的素材先锁定 Alpha 格式，再做镜像 / 缩放 / 降噪
    #[test]
    fn filter_graph_keeps_source_alpha_format() {
        let mut s = Spec {
            mirror: true,
            scale: Size::new(512, 443),
            canvas: Size::new(512, 443),
            source_alpha: true,
            alpha_output: true,
            rgba_output: true,
            ..Default::default()
        };
        let g = build(&s);
        assert!(g.starts_with("[0:v]format=pix_fmts="));
        assert!(g.find("format=pix_fmts=") < g.find("hflip"));
        assert!(g.contains("yuva420p|"));
        assert!(g.contains("|rgba|"));

        s.source_alpha = false;
        assert!(!build(&s).contains("pix_fmts"));
    }

    #[test]
    fn round_mask_shapes() {
        let size = Size::new(64, 32);
        assert!(round_mask(size, 0.0).iter().all(|&v| v == 255));
        let pill = round_mask(size, 1.0);
        assert_eq!(pill.len(), 64 * 32);
        let px = |x: usize, y: usize| pill[y * 64 + x];
        assert_eq!((px(0, 0), px(63, 31), px(32, 0), px(32, 16)), (0, 0, 255, 255));
        assert!(pill.iter().any(|&v| v > 0 && v < 255), "边缘应有过渡灰度");
        // 左右、上下对称
        assert!((0..32).all(|y| (0..64).all(|x| px(x, y) == px(63 - x, y) && px(x, y) == px(x, 31 - y))));
    }

    #[test]
    fn mask_parts_join_into_the_whole() {
        let size = Size::new(30, 20);
        let whole = round_mask(size, 0.8);
        for (x, y) in [(0, 0), (10, 0), (20, 10)] {
            let part = round_mask_part(size, 0.8, Rect::new(x, y, 10, 10));
            for (i, v) in part.iter().enumerate() {
                assert_eq!(*v, whole[(y as usize + i / 10) * 30 + x as usize + i % 10]);
            }
        }
    }
}
