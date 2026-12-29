//! 转换结果缓存。文件名由素材和全部参数决定：改了再改回来、撤销、重启软件，都能直接用上次的结果。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use tsm_core::model::{Size, StickerTask};
use tsm_core::spec::{EncodePreset, OutputMode};
use tsm_media::encoder::Encoded;
use tsm_media::upscale::Plan;

/// 编码规则变化时加一，旧结果自动失效
const ENGINE: u32 = 6;
const KEEP_DAYS: i64 = 30;
const KEEP_BYTES: u64 = 1 << 30;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub file: String,
    pub size: u64,
    pub width: i32,
    pub height: i32,
    pub fps: f64,
    pub summary: String,
    /// 最近使用时间（秒）
    pub used: i64,
}

pub struct ResultCache {
    dir: PathBuf,
    entries: HashMap<String, Entry>,
    dirty: bool,
}

/// 素材文件的修改时间与大小；文件不存在时为 None
pub fn stamp_of(path: &str) -> Option<(i64, u64)> {
    let m = std::fs::metadata(path).ok()?;
    let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some((t.as_millis() as i64, m.len()))
}

pub fn result_key(t: &StickerTask, stamp: (i64, u64), mode: OutputMode, preset: EncodePreset) -> String {
    let crop = t.crop.map(|c| (c.x, c.y, c.w, c.h));
    let span = t.info.is_video.then(|| ((t.start() * 1000.0).round() as i64, (t.effective_duration() * 1000.0).round() as i64));
    let mut text = format!("{ENGINE}|{}|{stamp:?}|{span:?}|{crop:?}|{:.3}|{}|{mode:?}|{preset:?}", t.input_path, t.crop_radius, t.mirror);
    // 不超分的沿用原来的写法，以前的结果还能用
    if t.upscale {
        text += "|upscale";
    }
    digest(&text)
}

/// 放大后的素材的名字；圆角、平台不影响它，改了也不用重新放大
pub fn upscale_key(t: &StickerTask, stamp: Option<(i64, u64)>, plan: Plan) -> String {
    let crop = t.crop.map(|c| (c.x, c.y, c.w, c.h));
    digest(&format!("{}|{stamp:?}|{:?}|{:?}|{crop:?}|{}|{plan:?}", t.input_path, t.start_time, t.end_time, t.mirror))
}

fn digest(text: &str) -> String {
    Sha1::digest(text.as_bytes())[..10].iter().map(|b| format!("{b:02x}")).collect()
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

impl ResultCache {
    /// 读取索引，并清掉太久没用或超出总量的旧结果
    pub fn open(dir: PathBuf) -> Self {
        let mut entries: HashMap<String, Entry> =
            std::fs::read(dir.join("index.json")).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default();
        let on_disk: HashMap<String, u64> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| Some((f.file_name().into_string().ok()?, f.metadata().ok()?.len())))
            .collect();
        let known = entries.len();
        entries.retain(|_, e| on_disk.get(&e.file) == Some(&e.size));
        let dirty = entries.len() != known;
        let mut cache = Self { dir, entries, dirty };
        cache.prune();
        cache
    }

    fn prune(&mut self) {
        let mut all: Vec<(String, i64, u64)> = self.entries.iter().map(|(k, e)| (k.clone(), e.used, e.size)).collect();
        all.sort_by_key(|e| std::cmp::Reverse(e.1));
        let (mut total, oldest) = (0, now() - KEEP_DAYS * 86400);
        for (key, used, size) in all {
            total += size;
            if used < oldest || total > KEEP_BYTES {
                self.forget(&key);
            }
        }
    }

    pub fn path_for(&self, key: &str, extension: &str) -> PathBuf {
        self.dir.join(format!("{key}.{extension}"))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn get(&self, key: &str) -> Option<&Entry> {
        self.entries.get(key)
    }

    pub fn file_of(&self, e: &Entry) -> PathBuf {
        self.dir.join(&e.file)
    }

    /// 要用到文件之前核对它还在；被删掉的话忘掉这条结果
    pub fn verify(&mut self, key: &str) -> Option<(PathBuf, Entry)> {
        let e = self.entries.get_mut(key)?;
        let path = self.dir.join(&e.file);
        if std::fs::metadata(&path).is_ok_and(|m| m.len() == e.size) {
            let t = now();
            if t - e.used > 3600 {
                e.used = t;
                self.dirty = true;
            }
            return Some((path, e.clone()));
        }
        self.forget(key);
        None
    }

    pub fn insert(&mut self, key: &str, extension: &str, done: &Encoded) -> Entry {
        let Size { w, h } = done.canvas;
        let e = Entry {
            file: format!("{key}.{extension}"),
            size: done.size,
            width: w,
            height: h,
            fps: done.fps,
            summary: done.summary.clone(),
            used: now(),
        };
        self.entries.insert(key.to_owned(), e.clone());
        self.dirty = true;
        e
    }

    fn forget(&mut self, key: &str) {
        if let Some(e) = self.entries.remove(key) {
            let _ = std::fs::remove_file(self.dir.join(e.file));
            self.dirty = true;
        }
    }

    pub fn save(&mut self) {
        if !self.dirty {
            return;
        }
        let _ = std::fs::create_dir_all(&self.dir);
        let part = self.dir.join("index.json.part");
        if let Ok(data) = serde_json::to_vec(&self.entries)
            && std::fs::write(&part, data).and_then(|()| std::fs::rename(&part, self.dir.join("index.json"))).is_ok()
        {
            self.dirty = false;
        }
    }

    pub fn clear(&mut self) {
        for key in self.entries.keys().cloned().collect::<Vec<_>>() {
            self.forget(&key);
        }
        self.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tsm_core::model::{MediaInfo, Rect};

    fn task() -> StickerTask {
        let info = MediaInfo { is_video: true, width: 100, height: 100, duration: 5.0, ..Default::default() };
        StickerTask::from_media("a.mp4", info)
    }

    #[test]
    fn key_follows_everything_that_changes_the_picture() {
        let (q, s) = (EncodePreset::Quality, OutputMode::Sticker);
        let base = task();
        let key = |t: &StickerTask| result_key(t, (1, 2), s, q);
        let mut same = base.clone();
        (same.id, same.emoji, same.keywords) = ("其他".into(), "😀".into(), vec!["词".into()]);
        assert_eq!(key(&base), key(&same), "表情和关键词不影响画面");
        let changes: [fn(&mut StickerTask); 6] = [
            |t| t.start_time = Some(1.0),
            |t| t.end_time = Some(1.0),
            |t| t.crop = Some(Rect::new(0, 0, 50, 50)),
            |t| t.crop_radius = 0.5,
            |t| t.mirror = true,
            |t| t.upscale = true,
        ];
        for change in changes {
            let mut t = base.clone();
            change(&mut t);
            assert_ne!(key(&base), key(&t));
        }
        assert_ne!(key(&base), result_key(&base, (9, 2), s, q));
        assert_ne!(key(&base), result_key(&base, (1, 2), OutputMode::Emoji, q));
        assert_ne!(key(&base), result_key(&base, (1, 2), s, EncodePreset::Fast));
    }

    #[test]
    fn survives_restart_and_notices_missing_files() {
        let tmp = tempfile::tempdir().unwrap();
        let mut c = ResultCache::open(tmp.path().join("r"));
        std::fs::create_dir_all(c.dir()).unwrap();
        for key in ["k1", "k2"] {
            std::fs::write(c.path_for(key, "webm"), b"1234").unwrap();
            c.insert(key, "webm", &Encoded { size: 4, canvas: Size::new(512, 512), fps: 30.0, summary: "s".into() });
        }
        c.save();
        let mut c = ResultCache::open(tmp.path().join("r"));
        assert_eq!(c.get("k1").unwrap().width, 512);
        std::fs::remove_file(c.path_for("k2", "webm")).unwrap();
        assert!(c.verify("k2").is_none() && c.get("k2").is_none());
        c.clear();
        assert!(c.get("k1").is_none() && !c.path_for("k1", "webm").exists());
    }
}
