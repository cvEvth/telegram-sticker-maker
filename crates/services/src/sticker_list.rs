//! sticker_list.json（本工具的列表）与 stickers.json（转换输出）的读写。
//! 会话文件格式同 sticker_list.json，使用绝对路径，另附可选的 media 字段缓存解析结果。

use std::path::Path;

use serde_json::{Map, Value, json};
use tsm_core::look::{Caption, Look};
use tsm_core::model::{Rect, StickerTask};
use tsm_core::{keywords, tr};

pub const KIND: &str = "sticker_maker_list";
pub const VERSION: i32 = 1;

pub struct WriteOptions<'a> {
    /// session / sources / trimmed
    pub export_mode: &'a str,
    /// ISO 时间；会话不写，便于判断内容是否变化
    pub exported_at: Option<String>,
    /// 附带解析结果，恢复时文件未变就不必重新解析
    pub include_media: bool,
    /// 默认写绝对路径
    pub path_for: Option<&'a dyn Fn(&StickerTask) -> String>,
}

impl Default for WriteOptions<'_> {
    fn default() -> Self {
        Self { export_mode: "session", exported_at: None, include_media: false, path_for: None }
    }
}

// 时间保留到毫秒，避免 1.2000000000000002 这类写法
fn round_ms(seconds: f64) -> f64 {
    (seconds * 1000.0).round() / 1000.0
}

fn media_object(t: &StickerTask) -> Value {
    let m = &t.info;
    let (mtime, size) = crate::mtime_and_size(Path::new(&t.input_path));
    json!({
        "width": m.width, "height": m.height, "duration": m.duration, "fps": m.fps,
        "has_alpha": m.has_alpha, "is_animated": m.is_animated_image,
        "container": m.container, "video_codec": m.video_codec,
        "file_size": size, "mtime": mtime,
    })
}

/// 序列化列表
pub fn write(tasks: &[StickerTask], options: &WriteOptions) -> Vec<u8> {
    let stickers: Vec<Value> = tasks
        .iter()
        .map(|t| {
            let mut o = Map::new();
            let mut put = |key: &str, value: Value| {
                o.insert(key.to_owned(), value);
            };
            let path = match options.path_for {
                Some(f) => f(t),
                None => crate::absolute_slashed(Path::new(&t.input_path)),
            };
            put("input_path", path.into());
            put("file_name", t.info.file_name.clone().into());
            put("is_video", t.info.is_video.into());
            if !t.emoji.is_empty() {
                put("emoji", t.emoji.clone().into());
            }
            if !t.keywords.is_empty() {
                put("keywords", t.keywords.join(", ").into());
            }
            if let Some(s) = t.start_time {
                put("start_time", round_ms(s).into());
            }
            if let Some(e) = t.end_time {
                put("end_time", round_ms(e).into());
            }
            if let Some(c) = t.crop {
                put("crop", json!([c.x, c.y, c.w, c.h]));
            }
            if t.crop_radius > 0.0 {
                put("crop_radius", ((t.crop_radius * 100.0).round() / 100.0).into());
            }
            if t.mirror {
                put("mirror", true.into());
            }
            if t.look.outline > 0 {
                put("outline", t.look.outline.into());
            }
            if t.look.shadow {
                put("shadow", true.into());
            }
            if let Some(c) = &t.look.caption {
                let [r, g, b] = c.color;
                let short = |v: f64| (v * 1000.0).round() / 1000.0;
                put(
                    "caption",
                    json!({
                        "text": c.text, "font": c.font, "size": short(c.size), "color": format!("#{r:02x}{g:02x}{b:02x}"),
                        "stroke": c.stroke, "x": short(c.x), "y": short(c.y),
                    }),
                );
            }
            if let Some((cols, rows)) = t.mosaic {
                put("mosaic", json!([cols, rows]));
            }
            if !t.clip_group_id.is_empty() {
                put("clip_group_id", t.clip_group_id.clone().into());
                put("clip_label", t.clip_label().into());
            }
            if !t.clip_id.is_empty() {
                put("clip_id", t.clip_id.clone().into());
            }
            if options.include_media && t.info.is_valid() {
                put("media", media_object(t));
            }
            Value::Object(o)
        })
        .collect();

    let mut root = json!({"kind": KIND, "version": VERSION, "export_mode": options.export_mode, "stickers": stickers});
    if let Some(at) = &options.exported_at {
        root["exported_at"] = at.clone().into();
    }
    crate::qjson::to_bytes(&root)
}

#[derive(Clone, Debug, Default)]
pub struct Entry {
    /// input_path 为清单里的原始路径（可能是相对路径）；id 为空
    pub task: StickerTask,
    /// 有缓存的解析结果
    pub has_media: bool,
    pub media_file_size: u64,
    /// 毫秒
    pub media_mtime: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    StickerList,
    StickersJson,
}

#[derive(Clone, Debug, Default)]
pub struct ParsedList {
    pub kind: Kind,
    pub entries: Vec<Entry>,
}

// 以下取值规则与 QJsonValue 一致：类型不对时取默认值
fn text(o: &Value, key: &str) -> String {
    o[key].as_str().unwrap_or_default().to_owned()
}

fn int(v: &Value) -> i32 {
    v.as_f64().filter(|d| d.fract() == 0.0 && d.abs() <= f64::from(i32::MAX)).map_or(0, |d| d as i32)
}

fn float(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

fn flag(v: &Value) -> bool {
    v.as_bool().unwrap_or(false)
}

fn file_name_of(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or_default().to_owned()
}

fn read_keywords(v: &Value) -> Vec<String> {
    match v {
        Value::Array(items) => items.iter().filter_map(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect(),
        other => keywords::split(other.as_str().unwrap_or_default()),
    }
}

fn read_crop(v: &Value) -> Option<Rect> {
    let [x, y, w, h] = v.as_array()?.as_slice() else { return None };
    let r = Rect::new(int(x), int(y), int(w), int(h));
    (r.w > 0 && r.h > 0).then_some(r)
}

fn read_mosaic(v: &Value) -> Option<(i32, i32)> {
    let [cols, rows] = v.as_array()?.as_slice() else { return None };
    let (cols, rows) = (int(cols), int(rows));
    (cols > 0 && rows > 0).then_some((cols, rows))
}

fn read_caption(v: &Value) -> Option<Caption> {
    if !v.is_object() {
        return None;
    }
    let base = Caption::default();
    let number = |key: &str, default: f64| v[key].as_f64().unwrap_or(default);
    let hex = v["color"].as_str().and_then(|c| u32::from_str_radix(c.strip_prefix('#')?, 16).ok());
    Some(Caption {
        text: text(v, "text"),
        font: text(v, "font"),
        size: number("size", base.size),
        color: hex.map_or(base.color, |c| [(c >> 16) as u8, (c >> 8) as u8, c as u8]),
        stroke: number("stroke", f64::from(base.stroke)) as i32,
        x: number("x", base.x),
        y: number("y", base.y),
    })
}

fn read_media(media: &Value, e: &mut Entry) {
    let m = &mut e.task.info;
    m.width = int(&media["width"]);
    m.height = int(&media["height"]);
    m.duration = float(&media["duration"]);
    m.fps = float(&media["fps"]);
    m.has_alpha = flag(&media["has_alpha"]);
    m.is_animated_image = flag(&media["is_animated"]);
    m.container = text(media, "container");
    m.video_codec = text(media, "video_codec");
    e.media_file_size = float(&media["file_size"]) as u64;
    e.media_mtime = float(&media["mtime"]) as i64;
    // 原文件不在时大小记为 0，尺寸时长仍然有效
    e.has_media = e.task.info.width > 0 && e.task.info.height > 0;
}

/// 解析 sticker_list.json 或 stickers.json
pub fn parse(json: &[u8]) -> Result<ParsedList, String> {
    let invalid = || tr!("列表文件格式无效");
    let json = json.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(json);
    let root: Value = serde_json::from_slice(json).map_err(|_| invalid())?;
    let stickers = root.get("stickers").and_then(Value::as_array).ok_or_else(invalid)?;
    let kind = if root["kind"] == KIND { Kind::StickerList } else { Kind::StickersJson };
    let path_key = if kind == Kind::StickerList { "input_path" } else { "file" };

    let entries = stickers
        .iter()
        .filter_map(|o| {
            let mut e = Entry::default();
            let t = &mut e.task;
            t.input_path = text(o, path_key);
            if t.input_path.is_empty() {
                return None;
            }
            t.emoji = text(o, "emoji");
            t.keywords = read_keywords(&o["keywords"]);
            t.crop_radius = float(&o["crop_radius"]).clamp(0.0, 1.0);
            // 转换输出的 stickers.json 只还原 文件、Emoji、关键词、圆角
            if kind == Kind::StickersJson {
                t.info.file_name = file_name_of(&t.input_path);
                return Some(e);
            }
            t.info.file_name = o["file_name"].as_str().map(str::to_owned).unwrap_or_else(|| file_name_of(&t.input_path));
            t.info.is_video = flag(&o["is_video"]);
            t.start_time = o.get("start_time").map(float);
            t.end_time = o.get("end_time").map(float);
            t.crop = read_crop(&o["crop"]);
            t.mirror = flag(&o["mirror"]);
            t.look = Look { outline: int(&o["outline"]), shadow: flag(&o["shadow"]), caption: read_caption(&o["caption"]) }.sane();
            t.mosaic = read_mosaic(&o["mosaic"]);
            t.clip_group_id = text(o, "clip_group_id");
            t.clip_id = text(o, "clip_id");
            if o["media"].is_object() {
                read_media(&o["media"], &mut e);
            }
            Some(e)
        })
        .collect();
    Ok(ParsedList { kind, entries })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut video = StickerTask { input_path: "C:/media/clip.mp4".into(), ..Default::default() };
        video.info.file_name = "clip.mp4".into();
        video.info.is_video = true;
        video.info.width = 1920;
        video.info.height = 1080;
        video.emoji = "😂".into();
        video.keywords = vec!["哈哈".into(), "笑死".into()];
        video.start_time = Some(1.2);
        video.end_time = Some(3.7);
        video.crop = Some(Rect::new(100, 0, 512, 512));
        video.crop_radius = 0.3;
        video.mirror = true;
        let caption =
            Caption { text: "晚安\n\"zzz\"".into(), font: "楷体".into(), size: 0.2, color: [255, 217, 61], stroke: 2, x: 0.25, y: 0.1 };
        video.look = Look { outline: 10, shadow: true, caption: Some(caption) };
        video.mosaic = Some((6, 4));
        video.clip_group_id = "clipgrp-3".into();
        video.clip_id = "clip-1700000000000".into();
        let mut still = StickerTask { input_path: "C:/media/a.png".into(), ..Default::default() };
        still.info.file_name = "a.png".into();

        let path_for = |t: &StickerTask| format!("sources/{}", t.info.file_name);
        let options = WriteOptions {
            export_mode: "sources",
            exported_at: Some("2026-10-17T14:30:00".into()),
            path_for: Some(&path_for),
            ..Default::default()
        };
        let data = write(&[video.clone(), still], &options);

        let root: Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(root["kind"], "sticker_maker_list");
        assert_eq!(root["version"], 1);
        assert_eq!(root["export_mode"], "sources");
        assert_eq!(root["exported_at"], "2026-10-17T14:30:00");
        let first = &root["stickers"][0];
        assert_eq!(first["input_path"], "sources/clip.mp4");
        assert_eq!(first["keywords"], "哈哈, 笑死");
        assert_eq!(first["crop"], json!([100, 0, 512, 512]));
        assert_eq!(first["clip_label"], "[1.200s - 3.700s]");
        for key in [
            "emoji",
            "keywords",
            "start_time",
            "crop",
            "crop_radius",
            "mirror",
            "outline",
            "shadow",
            "caption",
            "mosaic",
            "clip_group_id",
            "media",
        ] {
            assert!(root["stickers"][1].get(key).is_none(), "{key}");
        }

        let parsed = parse(&data).unwrap();
        assert_eq!(parsed.kind, Kind::StickerList);
        assert_eq!(parsed.entries.len(), 2);
        let t = &parsed.entries[0].task;
        assert_eq!(t.input_path, "sources/clip.mp4");
        assert_eq!((&t.emoji, &t.keywords), (&video.emoji, &video.keywords));
        assert_eq!((t.start_time, t.end_time), (Some(1.2), Some(3.7)));
        assert_eq!((t.crop, t.crop_radius, t.mirror, &t.look), (video.crop, 0.3, true, &video.look));
        assert_eq!(t.mosaic, Some((6, 4)));
        assert_eq!((&t.clip_group_id, &t.clip_id), (&video.clip_group_id, &video.clip_id));
        assert!(parsed.entries[1].task.start_time.is_none());
    }

    // 旧版写出的会话文件逐字节一致
    #[test]
    fn session_bytes_match_qt() {
        let mut t = StickerTask { input_path: "C:/不存在/a.mp4".into(), ..Default::default() };
        t.info.file_name = "a.mp4".into();
        t.info.is_video = true;
        (t.info.width, t.info.height, t.info.duration, t.info.fps) = (320, 240, 4.0, 29.97);
        t.start_time = Some(0.0);
        t.end_time = Some(4.0);
        let data = write(&[t], &WriteOptions { include_media: true, ..Default::default() });
        // 非 Windows 下该路径是相对路径，跳过路径行的比较
        let expected = "{\n    \"export_mode\": \"session\",\n    \"kind\": \"sticker_maker_list\",\n    \"stickers\": [\n        {\n            \"end_time\": 4,\n            \"file_name\": \"a.mp4\",\n            \"input_path\": \"C:/不存在/a.mp4\",\n            \"is_video\": true,\n            \"media\": {\n                \"container\": \"\",\n                \"duration\": 4,\n                \"file_size\": 0,\n                \"fps\": 29.97,\n                \"has_alpha\": false,\n                \"height\": 240,\n                \"is_animated\": false,\n                \"mtime\": 0,\n                \"video_codec\": \"\",\n                \"width\": 320\n            },\n            \"start_time\": 0\n        }\n    ],\n    \"version\": 1\n}\n";
        if cfg!(windows) {
            assert_eq!(String::from_utf8(data).unwrap(), expected);
        }
    }

    #[test]
    fn parses_output_json_and_rejects_garbage() {
        let out = r#"{"stickers":[{"file":"001_😂.webm","emoji":"😂","keywords":["哈哈","笑死"],"crop_radius":0.3,"shape":"圆角 30%","proxy":"p"}]}"#;
        let parsed = parse(out.as_bytes()).unwrap();
        assert_eq!(parsed.kind, Kind::StickersJson);
        let t = &parsed.entries[0].task;
        assert_eq!(t.input_path, "001_😂.webm");
        assert_eq!(t.keywords, ["哈哈", "笑死"]);
        assert_eq!(t.crop_radius, 0.3);

        for bad in ["not json", "[]", r#"{"kind":"x"}"#, r#"{"nope": 1}"#] {
            assert_eq!(parse(bad.as_bytes()).unwrap_err(), "列表文件格式无效");
        }
    }
}
