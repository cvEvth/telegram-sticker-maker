//! 持久化设置（configDir/settings.json）。首次运行时导入旧版 settings.ini。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use csm_core::spec::{CropAspect, EncodePreset, OutputMode};
use csm_core::tr;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::secrets::SecretStore;

const DEFAULT_AI_URL: &str = "https://api.openai.com/v1";
const DEFAULT_AI_MODEL: &str = "gpt-6-luna";
const JSON_NAME: &str = "settings.json";
const INI_NAME: &str = "settings.ini";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub output_mode: OutputMode,
    pub encode_preset: EncodePreset,
    pub save_beside_source: bool,
    /// 空 = 默认位置，取值用 [`Settings::effective_output_dir`]
    pub output_dir: String,
    pub output_as_zip: bool,
    /// 数据目录的用户选择，空 = 默认位置
    pub data_dir: String,
    /// 上次实际使用的数据目录；空 = 配置目录（0.3 及以前的默认位置）
    pub last_data_dir: String,
    pub small_step: f64,
    pub big_step: f64,
    pub default_crop_aspect: CropAspect,
    /// 0~100
    pub default_crop_radius: i32,
    pub show_timeline_overview: bool,
    pub playback_rate: f64,
    /// 剪辑时放出声音。贴纸没有声音，默认关着
    pub editor_sound: bool,
    pub ai_base_url: String,
    pub ai_model: String,
    /// 自定义的 AI 提示词；空 = 用默认的，以后默认的改进了也会跟着变
    pub ai_prompt: String,
    pub show_done_dialog: bool,
    /// "zh_CN" / "en" / "ru"；空 = 跟随系统
    pub language: String,
    /// "system" / "light" / "dark"
    pub theme: String,
    pub list_view: bool,
    /// 选一个表情就跳到下一张
    pub emoji_advance: bool,
    /// 最近用过的表情，新的在前
    pub recent_emoji: Vec<String>,
    /// 上次的窗口大小（逻辑像素）；0 表示用默认大小
    pub window_size: [u32; 2],
    pub window_maximized: bool,
    /// 启动时检查更新
    pub auto_update_check: bool,
    /// 用户选择跳过的版本，启动时不再提醒
    pub skipped_version: String,
    /// 上次运行的版本，用来在更新后提示一次
    pub last_version: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            output_mode: OutputMode::Sticker,
            encode_preset: EncodePreset::Quality,
            save_beside_source: false,
            output_dir: String::new(),
            output_as_zip: true,
            data_dir: String::new(),
            last_data_dir: String::new(),
            small_step: 0.5,
            big_step: 5.0,
            default_crop_aspect: CropAspect::Square,
            default_crop_radius: 0,
            show_timeline_overview: true,
            playback_rate: 1.0,
            editor_sound: false,
            ai_base_url: DEFAULT_AI_URL.into(),
            ai_model: DEFAULT_AI_MODEL.into(),
            ai_prompt: String::new(),
            show_done_dialog: true,
            language: String::new(),
            theme: "system".into(),
            list_view: false,
            emoji_advance: false,
            recent_emoji: Vec::new(),
            window_size: [0, 0],
            window_maximized: false,
            auto_update_check: true,
            skipped_version: String::new(),
            last_version: String::new(),
        }
    }
}

/// [`Settings::load`] 的结果
#[derive(Debug, Default)]
pub struct Loaded {
    pub settings: Settings,
    /// 需要告诉用户的问题（密钥迁移失败、设置文件损坏等）
    pub notices: Vec<String>,
}

impl Settings {
    /// 读取设置；没有 settings.json 时导入旧版 settings.ini；旧的明文密钥转存到 `secrets`
    pub fn load(config_dir: &Path, secrets: &dyn SecretStore) -> Loaded {
        let mut notices = Vec::new();
        let json_path = config_dir.join(JSON_NAME);
        let ini_path = config_dir.join(INI_NAME);
        let ini = std::fs::read(&ini_path).ok();
        let ini_values = ini.as_deref().map(parse_ini).unwrap_or_default();

        let mut settings = match std::fs::read(&json_path) {
            Ok(data) => Self::from_json(&data).unwrap_or_else(|| {
                let backup = config_dir.join("settings.json.broken");
                let _ = std::fs::rename(&json_path, &backup);
                notices.push(tr!("设置文件无法读取，已备份为 {path}", path = crate::native(&backup)));
                Self::default()
            }),
            // 只有确实不存在才导入旧设置；读取被占用等错误不能覆盖现有文件
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                notices.push(tr!("无法读取设置: {error}", error = e));
                Self::default()
            }
            Err(_) if ini.is_some() => {
                let imported = Self::from_ini(&ini_values);
                if let Err(e) = imported.save(config_dir) {
                    notices.push(e);
                }
                imported
            }
            Err(_) => Self::default(),
        };
        settings.sanitize();

        // 旧版可能还在并行使用，所以每次启动都检查一遍明文密钥
        if let (Some(bytes), Some(key)) = (&ini, ini_values.get("ai/api_key"))
            && let Err(e) = migrate_key(&ini_path, bytes, key, secrets)
        {
            notices.push(tr!("无法将 AI 密钥迁移至系统凭据库，仍保留在旧设置文件中: {error}", error = e));
        }
        Loaded { settings, notices }
    }

    /// 收敛取值范围后原子写入 settings.json
    pub fn save(&self, config_dir: &Path) -> Result<(), String> {
        let mut clean = self.clone();
        clean.sanitize();
        let data = serde_json::to_vec_pretty(&clean).map_err(|e| e.to_string())?;
        crate::atomic_write(&config_dir.join(JSON_NAME), &data).map_err(|e| tr!("无法保存设置: {error}", error = e))
    }

    /// 把数值收进允许范围，AI 接口地址和模型留空时用默认值
    pub fn sanitize(&mut self) {
        if self.ai_base_url.trim().is_empty() {
            self.ai_base_url = DEFAULT_AI_URL.into();
        }
        // 0.4.0 及以前的默认组合：OpenAI 官方地址上没有这个模型，留着也用不了
        let old_default = self.ai_base_url == DEFAULT_AI_URL && self.ai_model == "gemini-3.5-flash-lite";
        if self.ai_model.trim().is_empty() || old_default {
            self.ai_model = DEFAULT_AI_MODEL.into();
        }
        let fix = |v: f64, lo: f64, hi: f64| if v.is_nan() { lo } else { v.clamp(lo, hi) };
        self.small_step = fix(self.small_step, 0.1, 60.0);
        self.big_step = fix(self.big_step, 0.5, 300.0);
        self.playback_rate = fix(self.playback_rate, 0.25, 4.0);
        self.default_crop_radius = self.default_crop_radius.clamp(0, 100);
    }

    /// 输出目录，不分贴纸和表情；导出素材时用
    pub fn output_root(&self) -> PathBuf {
        if self.output_dir.is_empty() { crate::paths::default_output_dir() } else { crate::paths::native(&self.output_dir) }
    }

    /// 转换结果实际放到哪里：默认位置下按用途分文件夹；用户自己选的文件夹原样使用，靠文件名区分
    pub fn effective_output_dir(&self) -> PathBuf {
        let root = self.output_root();
        if self.output_dir.is_empty() { root.join(self.output_mode.folder()) } else { root }
    }

    /// 实际使用的数据目录
    pub fn resolved_data_dir(&self, config_dir: &Path) -> PathBuf {
        crate::paths::resolve_data_dir(&self.data_dir, &crate::paths::default_data_dir(config_dir))
    }

    /// 启动时确定数据目录；默认位置变了就把上次的列表带过去
    pub fn open_data_dir(&mut self, config_dir: &Path) -> PathBuf {
        crate::paths::adopt_old_data_dir(&self.data_dir);
        let dir = self.resolved_data_dir(config_dir);
        if self.data_dir.trim().is_empty() {
            let last = if self.last_data_dir.is_empty() { config_dir.to_path_buf() } else { PathBuf::from(&self.last_data_dir) };
            if let Err(e) = crate::paths::adopt_session(&last, &dir) {
                log::warn!("上次的列表没能带到 {}: {e}", dir.display());
            }
        }
        crate::paths::follow_config_move(&dir, config_dir);
        self.last_data_dir = dir.to_string_lossy().into_owned();
        dir
    }

    // 逐字段叠加到默认值上：某一项写错不至于丢掉全部设置
    fn from_json(data: &[u8]) -> Option<Self> {
        let Ok(Value::Object(file)) = serde_json::from_slice(data) else { return None };
        let Ok(Value::Object(mut merged)) = serde_json::to_value(Self::default()) else { return None };
        for (key, value) in file {
            let Some(previous) = merged.insert(key.clone(), value) else { continue };
            if Self::deserialize(Value::Object(merged.clone())).is_err() {
                merged.insert(key, previous);
            }
        }
        Self::deserialize(Value::Object(merged)).ok()
    }

    fn from_ini(ini: &HashMap<String, String>) -> Self {
        let mut s = Self::default();
        let text = |key: &str| ini.get(key).map(String::as_str);
        // 与 QVariant 的转换一致：读不成数字按 0
        let int = |key: &str| text(key).map(|v| v.trim().parse::<i32>().unwrap_or(0));
        let float = |key: &str| text(key).map(|v| v.trim().parse::<f64>().unwrap_or(0.0));
        let boolean = |key: &str| text(key).map(|v| !(v.is_empty() || v == "0" || v.eq_ignore_ascii_case("false")));

        if int("output/mode") == Some(1) {
            s.output_mode = OutputMode::Emoji;
        }
        let fast = match text("output/encode_preset") {
            Some(v) => v == "fast",
            // 0.1.x 的三个预设合并为两个：动漫 / 实拍 → 高画质，快速保持快速
            None => int("output/preset") == Some(2),
        };
        if fast {
            s.encode_preset = EncodePreset::Fast;
        }
        if let Some(i) = int("editor/default_crop_aspect") {
            s.default_crop_aspect = usize::try_from(i).ok().and_then(|i| CropAspect::ALL.get(i).copied()).unwrap_or_default();
        }
        for (key, field) in [
            ("output/beside_source", &mut s.save_beside_source),
            ("output/as_zip", &mut s.output_as_zip),
            ("editor/show_overview", &mut s.show_timeline_overview),
            ("ui/show_done_dialog", &mut s.show_done_dialog),
        ] {
            if let Some(v) = boolean(key) {
                *field = v;
            }
        }
        for (key, field) in
            [("editor/small_step", &mut s.small_step), ("editor/big_step", &mut s.big_step), ("editor/playback_rate", &mut s.playback_rate)]
        {
            if let Some(v) = float(key) {
                *field = v;
            }
        }
        for (key, field) in [
            ("output/dir", &mut s.output_dir),
            ("data/dir", &mut s.data_dir),
            ("ai/base_url", &mut s.ai_base_url),
            ("ai/model", &mut s.ai_model),
            ("ui/language", &mut s.language),
            ("ui/theme", &mut s.theme),
        ] {
            if let Some(v) = text(key) {
                *field = v.to_owned();
            }
        }
        if let Some(v) = int("editor/default_crop_radius") {
            s.default_crop_radius = v;
        }
        s.sanitize();
        s
    }
}

fn migrate_key(ini_path: &Path, bytes: &[u8], key: &str, secrets: &dyn SecretStore) -> Result<(), String> {
    // 凭据库里已有密钥时不覆盖，旧行只是过期的明文
    if !key.is_empty() && secrets.get()?.is_none() {
        secrets.set(key)?;
        if secrets.get()?.as_deref() != Some(key) {
            return Err(tr!("写入后读取验证失败"));
        }
    }
    crate::atomic_write(ini_path, &remove_ini_key(bytes, "ai/api_key")).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- QSettings INI

/// 一条逻辑行（含续行）与它在文件中的字节范围
fn logical_lines(bytes: &[u8]) -> Vec<(std::ops::Range<usize>, String)> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut text = String::new();
    let mut at = 0;
    while at < bytes.len() {
        let end = bytes[at..].iter().position(|&b| b == b'\n').map_or(bytes.len(), |i| at + i + 1);
        let piece = String::from_utf8_lossy(&bytes[at..end]);
        let piece = piece.trim_end_matches(['\r', '\n']);
        at = end;
        // 行尾奇数个反斜杠表示续行
        let slashes = piece.len() - piece.trim_end_matches('\\').len();
        if slashes % 2 == 1 && at < bytes.len() {
            text.push_str(&piece[..piece.len() - 1]);
            continue;
        }
        text.push_str(piece);
        lines.push((start..end, std::mem::take(&mut text)));
        start = end;
    }
    lines
}

// 键名与组名里的 %XX / %UXXXX；子组分隔符写作 '\'
fn decode_ini_key(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut units = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '%' {
            let (from, len) = if chars.get(i + 1) == Some(&'U') { (i + 2, 4) } else { (i + 1, 2) };
            let hex: String = chars.iter().skip(from).take(len).collect();
            if let (true, Ok(unit)) = (hex.len() == len, u16::from_str_radix(&hex, 16)) {
                units.push(unit);
                i = from + len;
                continue;
            }
        }
        let c = if c == '\\' { '/' } else { c };
        units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
        i += 1;
    }
    String::from_utf16_lossy(&units)
}

// 值的反转义；@Invalid() 返回 None
fn decode_ini_value(raw: &str) -> Option<String> {
    let mut units: Vec<u16> = Vec::new();
    // 引号外的尾部空格要去掉，记录必须保留到哪里
    let mut keep = 0;
    let mut quoted = false;
    let mut chars = raw.trim_start().chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                keep = units.len();
            }
            '\\' => {
                let Some(e) = chars.next() else { break };
                let unit = match e {
                    'a' => 7,
                    'b' => 8,
                    'f' => 12,
                    'n' => 10,
                    'r' => 13,
                    't' => 9,
                    'v' => 11,
                    'x' | '0'..='7' => {
                        let radix = if e == 'x' { 16 } else { 8 };
                        let mut value = e.to_digit(8).unwrap_or(0);
                        while let Some(d) = chars.peek().and_then(|c| c.to_digit(radix)) {
                            value = value.wrapping_mul(radix).wrapping_add(d);
                            chars.next();
                        }
                        value as u16
                    }
                    other => {
                        units.extend_from_slice(other.encode_utf16(&mut [0; 2]));
                        keep = units.len();
                        continue;
                    }
                };
                units.push(unit);
                keep = units.len();
            }
            c => {
                units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
                if quoted || !c.is_whitespace() {
                    keep = units.len();
                }
            }
        }
    }
    units.truncate(keep);
    let text = String::from_utf16_lossy(&units);
    if text == "@Invalid()" {
        return None;
    }
    if let Some(inner) = text.strip_prefix("@ByteArray(").or_else(|| text.strip_prefix("@String(")) {
        return Some(inner.strip_suffix(')').unwrap_or(inner).to_owned());
    }
    Some(if text.starts_with("@@") { text[1..].to_owned() } else { text })
}

// 遍历所有键值行：(字节范围, "组/键", 原始值)
fn ini_entries(bytes: &[u8]) -> Vec<(std::ops::Range<usize>, String, String)> {
    let mut section = String::new();
    let mut entries = Vec::new();
    for (range, line) in logical_lines(bytes) {
        let line = line.trim_start_matches('\u{FEFF}').trim();
        if line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = match name {
                "General" => String::new(),
                "%General" => "General".into(),
                _ => decode_ini_key(name),
            };
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = decode_ini_key(key.trim());
        let full = if section.is_empty() { key } else { format!("{section}/{key}") };
        entries.push((range, full, value.to_owned()));
    }
    entries
}

fn parse_ini(bytes: &[u8]) -> HashMap<String, String> {
    ini_entries(bytes).into_iter().filter_map(|(_, key, value)| Some((key, decode_ini_value(&value)?))).collect()
}

// 删掉指定键的行，其他字节原样保留
fn remove_ini_key(bytes: &[u8], target: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut copied = 0;
    for (range, key, _) in ini_entries(bytes) {
        if key == target {
            out.extend_from_slice(&bytes[copied..range.start]);
            copied = range.end;
        }
    }
    out.extend_from_slice(&bytes[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemoryStore;

    fn write(dir: &Path, name: &str, text: &str) {
        std::fs::write(dir.join(name), text).unwrap();
    }

    #[test]
    fn stickers_and_emoji_are_kept_apart() {
        let sticker = Settings::default();
        let emoji = Settings { output_mode: OutputMode::Emoji, ..Default::default() };
        assert_eq!(sticker.effective_output_dir(), sticker.output_root().join("sticker"));
        assert_eq!(emoji.effective_output_dir(), sticker.output_root().join("emoji"));
        assert_ne!(sticker.output_mode.prefix(), emoji.output_mode.prefix());
        let tmp = tempfile::tempdir().unwrap();
        let chosen = Settings { output_dir: tmp.path().to_string_lossy().into_owned(), ..emoji };
        assert_eq!(chosen.effective_output_dir(), tmp.path());
    }

    #[test]
    fn legacy_encode_preset_migrates() {
        for (legacy, expected) in [(0, EncodePreset::Quality), (1, EncodePreset::Quality), (2, EncodePreset::Fast)] {
            let tmp = tempfile::tempdir().unwrap();
            write(tmp.path(), INI_NAME, &format!("[output]\r\npreset={legacy}\r\n"));
            let secrets = MemoryStore::default();
            assert_eq!(Settings::load(tmp.path(), &secrets).settings.encode_preset, expected);
            assert!(tmp.path().join(JSON_NAME).exists());
            assert_eq!(Settings::load(tmp.path(), &secrets).settings.encode_preset, expected);
        }
        let tmp = tempfile::tempdir().unwrap();
        let secrets = MemoryStore::default();
        let mut fresh = Settings::load(tmp.path(), &secrets).settings;
        assert_eq!(fresh.encode_preset, EncodePreset::Quality);
        fresh.encode_preset = EncodePreset::Fast;
        fresh.language = "ru".into();
        fresh.save(tmp.path()).unwrap();
        let again = Settings::load(tmp.path(), &secrets).settings;
        assert_eq!((again.encode_preset, again.language.as_str()), (EncodePreset::Fast, "ru"));
    }

    const INI: &str = "[General]\r\nextra=1\r\n\r\n[ai]\r\napi_key=\"sk-a;b\"\r\nbase_url=http://localhost:1/v1\r\nmodel=@@m\r\n\r\n[data]\r\ndir=@Invalid()\r\n\r\n[editor]\r\nbig_step=1000\r\nsmall_step=abc\r\ndefault_crop_aspect=2\r\ndefault_crop_radius=40\r\nshow_overview=false\r\nplayback_rate=2\r\n\r\n[output]\r\nas_zip=false\r\nbeside_source=true\r\nmode=1\r\nencode_preset=fast\r\ndir=\"C:\\\\Users\\\\\\x4e2d\\x6587\\\\a, b \"\r\n\r\n[ui]\r\nlanguage=en\r\ntheme=dark\r\nshow_done_dialog=false\r\n";

    #[test]
    fn imports_ini_and_moves_key() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), INI_NAME, INI);
        let secrets = MemoryStore::default();
        let loaded = Settings::load(tmp.path(), &secrets);
        assert!(loaded.notices.is_empty(), "{:?}", loaded.notices);
        let s = loaded.settings;
        assert_eq!(s.output_dir, "C:\\Users\\中文\\a, b ");
        assert_eq!((s.output_mode, s.encode_preset), (OutputMode::Emoji, EncodePreset::Fast));
        assert!(!s.output_as_zip && s.save_beside_source && !s.show_timeline_overview && !s.show_done_dialog);
        assert_eq!((s.big_step, s.small_step, s.playback_rate), (300.0, 0.1, 2.0));
        assert_eq!((s.default_crop_aspect, s.default_crop_radius), (CropAspect::Original, 40));
        assert_eq!((s.ai_base_url.as_str(), s.ai_model.as_str()), ("http://localhost:1/v1", "@m"));
        assert_eq!((s.data_dir.as_str(), s.language.as_str(), s.theme.as_str()), ("", "en", "dark"));
        assert_eq!(secrets.get().unwrap().as_deref(), Some("sk-a;b"));
        let ini = std::fs::read_to_string(tmp.path().join(INI_NAME)).unwrap();
        assert_eq!(ini, INI.replace("api_key=\"sk-a;b\"\r\n", ""));
        let json = std::fs::read_to_string(tmp.path().join(JSON_NAME)).unwrap();
        assert!(!json.contains("sk-a"));
    }

    #[test]
    fn keeps_key_when_store_fails() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), INI_NAME, INI);
        let secrets = MemoryStore::unavailable();
        let loaded = Settings::load(tmp.path(), &secrets);
        assert_eq!(loaded.notices.len(), 1);
        assert_eq!(std::fs::read_to_string(tmp.path().join(INI_NAME)).unwrap(), INI);
        // 下次启动凭据库可用时补迁移
        let secrets = MemoryStore::default();
        assert!(Settings::load(tmp.path(), &secrets).notices.is_empty());
        assert_eq!(secrets.get().unwrap().as_deref(), Some("sk-a;b"));
    }

    #[test]
    fn ai_defaults() {
        let clean = |url: &str, model: &str| {
            let mut s = Settings { ai_base_url: url.into(), ai_model: model.into(), ..Settings::default() };
            s.sanitize();
            (s.ai_base_url, s.ai_model)
        };
        let pair = |url: &str, model: &str| (url.to_owned(), model.to_owned());
        assert_eq!(clean(" ", ""), pair(DEFAULT_AI_URL, "gpt-6-luna"));
        assert_eq!(clean(DEFAULT_AI_URL, "gemini-3.5-flash-lite"), pair(DEFAULT_AI_URL, "gpt-6-luna"));
        // 自己配置过的不动
        assert_eq!(clean("https://x/v1", "gemini-3.5-flash-lite"), pair("https://x/v1", "gemini-3.5-flash-lite"));
        assert_eq!(clean(DEFAULT_AI_URL, "gpt-5"), pair(DEFAULT_AI_URL, "gpt-5"));
    }

    #[test]
    fn bad_json_values_and_files() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), JSON_NAME, r#"{"theme":"dark","small_step":"x","default_crop_radius":500,"unknown":1}"#);
        let s = Settings::load(tmp.path(), &MemoryStore::default()).settings;
        assert_eq!((s.theme.as_str(), s.small_step, s.default_crop_radius), ("dark", 0.5, 100));
        write(tmp.path(), JSON_NAME, "{oops");
        let loaded = Settings::load(tmp.path(), &MemoryStore::default());
        assert_eq!(loaded.settings, Settings::default());
        assert_eq!(loaded.notices.len(), 1);
        assert!(tmp.path().join("settings.json.broken").exists());
    }
}
