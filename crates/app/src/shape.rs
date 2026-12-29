//! 选中的一张或多张一起改：裁切比例、圆角、镜像。裁切框按每张自己的画面来算。

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use tsm_core::crop_math;
use tsm_core::model::{StickerTask, shape_label};
use tsm_core::spec::CropAspect;
use tsm_core::tr;
use tsm_services::upscaler;

use crate::app::{App, post, spawn, with};
use crate::editor::is_aspect;
use crate::*;

/// 最后一格是“不裁切”
const CHOICES: [Option<CropAspect>; 6] = [
    Some(CropAspect::Square),
    Some(CropAspect::Original),
    Some(CropAspect::Landscape16x9),
    Some(CropAspect::Classic4x3),
    Some(CropAspect::Portrait9x16),
    None,
];

/// 每一张都一样时给出这个值
fn common<T: PartialEq>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.all(|v| v == first).then_some(first)
}

/// 现在就是这个比例。原片本身是 4:3 时，“原比例”和“4:3”都算
fn fits(t: &StickerTask, aspect: Option<CropAspect>) -> bool {
    match (t.crop, aspect) {
        (Some(c), Some(a)) => is_aspect(c, a, t.info.size()),
        (crop, aspect) => crop.is_none() && aspect.is_none(),
    }
}

/// 换成这个比例；已经是的不动，免得挪走仔细摆好的位置
fn crop_to(t: &mut StickerTask, aspect: Option<CropAspect>) {
    let frame = t.info.size();
    if !frame.is_valid() || fits(t, aspect) {
        return;
    }
    t.crop = aspect.map(|a| crop_math::centered_max(frame, crop_math::aspect_ratio(a, frame)));
}

/// 镜像时裁切框一起翻过去，框住的还是同一块内容
pub fn flip(t: &mut StickerTask) {
    let frame = t.info.size();
    t.mirror = !t.mirror;
    t.crop = t.crop.map(|c| crop_math::mirrored(c, frame));
}

impl App {
    pub fn translate_shape(&self) {
        let names = ["1:1".to_owned(), tr!("原比例"), "16:9".to_owned(), "4:3".to_owned(), "9:16".to_owned(), tr!("不裁切")];
        self.ui.global::<ShapeView>().set_aspects(ModelRc::new(VecModel::from(names.map(SharedString::from).to_vec())));
    }

    /// 改选中的每一张；`group` 相同的连续改动合并成一步撤销
    fn restyle(&mut self, label: String, group: Option<&str>, change: impl Fn(&mut StickerTask)) {
        let ids = self.selected_ids();
        if self.doc.update(label, group, &ids, change) {
            self.changed();
        }
    }

    pub fn sync_shape_page(&self) {
        let tasks = self.selected_tasks();
        let Some(first) = tasks.first() else { return };
        let ui = self.ui.global::<ShapeView>();
        // 有几种说得通时，留着刚才点的那个
        let kept = ui.get_aspect().max(0) as usize;
        let aspect = std::iter::once(kept).chain(0..CHOICES.len()).find(|i| tasks.iter().all(|t| fits(t, CHOICES[*i])));
        ui.set_aspect(aspect.map_or(-1, |i| i as i32));
        ui.set_aspect_note(
            if aspect.is_some() {
                String::new()
            } else if tasks.len() > 1 {
                tr!("各不相同")
            } else {
                tr!("自由")
            }
            .into(),
        );
        let radius = common(tasks.iter().map(|t| t.crop_radius.to_bits())).map(f64::from_bits);
        ui.set_radius(radius.unwrap_or(first.crop_radius) as f32);
        ui.set_radius_note(radius.map_or_else(|| tr!("各不相同"), shape_label).into());
        let mirror = common(tasks.iter().map(|t| t.mirror));
        ui.set_mirror(mirror == Some(true));
        ui.set_mirror_mixed(mirror.is_none());
        self.sync_upscale(&tasks);
    }

    fn sync_upscale(&self, tasks: &[std::sync::Arc<StickerTask>]) {
        let ui = self.ui.global::<Inspector>();
        let on = common(tasks.iter().map(|t| t.upscale));
        ui.set_can_upscale(upscaler::SUPPORTED);
        ui.set_upscale(on == Some(true));
        ui.set_upscale_hint(if on.is_none() { tr!("各不相同") } else { tr!("修复动漫小图、模糊图，不适合实拍") }.into());
        // 换了别的贴纸，刚才的询问就不算数了
        let ids = self.selected_ids();
        if ui.get_upscale_ask() && ids.join("|") != ui.get_upscale_for().as_str() {
            ui.set_upscale_ask(false);
        }
    }

    fn set_upscale(&mut self, on: bool) {
        let ui = self.ui.global::<Inspector>();
        if on && upscaler::program(&self.tool_dir()).is_none() {
            ui.set_upscale_note(
                tr!(
                    "需要下载开源工具 Real-CUGAN，约 {size} MB，将从 GitHub 获取，仅需一次。画面只在本机处理。",
                    size = upscaler::DOWNLOAD_MB
                )
                .into(),
            );
            ui.set_upscale_for(self.selected_ids().join("|").into());
            ui.set_upscale_ask(true);
            return;
        }
        ui.set_upscale_ask(false);
        self.restyle(tr!("AI 超分"), None, |t| t.upscale = on);
    }

    /// 下载超分组件，装好后给刚才选中的贴纸开启
    fn get_upscaler(&mut self) {
        let Some(cancel) = self.begin(tr!("正在下载超分组件…")) else { return };
        self.ui.global::<Inspector>().set_upscale_ask(false);
        let (dir, ids) = (self.tool_dir(), self.selected_ids());
        spawn("下载超分组件", move || {
            let outcome = upscaler::install(&dir, &cancel, &mut |f| post(move |a| a.report(None, f as f32)));
            let stopped = cancel.load(std::sync::atomic::Ordering::Relaxed);
            post(move |a| {
                a.finish();
                match outcome {
                    Ok(()) => {
                        a.toast(tr!("超分组件已就绪"));
                        if a.doc.update(tr!("AI 超分"), None, &ids, |t| t.upscale = true) {
                            a.changed();
                        }
                    }
                    Err(_) if stopped => a.toast(tr!("已停止")),
                    Err(e) => a.warn(tr!("无法下载超分组件: {error}", error = e)),
                }
            });
        });
    }
}

pub fn connect(ui: &AppWindow) {
    let i = ui.global::<Inspector>();
    i.on_set_upscale(|on| with(move |a| a.set_upscale(on)));
    i.on_get_upscaler(|| with(App::get_upscaler));
    let v = ui.global::<ShapeView>();
    v.on_open(|| {
        with(|a| {
            a.ui.global::<Inspector>().set_page(2);
            a.set_side(0);
        })
    });
    v.on_set_aspect(|i| {
        with(move |a| {
            let aspect = CHOICES[(i as usize).min(CHOICES.len() - 1)];
            a.restyle(tr!("裁切比例"), None, |t| crop_to(t, aspect));
        })
    });
    v.on_set_radius(|v| with(move |a| a.restyle(tr!("圆角"), Some("radius"), |t| t.crop_radius = f64::from(v))));
    v.on_end_radius(|| {
        with(|a| {
            a.doc.end_group();
            a.focus();
        })
    });
    v.on_set_mirror(|on| {
        with(move |a| {
            a.restyle(tr!("镜像"), None, |t| {
                if t.mirror != on {
                    flip(t);
                }
            })
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tsm_core::model::{MediaInfo, Rect};

    fn task(w: i32, h: i32) -> StickerTask {
        StickerTask { info: MediaInfo { width: w, height: h, ..Default::default() }, ..Default::default() }
    }

    #[test]
    fn each_picture_is_cropped_by_its_own_size() {
        let (mut wide, mut tall) = (task(1920, 1080), task(600, 800));
        for t in [&mut wide, &mut tall] {
            crop_to(t, Some(CropAspect::Square));
        }
        assert_eq!((wide.crop, tall.crop), (Some(Rect::new(420, 0, 1080, 1080)), Some(Rect::new(0, 100, 600, 600))));

        // 已经是 1:1 的，位置不动
        wide.crop = Some(Rect::new(0, 0, 500, 500));
        crop_to(&mut wide, Some(CropAspect::Square));
        assert_eq!(wide.crop, Some(Rect::new(0, 0, 500, 500)));
        assert!(fits(&task(800, 600), None) && !fits(&task(800, 600), Some(CropAspect::Original)));
        flip(&mut wide);
        assert_eq!((wide.mirror, wide.crop), (true, Some(Rect::new(1420, 0, 500, 500))));
        crop_to(&mut wide, None);
        assert_eq!(wide.crop, None);

        let mut unread = task(0, 0);
        crop_to(&mut unread, Some(CropAspect::Square));
        assert_eq!(unread.crop, None, "还没读出画面大小");
    }
}
