//! 会话文件的读写。防抖与“恢复期间不保存”由界面层负责。

use std::path::{Path, PathBuf};

use tsm_core::model::StickerTask;
use tsm_core::tr;

use crate::sticker_list::{self, Entry, Kind, WriteOptions};

#[derive(Debug, Default)]
pub struct SessionStore {
    path: PathBuf,
    last_written: Vec<u8>,
}

impl SessionStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        let mut store = Self::default();
        store.set_path(path.into());
        store
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn set_path(&mut self, path: PathBuf) {
        self.last_written = std::fs::read(&path).unwrap_or_default();
        self.path = path;
    }

    /// 读出上次的列表；没有会话文件时为空。损坏的会话改名为 .broken 备份并返回提示
    pub fn load(&mut self) -> Result<Vec<Entry>, String> {
        let Ok(data) = std::fs::read(&self.path) else { return Ok(Vec::new()) };
        if let Ok(list) = sticker_list::parse(&data)
            && list.kind == Kind::StickerList
        {
            return Ok(list.entries);
        }
        let mut backup = self.path.clone().into_os_string();
        backup.push(".broken");
        let backup = PathBuf::from(backup);
        if let Err(e) = std::fs::rename(&self.path, &backup) {
            return Err(tr!("会话文件无法读取，也无法备份: {error}", error = e));
        }
        self.last_written.clear();
        Err(tr!("会话文件无法读取，已备份为 {path}", path = crate::native(&backup)))
    }

    /// 内容有变化时原子写入；返回是否真的写了
    pub fn save(&mut self, tasks: &[StickerTask]) -> Result<bool, String> {
        // 会话不保存转换状态与进度，只缓存解析结果
        let data = sticker_list::write(tasks, &WriteOptions { include_media: true, ..Default::default() });
        if data == self.last_written {
            return Ok(false);
        }
        crate::atomic_write(&self.path, &data).map_err(|e| e.to_string())?;
        self.last_written = data;
        Ok(true)
    }

    /// 切换数据目录：新目录还没有会话文件时，把旧目录的会话复制过去
    pub fn move_to(&mut self, new_path: impl Into<PathBuf>) -> Result<(), String> {
        let new_path = new_path.into();
        if new_path.components().eq(self.path.components()) {
            return Ok(());
        }
        let mut result = Ok(());
        if !new_path.exists() && self.path.exists() {
            result = std::fs::read(&self.path)
                .and_then(|data| crate::atomic_write(&new_path, &data))
                .map_err(|e| e.to_string());
        }
        self.set_path(new_path);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_load_move_and_broken_backup() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("data/session.json");
        let mut store = SessionStore::new(&path);
        assert!(store.load().unwrap().is_empty());
        let mut task = StickerTask { input_path: "a.png".into(), ..Default::default() };
        task.emoji = "😂".into();
        assert!(store.save(std::slice::from_ref(&task)).unwrap());
        assert!(!store.save(std::slice::from_ref(&task)).unwrap());
        assert!(!SessionStore::new(&path).save(std::slice::from_ref(&task)).unwrap());
        assert_eq!(store.load().unwrap()[0].task.emoji, "😂");

        let new_path = tmp.path().join("other/session.json");
        store.move_to(&new_path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), std::fs::read(&new_path).unwrap());
        assert_eq!(store.path(), new_path);

        std::fs::write(&new_path, "{broken").unwrap();
        assert!(store.load().unwrap_err().contains(".broken"));
        assert!(!new_path.exists());
        assert_eq!(std::fs::read(tmp.path().join("other/session.json.broken")).unwrap(), b"{broken");
        assert!(store.save(&[]).unwrap());
    }
}
