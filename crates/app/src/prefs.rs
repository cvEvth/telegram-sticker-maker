//! 设置页。改动立即生效并保存。

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use tsm_core::ai_emoji::{default_prompt, filter_models};
use tsm_core::crop_math::aspect_label;
use tsm_core::format::{format_bytes, parse_timecode};
use tsm_core::spec::{CropAspect, EncodePreset, Priority};
use tsm_core::tr;
use tsm_services::ai::{AiConfig, list_models, validate};
use tsm_services::paths;

use crate::app::{App, post, spawn, with};
use crate::*;

const LANGUAGES: [(&str, &str); 4] = [("", ""), ("zh_CN", "简体中文"), ("en", "English"), ("ru", "Русский")];
const THEMES: [&str; 3] = ["system", "light", "dark"];
/// 数据目录里存放粘贴图片的文件夹
pub const PASTED_DIR: &str = "pasted";
/// 数据目录里存放从链接下载的素材的文件夹
pub const LINKS_DIR: &str = "links";
/// 数据目录里存放 yt-dlp 的文件夹
pub const TOOLS_DIR: &str = "tools";

/// 接口提供的模型；地址或密钥变了才重新获取
#[derive(Default)]
pub struct ModelList {
    /// 正在获取或已经取到的那一份用的地址和密钥
    source: Option<(String, String)>,
    names: Vec<String>,
    query: String,
}

fn number(v: f64) -> SharedString {
    format!("{v}").into()
}

impl App {
    pub fn open_settings(&mut self, tab: i32) {
        self.ui.global::<Prefs>().set_tab(tab);
        self.open_layer(Layer::Settings);
        self.sync_prefs();
        self.measure_cache();
        // 密钥只在打开设置时读一次
        let secrets = self.secrets.clone();
        spawn("读取密钥", move || {
            let key = secrets.get().ok().flatten().unwrap_or_default();
            post(move |a| a.ui.global::<Prefs>().set_ai_key(key.into()));
        });
    }

    pub fn sync_prefs(&mut self) {
        let (p, s) = (self.ui.global::<Prefs>(), &self.settings);
        p.set_theme(THEMES.iter().position(|t| *t == s.theme).unwrap_or(0) as i32);
        p.set_languages(ModelRc::new(VecModel::from(LANGUAGES.map(|l| l.1.into()).to_vec())));
        p.set_language(LANGUAGES.iter().position(|l| l.0 == s.language).unwrap_or(0) as i32);
        p.set_zip(s.output_as_zip);
        p.set_beside(s.save_beside_source);
        p.set_fast(s.encode_preset == EncodePreset::Fast);
        p.set_output_dir(s.effective_output_dir().to_string_lossy().as_ref().into());
        p.set_aspects(ModelRc::new(VecModel::from(CropAspect::ALL.map(|a| aspect_label(a).into()).to_vec())));
        p.set_aspect(CropAspect::ALL.iter().position(|a| *a == s.default_crop_aspect).unwrap_or(0) as i32);
        p.set_radius(s.default_crop_radius as f32 / 100.0);
        p.set_small_step(number(s.small_step));
        p.set_big_step(number(s.big_step));
        p.set_overview(s.show_timeline_overview);
        p.set_show_done(s.show_done_dialog);
        p.set_ai_url(s.ai_base_url.as_str().into());
        p.set_ai_model(s.ai_model.as_str().into());
        p.set_ai_prompt_custom(!s.ai_prompt.is_empty());
        p.set_ai_prompt(if s.ai_prompt.is_empty() { default_prompt() } else { s.ai_prompt.clone() }.into());
        p.set_data_dir(self.data_dir.to_string_lossy().as_ref().into());
        p.set_version(env!("TSM_VERSION").into());
    }

    /// 改一项设置：保存并刷新界面
    pub fn set(&mut self, change: impl FnOnce(&mut tsm_services::settings::Settings)) {
        change(&mut self.settings);
        self.settings.sanitize();
        self.sync_prefs();
        self.touch();
        self.save_settings();
    }

    fn save_ai(&mut self, url: String, model: String, key: String) {
        self.set(|s| (s.ai_base_url, s.ai_model) = (url.trim().to_owned(), model.trim().to_owned()));
        // 留空的项已换成默认值
        let (base_url, model) = (self.settings.ai_base_url.clone(), self.settings.ai_model.clone());
        let config = AiConfig { base_url, model, api_key: key.trim().to_owned(), ..Default::default() };
        let secrets = self.secrets.clone();
        spawn("保存密钥", move || {
            let known = secrets.get().ok().flatten().unwrap_or_default();
            let stored = if known == config.api_key { Ok(()) } else { secrets.set(&config.api_key) };
            let state = stored.and_then(|()| validate(&config));
            post(move |a| {
                let p = a.ui.global::<Prefs>();
                p.set_ai_key(config.api_key.into());
                p.set_ai_ok(state.is_ok());
                p.set_ai_note(state.map_or_else(|e| e, |()| tr!("已保存")).into());
            });
        });
    }

    fn set_prompt(&mut self, text: &str) {
        let text = text.trim();
        let text = if text == default_prompt() { "" } else { text };
        if self.settings.ai_prompt != text {
            self.set(|s| s.ai_prompt = text.to_owned());
        }
    }

    fn load_models(&mut self, url: String, key: String, again: bool) {
        let source = (url.trim().to_owned(), key.trim().to_owned());
        if !again && self.models.source.as_ref() == Some(&source) {
            return;
        }
        self.models.source = Some(source.clone());
        self.models.names.clear();
        let p = self.ui.global::<Prefs>();
        p.set_ai_models_busy(true);
        p.set_ai_models_error("".into());
        self.show_models();
        spawn("获取模型列表", move || {
            let result = list_models(&source.0, &source.1);
            post(move |a| {
                // 等待期间又换了地址或密钥
                if a.models.source.as_ref() != Some(&source) {
                    return;
                }
                let p = a.ui.global::<Prefs>();
                p.set_ai_models_busy(false);
                match result {
                    Ok(names) => a.models.names = names,
                    Err(e) => {
                        p.set_ai_models_error(e.into());
                        // 下次展开时再试
                        a.models.source = None;
                    }
                }
                a.show_models();
            });
        });
    }

    fn filter_models(&mut self, query: String) {
        self.models.query = query;
        self.show_models();
    }

    fn show_models(&self) {
        let names: Vec<SharedString> = filter_models(&self.models.names, &self.models.query).into_iter().map(Into::into).collect();
        let at = names.iter().position(|n| *n == self.settings.ai_model);
        let p = self.ui.global::<Prefs>();
        p.set_ai_model_at(at.map_or(-1, |i| i as i32));
        p.set_ai_models(ModelRc::new(VecModel::from(names)));
    }

    /// 旧版的预览副本、导入的素材、粘贴的图片、从链接下载的素材、转换结果
    fn cache_dirs(&self) -> [std::path::PathBuf; 5] {
        let data = &self.data_dir;
        [
            paths::preview_cache_dir(data),
            paths::import_cache_dir(data),
            data.join(PASTED_DIR),
            data.join(LINKS_DIR),
            self.results.dir().to_path_buf(),
        ]
    }

    /// 数据目录还在配置目录时（0.3 及以前的默认位置）留下、现在用不到的缓存
    fn stale_dirs(&self) -> Vec<std::path::PathBuf> {
        if self.data_dir == self.config_dir {
            return Vec::new();
        }
        vec![paths::preview_cache_dir(&self.config_dir), self.config_dir.join("results")]
    }

    fn measure_cache(&mut self) {
        let dirs: Vec<_> = self.cache_dirs().into_iter().chain(self.stale_dirs()).collect();
        spawn("统计缓存", move || {
            let total: u64 = dirs.iter().map(|d| folder_size(d)).sum();
            post(move |a| {
                let text = if total == 0 { tr!("无缓存") } else { tr!("已用 {size}", size = format_bytes(total)) };
                a.ui.global::<Prefs>().set_cache_text(text.into());
            });
        });
    }

    fn clear_cache(&mut self) {
        if self.converter.is_busy() || self.activity.is_some() {
            self.toast(tr!("任务进行中，请稍后清除"));
            return;
        }
        // 列表里正在用的素材不能删
        let used: Vec<std::path::PathBuf> = self.doc.tasks().iter().map(|t| t.input_path.as_str().into()).collect();
        self.results.clear();
        let [preview, import, pasted, links, _] = self.cache_dirs();
        let stale = self.stale_dirs();
        spawn("清除缓存", move || {
            for dir in stale.iter().chain([&preview]) {
                let _ = std::fs::remove_dir_all(dir);
            }
            remove_unused(&import, &used);
            remove_unused(&pasted, &used);
            remove_unused(&links, &used);
            post(|a| {
                a.measure_cache();
                a.touch();
                a.toast(tr!("缓存已清除"));
            });
        });
    }
}

/// 删掉文件夹里没有被用到的文件和子文件夹
fn remove_unused(dir: &std::path::Path, used: &[std::path::PathBuf]) {
    for item in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = item.path();
        if !used.iter().any(|u| u.starts_with(&path)) {
            let _ = if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
        }
    }
}

fn folder_size(dir: &std::path::Path) -> u64 {
    let items = std::fs::read_dir(dir).into_iter().flatten().flatten();
    items.map(|e| e.metadata().map_or(0, |m| if m.is_dir() { folder_size(&e.path()) } else { m.len() })).sum()
}

pub fn connect(ui: &AppWindow) {
    let p = ui.global::<Prefs>();
    p.on_set_theme(|i| {
        with(move |a| {
            a.set(|s| s.theme = THEMES[i as usize].into());
            a.apply_theme();
        })
    });
    p.on_set_language(|i| {
        with(move |a| {
            a.set(|s| s.language = LANGUAGES[i as usize].0.into());
            a.apply_language();
        })
    });
    p.on_set_zip(|on| with(move |a| a.set(|s| s.output_as_zip = on)));
    p.on_set_beside(|on| with(move |a| a.set(|s| s.save_beside_source = on)));
    p.on_set_fast(|on| with(move |a| a.set(|s| s.encode_preset = if on { EncodePreset::Fast } else { EncodePreset::Quality })));
    p.on_pick_output(|| {
        with(|a| {
            let dir = a.settings.output_root();
            a.choose_folder(tr!("选择保存位置"), Some(dir), |a, dir| a.set(|s| s.output_dir = dir.to_string_lossy().into_owned()));
        })
    });
    p.on_reset_output(|| with(|a| a.set(|s| s.output_dir.clear())));
    p.on_set_aspect(|i| with(move |a| a.set(|s| s.default_crop_aspect = CropAspect::ALL[i as usize])));
    p.on_set_radius(|v| with(move |a| a.set(|s| s.default_crop_radius = (v * 100.0).round() as i32)));
    p.on_set_steps(|small, big| {
        with(move |a| {
            a.set(|s| {
                s.small_step = parse_timecode(&small).unwrap_or(s.small_step);
                s.big_step = parse_timecode(&big).unwrap_or(s.big_step);
            })
        })
    });
    p.on_set_overview(|on| with(move |a| a.set(|s| s.show_timeline_overview = on)));
    p.on_set_show_done(|on| with(move |a| a.set(|s| s.show_done_dialog = on)));
    p.on_save_ai(|url, model, key| with(move |a| a.save_ai(url.into(), model.into(), key.into())));
    p.on_set_ai_prompt(|text| with(move |a| a.set_prompt(&text)));
    p.on_load_models(|url, key, again| with(move |a| a.load_models(url.into(), key.into(), again)));
    p.on_filter_models(|query| with(move |a| a.filter_models(query.into())));
    p.on_pick_data(|| {
        with(|a| {
            let dir = a.data_dir.clone();
            a.choose_folder(tr!("选择数据目录"), Some(dir), |a, dir| a.switch_data_dir(dir.to_string_lossy().into_owned()));
        })
    });
    p.on_reset_data(|| with(|a| a.switch_data_dir(String::new())));
    p.on_open_data(|| with(|a| platform::open_path(&a.data_dir)));
    p.on_clear_cache(|| with(App::clear_cache));
    p.on_check_update(|| with(|a| a.check_update(true)));
    p.on_open_log(|| with(|a| a.open_layer(Layer::Log)));

    let m = ui.global::<Main>();
    m.on_set_priority(|i| with(move |a| a.set(|s| s.priority = Priority::ALL[i as usize])));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_keeps_what_the_list_still_uses() {
        let tmp = tempfile::tempdir().unwrap();
        let at = |name: &str| tmp.path().join(name);
        for dir in ["包一", "包二"] {
            std::fs::create_dir(at(dir)).unwrap();
            std::fs::write(at(dir).join("a.mp4"), b"x").unwrap();
        }
        for file in ["图一.png", "图二.png"] {
            std::fs::write(at(file), b"x").unwrap();
        }
        remove_unused(tmp.path(), &[at("包一").join("a.mp4"), at("图二.png")]);
        let left = [at("包一").join("a.mp4").exists(), at("包二").exists(), at("图一.png").exists(), at("图二.png").exists()];
        assert_eq!(left, [true, false, false, true]);
        remove_unused(&at("没有这个文件夹"), &[]);
    }
}
