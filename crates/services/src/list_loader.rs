//! 把清单里的一条记录还原成可编辑的贴纸

use std::path::{Path, PathBuf};

use tsm_core::media_kinds::{MediaKind, classify};
use tsm_core::model::{MediaInfo, Rect, StickerTask};
use tsm_core::tr;

use crate::sticker_list::Entry;

/// 找文件：先按原路径（绝对路径），找不到再按清单所在目录的相对路径，再找不到就在清单同目录按文件名找
pub fn resolve_path(raw_path: &str, base_dir: Option<&Path>, file_name: &str) -> Option<PathBuf> {
    let raw = if cfg!(windows) { raw_path.to_owned() } else { raw_path.replace('\\', "/") };
    let raw = Path::new(&raw);
    let found = |p: PathBuf| p.is_file().then(|| PathBuf::from(crate::absolute_slashed(&p)));
    if raw.is_absolute()
        && let Some(p) = found(raw.to_path_buf())
    {
        return Some(p);
    }
    let base = base_dir?;
    let raw_name = raw.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let name = if file_name.is_empty() { raw_name.as_str() } else { file_name };
    let by = |part: &str| if part.is_empty() { None } else { found(base.join(part)) };
    found(base.join(raw)).or_else(|| by(name)).or_else(|| by(&raw_name))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadError {
    /// 找不到原文件
    Missing(String),
    /// 文件在但解析失败
    Failed(String),
}

fn intersect(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let right = a.x.saturating_add(a.w).min(b.x.saturating_add(b.w));
    let bottom = a.y.saturating_add(a.h).min(b.y.saturating_add(b.h));
    Rect::new(x, y, right.saturating_sub(x), bottom.saturating_sub(y))
}

/// 还原一条记录：找文件 → 文件未变且有缓存的解析结果就直接用，否则调用 `probe` 解析。只在工作线程调用
pub fn load(entry: &Entry, base_dir: Option<&Path>, probe: &dyn Fn(&Path) -> Result<MediaInfo, String>) -> Result<StickerTask, LoadError> {
    let saved = &entry.task;
    let path = resolve_path(&saved.input_path, base_dir, &saved.info.file_name).ok_or_else(|| LoadError::Missing(tr!("找不到原文件")))?;

    let (mtime, size) = crate::mtime_and_size(&path);
    let info = if entry.has_media && size == entry.media_file_size && mtime == entry.media_mtime {
        let kind = classify(&path);
        MediaInfo {
            file_name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            file_size: size,
            is_video: matches!(kind, MediaKind::Video | MediaKind::AnimatedImage),
            ..saved.info.clone()
        }
    } else {
        probe(&path).map_err(LoadError::Failed)?
    };

    let mut task = StickerTask::from_media(path.to_string_lossy(), info);
    task.emoji = saved.emoji.clone();
    task.keywords = saved.keywords.clone();
    task.crop = saved.crop;
    task.crop_radius = saved.crop_radius;
    task.mirror = saved.mirror;
    task.upscale = saved.upscale;
    task.mosaic = saved.mosaic;
    task.clip_group_id = saved.clip_group_id.clone();
    task.clip_id = saved.clip_id.clone();
    if task.info.is_video {
        // 片段区间：没有记录时为整段；收进视频时长内
        let duration = task.info.duration.max(0.0);
        let inside = |t: f64| t.max(0.0).min(duration);
        if let Some(s) = saved.start_time {
            task.start_time = Some(inside(s));
        }
        if let Some(e) = saved.end_time {
            task.end_time = Some(inside(e));
        }
        if let (Some(s), Some(e)) = (task.start_time, task.end_time)
            && e <= s
        {
            task.end_time = (duration > s).then_some(duration);
        }
    } else {
        task.start_time = None;
        task.end_time = None;
    }
    if let Some(crop) = task.crop {
        let frame = Rect::new(0, 0, task.info.width, task.info.height);
        let clipped = intersect(crop, frame);
        task.crop = (clipped.w >= 2 && clipped.h >= 2).then_some(clipped);
    }
    Ok(task)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slashed(p: &Path) -> PathBuf {
        PathBuf::from(crate::slashed(p))
    }

    #[test]
    fn resolve_path_order() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("sources")).unwrap();
        let abs = tmp.path().join("abs.mp4");
        let rel = tmp.path().join("sources/rel.mp4");
        let flat = tmp.path().join("flat.mp4");
        for p in [&abs, &rel, &flat] {
            std::fs::write(p, b"").unwrap();
        }
        let elsewhere = Path::new("D:/elsewhere");
        assert_eq!(resolve_path(abs.to_str().unwrap(), Some(elsewhere), ""), Some(slashed(&abs)));
        assert_eq!(resolve_path("sources/rel.mp4", Some(tmp.path()), ""), Some(slashed(&rel)));
        assert_eq!(resolve_path("D:/old/machine/flat.mp4", Some(tmp.path()), "flat.mp4"), Some(slashed(&flat)));
        assert_eq!(resolve_path("D:/gone/x.mp4", Some(tmp.path()), "x.mp4"), None);
    }

    fn video_info() -> MediaInfo {
        MediaInfo { is_video: true, width: 320, height: 240, duration: 4.0, ..Default::default() }
    }

    #[test]
    fn restores_and_clamps() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.mp4"), b"data").unwrap();
        let mut entry = Entry::default();
        entry.task.input_path = "a.mp4".into();
        entry.task.emoji = "😂".into();
        entry.task.start_time = Some(3.0);
        entry.task.end_time = Some(2.0);
        entry.task.crop = Some(Rect::new(300, 0, 100, 100));
        (entry.task.mirror, entry.task.upscale) = (true, true);
        entry.task.mosaic = Some((3, 2));
        let probe = |_: &Path| Ok(video_info());
        let t = load(&entry, Some(tmp.path()), &probe).unwrap();
        assert!(!t.id.is_empty());
        assert_eq!((t.emoji.as_str(), t.mirror, t.upscale, t.mosaic), ("😂", true, true, Some((3, 2))));
        assert_eq!((t.start_time, t.end_time), (Some(3.0), Some(4.0)));
        assert_eq!(t.crop, Some(Rect::new(300, 0, 20, 100)));
        entry.task.crop = Some(Rect::new(319, 0, 10, 10));
        assert_eq!(load(&entry, Some(tmp.path()), &probe).unwrap().crop, None);

        let fail = |_: &Path| Err("坏文件".to_owned());
        assert_eq!(load(&entry, Some(tmp.path()), &fail), Err(LoadError::Failed("坏文件".into())));
        // 缓存有效时不再探测
        entry.has_media = true;
        entry.task.info = video_info();
        (entry.media_mtime, entry.media_file_size) = crate::mtime_and_size(&tmp.path().join("a.mp4"));
        let t = load(&entry, Some(tmp.path()), &fail).unwrap();
        assert_eq!((t.info.file_name.as_str(), t.info.file_size, t.info.is_video), ("a.mp4", 4, true));

        entry.task.input_path = "none.mp4".into();
        assert_eq!(load(&entry, Some(tmp.path()), &probe), Err(LoadError::Missing("找不到原文件".into())));
    }
}
