//! 数据模型。只含会保存的内容；转换进度等运行时状态由界面层另外管理，这样撤销/重做不会牵动它们。

use crate::spec;
use crate::tr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Size {
    pub w: i32,
    pub h: i32,
}

impl Size {
    pub const fn new(w: i32, h: i32) -> Self {
        Self { w, h }
    }
    pub const fn is_valid(self) -> bool {
        self.w > 0 && self.h > 0
    }
}

/// 整数像素矩形（左上角 + 宽高）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
    pub const fn size(self) -> Size {
        Size::new(self.w, self.h)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct RectF {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl RectF {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(self) -> f64 {
        self.x + self.w
    }
    pub fn bottom(self) -> f64 {
        self.y + self.h
    }
}

impl From<Rect> for RectF {
    fn from(r: Rect) -> Self {
        Self::new(r.x.into(), r.y.into(), r.w.into(), r.h.into())
    }
}

/// 素材的解析结果
#[derive(Clone, Debug, PartialEq, Default)]
pub struct MediaInfo {
    pub file_name: String,
    pub file_size: u64,
    /// 视频与动图（GIF / APNG / 动态 WebP）都走视频贴纸流程
    pub is_video: bool,
    pub is_animated_image: bool,
    pub width: i32,
    pub height: i32,
    /// 秒
    pub duration: f64,
    pub fps: f64,
    pub has_alpha: bool,
    pub container: String,
    pub video_codec: String,
}

impl MediaInfo {
    pub fn is_valid(&self) -> bool {
        self.size().is_valid()
    }
    pub fn size(&self) -> Size {
        Size::new(self.width, self.height)
    }
}

/// 列表中的一张贴纸：一个素材，或某个视频截出的一个片段
#[derive(Clone, Debug, PartialEq, Default)]
pub struct StickerTask {
    pub id: String,
    pub input_path: String,
    pub info: MediaInfo,

    pub emoji: String,
    pub keywords: Vec<String>,
    pub start_time: Option<f64>,
    pub end_time: Option<f64>,
    /// 原始像素坐标（镜像后的画面坐标）
    pub crop: Option<Rect>,
    /// 0 = 直角，1 = 圆形 / 胶囊
    pub crop_radius: f64,
    /// 圆角按这个范围来算，画面只是其中一块；None 表示就是画面本身。只在切拼图时临时用到，不保存
    pub rounded: Option<Rect>,
    pub mirror: bool,
    /// 表情拼图的列数和行数；列表里仍是一张，转换时才切开
    pub mosaic: Option<(i32, i32)>,
    /// 同一视频截出的多个片段共享
    pub clip_group_id: String,
    pub clip_id: String,
}

impl StickerTask {
    pub fn from_media(path: impl Into<String>, info: MediaInfo) -> Self {
        // 新素材默认片段 = 整段视频
        let whole = info.is_video && info.duration > 0.0;
        Self {
            id: Self::new_id(),
            input_path: path.into(),
            start_time: whole.then_some(0.0),
            end_time: whole.then_some(info.duration),
            info,
            ..Default::default()
        }
    }

    pub fn new_id() -> String {
        uuid::Uuid::new_v4().to_string()
    }

    pub fn start(&self) -> f64 {
        self.start_time.unwrap_or(0.0)
    }

    /// 片段长度；没有片段信息用原视频时长，缺失按 3 秒
    pub fn effective_duration(&self) -> f64 {
        match (self.start_time, self.end_time) {
            (Some(s), Some(e)) if e > s => e - s,
            _ if self.info.duration > 0.0 => self.info.duration,
            _ => spec::DEFAULT_DURATION,
        }
    }

    /// 是否截取过（片段不是整段视频）
    pub fn is_trimmed(&self) -> bool {
        const EPS: f64 = 1e-3;
        match (self.start_time, self.end_time) {
            (Some(s), Some(e)) => s.abs() > EPS || (e - self.info.duration).abs() > EPS,
            _ => false,
        }
    }

    /// "[1.200s - 3.700s]"
    pub fn clip_label(&self) -> String {
        match (self.start_time, self.end_time) {
            (Some(s), Some(e)) => format!("[{s:.3}s - {e:.3}s]"),
            _ => String::new(),
        }
    }

    pub fn output_extension(&self) -> &'static str {
        if self.info.is_video { "webm" } else { "webp" }
    }
}

/// "直角" / "圆角 N%" / "圆形"
pub fn shape_label(radius: f64) -> String {
    if radius <= 0.0 {
        tr!("直角")
    } else if radius >= 1.0 {
        tr!("圆形")
    } else {
        tr!("圆角 {p}%", p = (radius * 100.0).round() as i32)
    }
}
