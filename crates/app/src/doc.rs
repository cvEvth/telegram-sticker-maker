//! 贴纸列表与撤销历史。快照只复制指针，几百张贴纸撤销上百步也不占多少内存。

use std::sync::Arc;

use csm_core::model::StickerTask;

pub type Tasks = Vec<Arc<StickerTask>>;

const MAX_HISTORY: usize = 200;

struct Step {
    label: String,
    before: Tasks,
    /// 连续的同类修改（拖滑块、逐个加入文件）合并成一步
    group: Option<String>,
}

#[derive(Default)]
pub struct Document {
    tasks: Tasks,
    undo: Vec<Step>,
    redo: Vec<Step>,
}

impl Document {
    pub fn tasks(&self) -> &Tasks {
        &self.tasks
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.tasks.iter().position(|t| t.id == id)
    }

    pub fn get(&self, id: &str) -> Option<&Arc<StickerTask>> {
        self.tasks.iter().find(|t| t.id == id)
    }

    /// 修改列表并记录一步撤销；没有实际变化时返回 false，也不留记录
    pub fn edit(&mut self, label: impl Into<String>, group: Option<&str>, change: impl FnOnce(&mut Tasks)) -> bool {
        let before = self.tasks.clone();
        change(&mut self.tasks);
        let same = before.len() == self.tasks.len() && before.iter().zip(&self.tasks).all(|(a, b)| Arc::ptr_eq(a, b) || a == b);
        if same {
            self.tasks = before;
            return false;
        }
        self.redo.clear();
        let merged = group.is_some() && self.undo.last().is_some_and(|s| s.group.as_deref() == group);
        if !merged {
            self.undo.push(Step { label: label.into(), before, group: group.map(str::to_owned) });
            if self.undo.len() > MAX_HISTORY {
                self.undo.remove(0);
            }
        }
        true
    }

    /// 修改指定的几张贴纸
    pub fn update(&mut self, label: impl Into<String>, group: Option<&str>, ids: &[String], change: impl Fn(&mut StickerTask)) -> bool {
        self.edit(label, group, |tasks| {
            for t in tasks.iter_mut().filter(|t| ids.contains(&t.id)) {
                change(Arc::make_mut(t));
            }
        })
    }

    /// 不可撤销的修改（恢复会话、解析出素材信息）
    pub fn replace_silently(&mut self, change: impl FnOnce(&mut Tasks)) {
        change(&mut self.tasks);
    }

    /// 之后的同组修改另起一步
    pub fn end_group(&mut self) {
        if let Some(s) = self.undo.last_mut() {
            s.group = None;
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|s| s.label.as_str())
    }
    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|s| s.label.as_str())
    }

    /// 返回被撤销的操作名称
    pub fn undo(&mut self) -> Option<String> {
        let s = self.undo.pop()?;
        let after = std::mem::replace(&mut self.tasks, s.before);
        self.redo.push(Step { label: s.label.clone(), before: after, group: None });
        Some(s.label)
    }

    pub fn redo(&mut self) -> Option<String> {
        let s = self.redo.pop()?;
        let before = std::mem::replace(&mut self.tasks, s.before);
        self.undo.push(Step { label: s.label.clone(), before, group: None });
        Some(s.label)
    }

    /// 把选中的几张移到第 `to` 个位置之前，保持它们之间的先后
    pub fn move_to(&mut self, ids: &[String], to: usize) -> bool {
        self.edit(csm_core::tr!("调整顺序"), None, |tasks| {
            let ahead = tasks[..to.min(tasks.len())].iter().filter(|t| ids.contains(&t.id)).count();
            let (moved, mut rest): (Tasks, Tasks) = tasks.drain(..).partition(|t| ids.contains(&t.id));
            let at = (to - ahead).min(rest.len());
            rest.splice(at..at, moved);
            *tasks = rest;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(names: &str) -> Document {
        let mut d = Document::default();
        d.edit("添加", None, |t| {
            t.extend(names.chars().map(|c| Arc::new(StickerTask { id: c.into(), ..Default::default() })));
        });
        d
    }
    fn order(d: &Document) -> String {
        d.tasks().iter().map(|t| t.id.as_str()).collect()
    }
    fn ids(s: &str) -> Vec<String> {
        s.chars().map(String::from).collect()
    }

    #[test]
    fn undo_and_redo_restore_everything() {
        let mut d = doc("abc");
        assert!(d.update("表情", None, &ids("b"), |t| t.emoji = "😀".into()));
        assert!(!d.update("表情", None, &ids("b"), |t| t.emoji = "😀".into()), "没有变化不留记录");
        d.edit("移除", None, |t| t.retain(|t| t.id != "a"));
        assert_eq!(order(&d), "bc");
        assert_eq!(d.undo().as_deref(), Some("移除"));
        assert_eq!((order(&d).as_str(), d.tasks()[1].emoji.as_str()), ("abc", "😀"));
        d.undo();
        assert_eq!(d.tasks()[1].emoji, "");
        assert_eq!(d.redo().as_deref(), Some("表情"));
        assert_eq!(d.redo().as_deref(), Some("移除"));
        assert_eq!((order(&d).as_str(), d.can_redo()), ("bc", false));
        d.undo();
        d.update("镜像", None, &ids("c"), |t| t.mirror = true);
        assert!(!d.can_redo(), "新修改清掉重做");
    }

    #[test]
    fn grouped_edits_are_one_step() {
        let mut d = doc("a");
        for r in [0.1, 0.2, 0.3] {
            d.update("圆角", Some("radius"), &ids("a"), |t| t.crop_radius = r);
        }
        d.end_group();
        d.update("圆角", Some("radius"), &ids("a"), |t| t.crop_radius = 0.9);
        d.undo();
        assert_eq!(d.tasks()[0].crop_radius, 0.3);
        d.undo();
        assert_eq!(d.tasks()[0].crop_radius, 0.0);
    }

    #[test]
    fn move_keeps_relative_order() {
        for (moving, to, expected) in [("a", 3, "bcade"), ("d", 0, "dabce"), ("bd", 5, "acebd"), ("bd", 2, "abdce"), ("e", 4, "abcde")] {
            let mut d = doc("abcde");
            d.move_to(&ids(moving), to);
            assert_eq!(order(&d), expected, "{moving} → {to}");
        }
    }
}
