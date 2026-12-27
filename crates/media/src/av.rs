//! FFmpeg 的安全封装：输入、解码、滤镜图、编码、封装。只暴露本工具用得到的部分。

use std::ffi::{CStr, CString, c_int, c_void};
use std::path::Path;
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tsm_core::model::Size;
use tsm_core::{tr, tr_key};

use crate::ffi::*;

/// 共享的取消标志
pub type Cancel = Arc<AtomicBool>;

#[derive(Debug, Clone)]
pub struct Error {
    pub what: String,
    pub code: i32,
}

impl Error {
    pub fn new(what: impl Into<String>, code: i32) -> Self {
        Self { what: what.into(), code }
    }
    pub fn is_cancelled(&self) -> bool {
        self.code == AVERROR_EXIT
    }
    pub fn cancelled() -> Self {
        Self::new("", AVERROR_EXIT)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.code == 0 {
            return f.write_str(&self.what);
        }
        // 常见原因用大白话说；负数是各系统通用的错误号
        let plain = match self.code {
            AVERROR_INVALIDDATA => tr!("文件可能损坏了，或者格式不支持"),
            AVERROR_ENOMEM => tr!("内存不足"),
            -2 => tr!("文件不存在"),
            -13 => tr!("没有权限读写"),
            -28 => tr!("磁盘空间不足"),
            _ => String::new(),
        };
        let what = tsm_core::i18n::translate(&self.what, &[]);
        if !plain.is_empty() {
            return write!(f, "{what}: {plain}");
        }
        let mut buf = [0i8 as std::ffi::c_char; 128];
        // SAFETY: 缓冲区长度如实传入，av_strerror 保证写入结尾的 0
        let text = unsafe {
            av_strerror(self.code, buf.as_mut_ptr(), buf.len() as _);
            CStr::from_ptr(buf.as_ptr()).to_string_lossy()
        };
        write!(f, "{what}: {text}")
    }
}

impl std::error::Error for Error {}

impl From<Error> for String {
    fn from(e: Error) -> Self {
        e.to_string()
    }
}

pub type Result<T> = std::result::Result<T, Error>;

fn check(code: c_int, what: &str) -> Result<c_int> {
    if code < 0 { Err(Error::new(what, code)) } else { Ok(code) }
}

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap()
}

pub fn q2d(r: AVRational) -> f64 {
    if r.den == 0 { 0.0 } else { r.num as f64 / r.den as f64 }
}

/// 关闭 FFmpeg 自己的控制台输出（错误由返回值带出）
pub fn init() {
    // SAFETY: 只改全局日志级别
    unsafe { av_log_set_level(AV_LOG_FATAL as c_int) }
}

/// 选项字典
struct Dict(*mut AVDictionary);

impl Dict {
    fn new(items: &[(&str, String)]) -> Self {
        let mut d = Self(ptr::null_mut());
        for (k, v) in items {
            let (k, v) = (cstr(k), cstr(v));
            // SAFETY: 键值在调用期间有效，av_dict_set 会自行复制
            unsafe { av_dict_set(&mut d.0, k.as_ptr(), v.as_ptr(), 0) };
        }
        d
    }
}

impl Drop for Dict {
    fn drop(&mut self) {
        // SAFETY: av_dict_free 接受空指针
        unsafe { av_dict_free(&mut self.0) }
    }
}

// ------------------------------------------------------------------ 帧与包

pub struct Frame(*mut AVFrame);

// SAFETY: AVFrame 的引用计数是原子的，所有权随 Frame 一起移动
unsafe impl Send for Frame {}
// SAFETY: 共享引用只读字段，或通过 av_frame_ref 原子地增加引用
unsafe impl Sync for Frame {}

impl Default for Frame {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for Frame {
    /// 增加引用计数，不复制像素
    fn clone(&self) -> Self {
        // SAFETY: self.0 有效；返回的新帧由新的 Frame 负责释放
        let p = unsafe { av_frame_clone(self.0) };
        assert!(!p.is_null(), tr_key!("内存不足"));
        Self(p)
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        // SAFETY: 指针由 av_frame_alloc / av_frame_clone 得到，只释放一次
        unsafe { av_frame_free(&mut self.0) }
    }
}

impl Frame {
    pub fn new() -> Self {
        // SAFETY: 无前置条件
        let p = unsafe { av_frame_alloc() };
        assert!(!p.is_null(), tr_key!("内存不足"));
        Self(p)
    }

    /// 分配一张画面
    pub fn video(format: AVPixelFormat, w: i32, h: i32) -> Self {
        let f = Self::new();
        // SAFETY: 新分配的帧，设置尺寸和格式后申请缓冲区
        let code = unsafe {
            (*f.0).format = format;
            (*f.0).width = w;
            (*f.0).height = h;
            av_frame_get_buffer(f.0, 0)
        };
        assert!(code >= 0, tr_key!("内存不足"));
        f
    }

    /// 由紧密排列的像素创建 RGBA / 灰度画面
    pub fn from_packed(format: AVPixelFormat, w: i32, h: i32, bytes_per_pixel: usize, data: &[u8]) -> Self {
        let row = w as usize * bytes_per_pixel;
        assert!(data.len() >= row * h as usize);
        let f = Self::video(format, w, h);
        for y in 0..h as usize {
            // SAFETY: 行宽不超过 linesize，行数等于 h
            unsafe {
                let dst = (*f.0).data[0].add(y * (*f.0).linesize[0] as usize);
                ptr::copy_nonoverlapping(data.as_ptr().add(y * row), dst, row);
            }
        }
        f
    }

    fn raw(&self) -> &AVFrame {
        // SAFETY: 指针始终有效
        unsafe { &*self.0 }
    }
    pub fn width(&self) -> i32 {
        self.raw().width
    }
    pub fn height(&self) -> i32 {
        self.raw().height
    }
    pub fn format(&self) -> AVPixelFormat {
        self.raw().format
    }
    pub fn pts(&self) -> i64 {
        self.raw().pts
    }
    pub fn best_pts(&self) -> i64 {
        let r = self.raw();
        if r.best_effort_timestamp != NOPTS { r.best_effort_timestamp } else { r.pts }
    }
    pub fn duration(&self) -> i64 {
        self.raw().duration
    }
    pub fn set_pts(&mut self, pts: i64) {
        // SAFETY: 独占引用
        unsafe { (*self.0).pts = pts }
    }
    pub fn clear_picture_type(&mut self) {
        // SAFETY: 独占引用；解码器留下的帧类型会让编码器强插关键帧
        unsafe { (*self.0).pict_type = AV_PICTURE_TYPE_NONE }
    }
    pub fn samples(&self) -> i32 {
        self.raw().nb_samples
    }

    /// 复制成紧密排列的字节（单平面格式）
    pub fn packed(&self, bytes_per_pixel: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.width() as usize * self.height() as usize * bytes_per_pixel);
        self.rows(bytes_per_pixel).for_each(|row| out.extend_from_slice(row));
        out
    }

    /// 由交错排列的双声道样本创建声音帧
    pub fn stereo_f32(rate: i32, samples: &[f32]) -> Self {
        let f = Self::new();
        // SAFETY: 按约定填好参数再申请缓冲区，写入长度与 nb_samples 一致
        unsafe {
            let r = &mut *f.0;
            r.format = AV_SAMPLE_FMT_FLT;
            r.sample_rate = rate;
            r.nb_samples = (samples.len() / 2) as c_int;
            av_channel_layout_default(&mut r.ch_layout, 2);
            assert!(av_frame_get_buffer(f.0, 0) >= 0, tr_key!("内存不足"));
            ptr::copy_nonoverlapping(samples.as_ptr(), r.data[0].cast(), samples.len() / 2 * 2);
        }
        f
    }

    /// 交错排列的 f32 声音样本
    pub fn audio_f32(&self, channels: usize) -> &[f32] {
        let r = self.raw();
        if r.data[0].is_null() {
            return &[];
        }
        // SAFETY: 仅用于滤镜输出的 AV_SAMPLE_FMT_FLT 帧，样本数由 nb_samples 给出
        unsafe { std::slice::from_raw_parts(r.data[0].cast(), r.nb_samples as usize * channels) }
    }

    /// 帧上附带的显示矩阵换算出的顺时针旋转角度（JPEG / HEIC 的方向）
    pub fn rotation(&self) -> Option<Rotation> {
        // SAFETY: 只读查询；矩阵固定为 9 个 i32
        unsafe {
            let sd = av_frame_get_side_data(self.0, AV_FRAME_DATA_DISPLAYMATRIX);
            if sd.is_null() || (*sd).size < 36 { None } else { Some(Rotation::from_matrix((*sd).data.cast())) }
        }
    }

    /// 画面连续存放时的字节数
    pub fn bytes(&self) -> usize {
        // SAFETY: 只读计算
        unsafe { av_image_get_buffer_size(self.format(), self.width(), self.height(), 1).max(0) as usize }
    }

    /// 所有平面连续写进 `out`
    pub fn write_raw(&self, out: &mut Vec<u8>) {
        let size = self.bytes();
        out.resize(size, 0);
        let r = self.raw();
        // SAFETY: out 的长度正是 FFmpeg 要求的大小
        unsafe {
            av_image_copy_to_buffer(
                out.as_mut_ptr(),
                size as c_int,
                r.data.as_ptr().cast(),
                r.linesize.as_ptr(),
                r.format,
                r.width,
                r.height,
                1,
            );
        }
    }

    /// 把其中一块接到 `out` 后面，排列和 `write_raw` 一样。位置和尺寸都要是偶数
    pub fn append_part(&self, x: i32, y: i32, size: Size, out: &mut Vec<u8>) {
        // 第几个平面、比画面小几倍、每个像素几个字节
        let planes: &[(usize, i32, i32)] = match self.format() {
            AV_PIX_FMT_RGBA => &[(0, 1, 4)],
            AV_PIX_FMT_YUV420P => &[(0, 1, 1), (1, 2, 1), (2, 2, 1)],
            AV_PIX_FMT_YUVA420P => &[(0, 1, 1), (1, 2, 1), (2, 2, 1), (3, 1, 1)],
            other => unreachable!("不支持的像素格式 {other}"),
        };
        assert!(x >= 0 && y >= 0 && x + size.w <= self.width() && y + size.h <= self.height());
        let r = self.raw();
        for &(plane, shrink, bytes) in planes {
            for row in y / shrink..(y + size.h) / shrink {
                let at = row as isize * r.linesize[plane] as isize + (x / shrink * bytes) as isize;
                // SAFETY: 范围已检查在画面以内
                out.extend_from_slice(unsafe { std::slice::from_raw_parts(r.data[plane].offset(at), (size.w / shrink * bytes) as usize) });
            }
        }
    }

    /// `write_raw` 的逆操作
    pub fn read_raw(format: AVPixelFormat, w: i32, h: i32, data: &[u8]) -> Self {
        let f = Self::video(format, w, h);
        assert!(data.len() >= f.bytes());
        // SAFETY: 源缓冲区长度已检查，目标缓冲区刚按同样的格式和尺寸分配
        unsafe {
            let mut planes: [*mut u8; 4] = [ptr::null_mut(); 4];
            let mut strides = [0 as c_int; 4];
            av_image_fill_arrays(planes.as_mut_ptr(), strides.as_mut_ptr(), data.as_ptr(), format, w, h, 1);
            let r = &mut *f.0;
            av_image_copy(r.data.as_mut_ptr(), r.linesize.as_mut_ptr(), planes.as_ptr().cast(), strides.as_ptr(), format, w, h);
        }
        f
    }

    /// 逐行读取（单平面格式）
    pub fn rows(&self, bytes_per_pixel: usize) -> impl Iterator<Item = &[u8]> {
        let r = self.raw();
        let row = r.width as usize * bytes_per_pixel;
        // SAFETY: 每行有效字节数至少为 row，返回值借用自 self
        (0..r.height as isize).map(move |y| unsafe { std::slice::from_raw_parts(r.data[0].offset(y * r.linesize[0] as isize), row) })
    }

    /// 尺寸、格式、色彩是否一致；不一致时滤镜图要重建
    pub fn same_layout(&self, o: &Frame) -> bool {
        let (a, b) = (self.raw(), o.raw());
        (a.width, a.height, a.format, a.colorspace, a.color_range) == (b.width, b.height, b.format, b.colorspace, b.color_range)
    }
}

pub struct Packet(*mut AVPacket);

// SAFETY: 所有权随 Packet 移动
unsafe impl Send for Packet {}

impl Default for Packet {
    fn default() -> Self {
        // SAFETY: 无前置条件
        let p = unsafe { av_packet_alloc() };
        assert!(!p.is_null(), tr_key!("内存不足"));
        Self(p)
    }
}

impl Drop for Packet {
    fn drop(&mut self) {
        // SAFETY: 只释放一次
        unsafe { av_packet_free(&mut self.0) }
    }
}

impl Clone for Packet {
    /// 增加引用计数，不复制数据
    fn clone(&self) -> Self {
        // SAFETY: self.0 有效；返回的新包由新的 Packet 负责释放
        let p = unsafe { av_packet_clone(self.0) };
        assert!(!p.is_null(), tr_key!("内存不足"));
        Self(p)
    }
}

impl Packet {
    pub fn stream(&self) -> usize {
        // SAFETY: 指针有效
        unsafe { (*self.0).stream_index as usize }
    }
    fn unref(&mut self) {
        // SAFETY: 指针有效
        unsafe { av_packet_unref(self.0) }
    }
}

// ------------------------------------------------------------------ 旋转

/// 画面需要怎样摆正
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Rotation {
    #[default]
    None,
    Cw90,
    R180,
    Cw270,
}

impl Rotation {
    /// # Safety
    /// `m` 指向 9 个可读的 i32
    unsafe fn from_matrix(m: *const i32) -> Self {
        // SAFETY: 由调用者保证
        let deg = unsafe { -av_display_rotation_get(m) };
        if deg.is_nan() {
            return Self::None;
        }
        match (deg.rem_euclid(360.0) / 90.0).round() as i32 % 4 {
            1 => Self::Cw90,
            2 => Self::R180,
            3 => Self::Cw270,
            _ => Self::None,
        }
    }
    pub fn swaps_sides(self) -> bool {
        matches!(self, Self::Cw90 | Self::Cw270)
    }
    /// 摆正画面的滤镜；不需要时为空
    pub fn filter(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Cw90 => "transpose=clock",
            Self::R180 => "hflip,vflip",
            Self::Cw270 => "transpose=cclock",
        }
    }
}

// ------------------------------------------------------------------ 输入

unsafe extern "C" fn interrupted(opaque: *mut c_void) -> c_int {
    // SAFETY: opaque 指向 Input 持有的 AtomicBool，生命周期覆盖整个输入
    unsafe { (*opaque.cast::<AtomicBool>()).load(Ordering::Relaxed) as c_int }
}

/// HEIC 的拼图信息：多个小块拼成一张大图
#[derive(Clone, Debug)]
pub struct TileGrid {
    pub width: i32,
    pub height: i32,
    pub coded_width: i32,
    pub coded_height: i32,
    pub offset: (i32, i32),
    /// (流序号, x, y)
    pub tiles: Vec<(usize, i32, i32)>,
    pub rotation: Rotation,
}

pub struct Input {
    ctx: *mut AVFormatContext,
    _cancel: Cancel,
}

// SAFETY: 同一时刻只由一个线程使用（所有方法都要求 &mut self 或只读字段）
unsafe impl Send for Input {}

impl Drop for Input {
    fn drop(&mut self) {
        // SAFETY: ctx 由 avformat_open_input 得到
        unsafe { avformat_close_input(&mut self.ctx) }
    }
}

impl Input {
    pub fn open(path: &Path, cancel: &Cancel) -> Result<Self> {
        let url = cstr(&path.to_string_lossy());
        // SAFETY: 按 FFmpeg 约定的顺序初始化；open 失败时 ctx 已被释放
        unsafe {
            let mut ctx = avformat_alloc_context();
            if ctx.is_null() {
                return Err(Error::new("open", AVERROR_ENOMEM));
            }
            (*ctx).interrupt_callback = AVIOInterruptCB { callback: Some(interrupted), opaque: Arc::as_ptr(cancel) as *mut c_void };
            check(avformat_open_input(&mut ctx, url.as_ptr(), ptr::null(), ptr::null_mut()), tr_key!("无法打开文件"))?;
            let input = Self { ctx, _cancel: cancel.clone() };
            check(avformat_find_stream_info(ctx, ptr::null_mut()), tr_key!("无法读取文件信息"))?;
            Ok(input)
        }
    }

    fn raw(&self) -> &AVFormatContext {
        // SAFETY: 指针有效
        unsafe { &*self.ctx }
    }

    pub fn format_name(&self) -> String {
        // SAFETY: iformat 在打开成功后有效
        unsafe { CStr::from_ptr((*self.raw().iformat).name).to_string_lossy().into_owned() }
    }

    /// 秒；未知为 0
    pub fn duration(&self) -> f64 {
        let d = self.raw().duration;
        if d == NOPTS { 0.0 } else { d.max(0) as f64 / 1e6 }
    }

    /// 起始时间戳（微秒），时间轴以它为 0
    pub fn start_us(&self) -> i64 {
        let s = self.raw().start_time;
        if s == NOPTS { 0 } else { s }
    }

    pub fn streams(&self) -> usize {
        self.raw().nb_streams as usize
    }

    pub fn stream(&self, i: usize) -> Stream<'_> {
        assert!(i < self.streams());
        // SAFETY: 下标已检查
        Stream(unsafe { &**self.raw().streams.add(i) })
    }

    /// 第一条画面流；`skip_cover` 时忽略视频里的封面图
    pub fn video_stream(&self, skip_cover: bool) -> Option<usize> {
        (0..self.streams()).find(|&i| {
            let s = self.stream(i);
            s.is_video() && !(skip_cover && s.is_cover())
        })
    }

    pub fn audio_stream(&self) -> Option<usize> {
        (0..self.streams()).find(|&i| self.stream(i).kind() == AVMEDIA_TYPE_AUDIO)
    }

    pub fn tile_grid(&self) -> Option<TileGrid> {
        let r = self.raw();
        for i in 0..r.nb_stream_groups as usize {
            // SAFETY: 下标在 nb_stream_groups 内；类型确认是拼图后才读对应的联合体成员
            unsafe {
                let g = &**r.stream_groups.add(i);
                if g.type_ != AV_STREAM_GROUP_PARAMS_TILE_GRID {
                    continue;
                }
                let t = &*g.params.tile_grid;
                let tiles = (0..t.nb_tiles as usize)
                    .map(|k| {
                        let o = &*t.offsets.add(k);
                        let s = *g.streams.add(o.idx as usize);
                        ((*s).index as usize, o.horizontal, o.vertical)
                    })
                    .collect();
                let sd = av_packet_side_data_get(t.coded_side_data, t.nb_coded_side_data, AV_PKT_DATA_DISPLAYMATRIX);
                let rotation = if sd.is_null() { Rotation::None } else { Rotation::from_matrix((*sd).data.cast()) };
                return Some(TileGrid {
                    width: t.width,
                    height: t.height,
                    coded_width: t.coded_width,
                    coded_height: t.coded_height,
                    offset: (t.horizontal_offset, t.vertical_offset),
                    tiles,
                    rotation,
                });
            }
        }
        None
    }

    /// 只读取列出的流，其余在解封装时直接丢弃
    pub fn keep_only(&mut self, keep: &[usize]) {
        for i in 0..self.streams() {
            // SAFETY: 下标有效，独占引用
            unsafe { (**(*self.ctx).streams.add(i)).discard = if keep.contains(&i) { AVDISCARD_DEFAULT } else { AVDISCARD_ALL } };
        }
    }

    /// 读一个包；文件结束返回 false
    pub fn read(&mut self, packet: &mut Packet) -> Result<bool> {
        packet.unref();
        // SAFETY: 两个指针都有效
        match unsafe { av_read_frame(self.ctx, packet.0) } {
            AVERROR_EOF => Ok(false),
            code => check(code, tr_key!("读取文件失败")).map(|_| true),
        }
    }

    /// 定位到不晚于 `us` 的关键帧
    pub fn seek_us(&mut self, us: i64) -> Result<()> {
        let ts = us + self.start_us();
        // SAFETY: 指针有效
        check(unsafe { avformat_seek_file(self.ctx, -1, i64::MIN, ts, ts, 0) }, tr_key!("定位失败")).map(|_| ())
    }
}

pub struct Stream<'a>(&'a AVStream);

impl Stream<'_> {
    fn par(&self) -> &AVCodecParameters {
        // SAFETY: codecpar 与流同生命周期
        unsafe { &*self.0.codecpar }
    }
    fn kind(&self) -> AVMediaType {
        self.par().codec_type
    }
    pub fn is_video(&self) -> bool {
        self.kind() == AVMEDIA_TYPE_VIDEO
    }
    pub fn is_cover(&self) -> bool {
        self.0.disposition as u32 & AV_DISPOSITION_ATTACHED_PIC != 0
    }
    pub fn width(&self) -> i32 {
        self.par().width
    }
    pub fn height(&self) -> i32 {
        self.par().height
    }
    pub fn codec_id(&self) -> AVCodecID {
        self.par().codec_id
    }
    pub fn codec_name(&self) -> String {
        // SAFETY: 总是返回静态字符串
        unsafe { CStr::from_ptr(avcodec_get_name(self.codec_id())).to_string_lossy().into_owned() }
    }
    pub fn time_base(&self) -> AVRational {
        self.0.time_base
    }
    pub fn avg_fps(&self) -> f64 {
        q2d(self.0.avg_frame_rate)
    }
    pub fn real_fps(&self) -> f64 {
        q2d(self.0.r_frame_rate)
    }
    pub fn frames(&self) -> i64 {
        self.0.nb_frames
    }
    pub fn duration(&self) -> f64 {
        if self.0.duration == NOPTS { 0.0 } else { self.0.duration as f64 * q2d(self.0.time_base) }
    }
    pub fn rotation(&self) -> Rotation {
        let p = self.par();
        // SAFETY: 只读查询
        unsafe {
            let sd = av_packet_side_data_get(p.coded_side_data, p.nb_coded_side_data, AV_PKT_DATA_DISPLAYMATRIX);
            if sd.is_null() || (*sd).size < 36 { Rotation::None } else { Rotation::from_matrix((*sd).data.cast()) }
        }
    }
    /// 像素格式带透明，或 WebM 里 VP8/VP9 的 alpha_mode=1
    pub fn has_alpha(&self) -> bool {
        if pix_fmt_has_alpha(self.par().format) {
            return true;
        }
        // SAFETY: 键为静态字符串；返回的条目与流同生命周期
        unsafe {
            let e = av_dict_get(self.0.metadata, c"alpha_mode".as_ptr(), ptr::null(), 0);
            !e.is_null() && CStr::from_ptr((*e).value).to_bytes().trim_ascii() == b"1"
        }
    }
}

pub fn pix_fmt_has_alpha(format: AVPixelFormat) -> bool {
    // SAFETY: 未知格式返回空指针
    unsafe {
        let d = av_pix_fmt_desc_get(format);
        // 调色板格式不算：是否透明由文件头判断
        !d.is_null() && (*d).flags & AV_PIX_FMT_FLAG_ALPHA as u64 != 0 && (*d).flags & AV_PIX_FMT_FLAG_PAL as u64 == 0
    }
}

// ------------------------------------------------------------------ 解码

#[derive(Debug, PartialEq, Eq)]
pub enum Pull {
    Got,
    /// 需要更多输入
    Again,
    Eof,
}

pub struct Decoder(*mut AVCodecContext);

// SAFETY: 所有权随 Decoder 移动
unsafe impl Send for Decoder {}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: 只释放一次
        unsafe { avcodec_free_context(&mut self.0) }
    }
}

impl Decoder {
    /// `threads` 为 0 时由 FFmpeg 决定
    pub fn new(input: &Input, stream: usize, threads: i32) -> Result<Self> {
        let s = input.stream(stream);
        // SAFETY: 按约定初始化；任何一步失败都由 Drop 释放
        unsafe {
            // FFmpeg 自带的 VP8/VP9 解码器会丢掉透明通道，必须用 libvpx 解码
            let mut codec = ptr::null();
            if s.has_alpha() && s.codec_id() == AV_CODEC_ID_VP9 {
                codec = avcodec_find_decoder_by_name(c"libvpx-vp9".as_ptr());
            } else if s.has_alpha() && s.codec_id() == AV_CODEC_ID_VP8 {
                codec = avcodec_find_decoder_by_name(c"libvpx".as_ptr());
            }
            if codec.is_null() {
                codec = avcodec_find_decoder(s.codec_id());
            }
            if codec.is_null() {
                return Err(Error::new(tr!("不支持的编码 {codec}", codec = s.codec_name()), 0));
            }
            let d = Self(avcodec_alloc_context3(codec));
            if d.0.is_null() {
                return Err(Error::new("decoder", AVERROR_ENOMEM));
            }
            check(avcodec_parameters_to_context(d.0, s.0.codecpar), tr_key!("无法初始化解码器"))?;
            (*d.0).pkt_timebase = s.time_base();
            (*d.0).thread_count = threads;
            check(avcodec_open2(d.0, codec, ptr::null_mut()), tr_key!("无法打开解码器"))?;
            Ok(d)
        }
    }

    /// 送入一个包；None 表示没有更多数据
    pub fn send(&mut self, packet: Option<&Packet>) -> Result<()> {
        // SAFETY: 指针有效；空指针表示冲刷
        match unsafe { avcodec_send_packet(self.0, packet.map_or(ptr::null(), |p| p.0)) } {
            // 个别坏包不影响后面的画面
            code if code >= 0 || code == AVERROR_EOF || code == AVERROR_INVALIDDATA => Ok(()),
            code => Err(Error::new(tr_key!("解码失败"), code)),
        }
    }

    pub fn receive(&mut self, frame: &mut Frame) -> Result<Pull> {
        // SAFETY: 指针有效
        match unsafe { avcodec_receive_frame(self.0, frame.0) } {
            AVERROR_EAGAIN => Ok(Pull::Again),
            AVERROR_EOF => Ok(Pull::Eof),
            AVERROR_INVALIDDATA => Ok(Pull::Again),
            code => check(code, tr_key!("解码失败")).map(|_| Pull::Got),
        }
    }

    pub fn flush(&mut self) {
        // SAFETY: 指针有效
        unsafe { avcodec_flush_buffers(self.0) }
    }

    /// 定位后跳过无需显示的帧时，让解码器省掉不被参考的帧
    pub fn skip_non_ref(&mut self, on: bool) {
        // SAFETY: 独占引用
        unsafe { (*self.0).skip_frame = if on { AVDISCARD_NONREF } else { AVDISCARD_DEFAULT } }
    }
}

const AVERROR_INVALIDDATA: i32 = -0x4144_4E49;

// ------------------------------------------------------------------ 滤镜图

pub enum Source<'a> {
    /// 按这一帧的格式、尺寸、色彩接收画面
    Video { like: &'a Frame, time_base: AVRational },
    /// 按这一帧的格式接收声音
    Audio { like: &'a Frame },
}

/// 滤镜图。描述里的输入叫 `[in0]`、`[in1]`……，输出叫 `[out]`
pub struct Graph {
    graph: *mut AVFilterGraph,
    sources: Vec<*mut AVFilterContext>,
    sink: *mut AVFilterContext,
}

// SAFETY: 所有权随 Graph 移动
unsafe impl Send for Graph {}

impl Drop for Graph {
    fn drop(&mut self) {
        // SAFETY: 滤镜上下文归图所有，一并释放
        unsafe { avfilter_graph_free(&mut self.graph) }
    }
}

impl Graph {
    pub fn new(description: &str, inputs: &[Source<'_>], threads: i32) -> Result<Self> {
        let audio = matches!(inputs.first(), Some(Source::Audio { .. }));
        // SAFETY: 按 FFmpeg 约定构图；失败时 g 的 Drop 释放整张图，inouts 由本函数释放
        unsafe {
            let mut g = Self { graph: avfilter_graph_alloc(), sources: Vec::new(), sink: ptr::null_mut() };
            if g.graph.is_null() {
                return Err(Error::new("filter", AVERROR_ENOMEM));
            }
            (*g.graph).nb_threads = threads;

            let mut outputs: *mut AVFilterInOut = ptr::null_mut();
            for (i, input) in inputs.iter().enumerate().rev() {
                let name = cstr(&format!("in{i}"));
                let filter = avfilter_get_by_name(if audio { c"abuffer".as_ptr() } else { c"buffer".as_ptr() });
                let ctx = avfilter_graph_alloc_filter(g.graph, filter, name.as_ptr());
                let par = av_buffersrc_parameters_alloc();
                if ctx.is_null() || par.is_null() {
                    return Err(Error::new("filter", AVERROR_ENOMEM));
                }
                match input {
                    Source::Video { like, time_base } => {
                        let f = like.raw();
                        (*par).format = f.format;
                        (*par).width = f.width;
                        (*par).height = f.height;
                        (*par).time_base = *time_base;
                        (*par).sample_aspect_ratio = f.sample_aspect_ratio;
                        (*par).color_space = f.colorspace;
                        (*par).color_range = f.color_range;
                    }
                    Source::Audio { like } => {
                        let f = like.raw();
                        (*par).format = f.format;
                        (*par).sample_rate = f.sample_rate;
                        (*par).time_base = AVRational { num: 1, den: f.sample_rate };
                        av_channel_layout_copy(&mut (*par).ch_layout, &f.ch_layout);
                    }
                }
                let code = av_buffersrc_parameters_set(ctx, par);
                av_channel_layout_uninit(&mut (*par).ch_layout);
                av_free(par.cast());
                check(code, tr_key!("滤镜输入参数无效"))?;
                check(avfilter_init_str(ctx, ptr::null()), tr_key!("无法初始化滤镜输入"))?;
                g.sources.insert(0, ctx);

                let io = avfilter_inout_alloc();
                (*io).name = av_strdup(name.as_ptr());
                (*io).filter_ctx = ctx;
                (*io).pad_idx = 0;
                (*io).next = outputs;
                outputs = io;
            }
            let sink = avfilter_get_by_name(if audio { c"abuffersink".as_ptr() } else { c"buffersink".as_ptr() });
            let mut code = avfilter_graph_create_filter(&mut g.sink, sink, c"out".as_ptr(), ptr::null(), ptr::null_mut(), g.graph);
            let mut ends = avfilter_inout_alloc();
            (*ends).name = av_strdup(c"out".as_ptr());
            (*ends).filter_ctx = g.sink;
            (*ends).pad_idx = 0;
            (*ends).next = ptr::null_mut();
            if code >= 0 {
                let text = cstr(description);
                code = avfilter_graph_parse_ptr(g.graph, text.as_ptr(), &mut ends, &mut outputs, ptr::null_mut());
            }
            avfilter_inout_free(&mut ends);
            avfilter_inout_free(&mut outputs);
            check(code, tr_key!("滤镜描述无效"))?;
            check(avfilter_graph_config(g.graph, ptr::null_mut()), tr_key!("滤镜图配置失败"))?;
            Ok(g)
        }
    }

    /// 送入一帧（增加引用，不拷贝）；None 表示这一路结束
    pub fn push(&mut self, input: usize, frame: Option<&Frame>) -> Result<()> {
        // SAFETY: KEEP_REF 让 FFmpeg 自己增加引用，传入的帧保持不变
        let code = unsafe {
            av_buffersrc_add_frame_flags(self.sources[input], frame.map_or(ptr::null_mut(), |f| f.0), AV_BUFFERSRC_FLAG_KEEP_REF as c_int)
        };
        if code == AVERROR_EOF { Ok(()) } else { check(code, tr_key!("滤镜处理失败")).map(|_| ()) }
    }

    pub fn pull(&mut self, frame: &mut Frame) -> Result<Pull> {
        // SAFETY: 指针有效；取帧前先清空旧引用
        match unsafe {
            av_frame_unref(frame.0);
            av_buffersink_get_frame(self.sink, frame.0)
        } {
            AVERROR_EAGAIN => Ok(Pull::Again),
            AVERROR_EOF => Ok(Pull::Eof),
            code => check(code, tr_key!("滤镜处理失败")).map(|_| Pull::Got),
        }
    }

    pub fn time_base(&self) -> AVRational {
        // SAFETY: sink 有效
        unsafe { av_buffersink_get_time_base(self.sink) }
    }
}

// ------------------------------------------------------------------ 编码与封装

pub struct VideoEncoder {
    ctx: *mut AVCodecContext,
    // 第二遍要在编码期间一直有效
    _stats: Option<CString>,
}

// SAFETY: 所有权随 VideoEncoder 移动
unsafe impl Send for VideoEncoder {}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        // SAFETY: stats_in 指向 Rust 分配的内存，先摘掉再释放上下文
        unsafe {
            (*self.ctx).stats_in = ptr::null_mut();
            avcodec_free_context(&mut self.ctx)
        }
    }
}

pub enum Pass {
    Single,
    First,
    Second(String),
}

pub struct EncoderSpec<'a> {
    pub codec: &'a CStr,
    pub format: AVPixelFormat,
    pub width: i32,
    pub height: i32,
    pub fps: AVRational,
    pub bitrate: i64,
    pub gop: i32,
    pub threads: i32,
    pub options: Vec<(&'a str, String)>,
    pub pass: Pass,
}

impl VideoEncoder {
    pub fn new(spec: EncoderSpec<'_>) -> Result<Self> {
        // SAFETY: 按约定初始化；失败由 Drop 释放
        unsafe {
            let codec = avcodec_find_encoder_by_name(spec.codec.as_ptr());
            if codec.is_null() {
                return Err(Error::new(tr!("缺少编码器 {codec}", codec = spec.codec.to_string_lossy()), 0));
            }
            let mut flags = AV_CODEC_FLAG_GLOBAL_HEADER;
            let stats = match spec.pass {
                Pass::Single => None,
                Pass::First => {
                    flags |= AV_CODEC_FLAG_PASS1;
                    None
                }
                Pass::Second(stats) => {
                    flags |= AV_CODEC_FLAG_PASS2;
                    Some(cstr(&stats))
                }
            };
            let ctx = avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err(Error::new("encoder", AVERROR_ENOMEM));
            }
            let e = Self { ctx, _stats: stats };
            let c = &mut *ctx;
            c.width = spec.width;
            c.height = spec.height;
            c.pix_fmt = spec.format;
            c.time_base = AVRational { num: spec.fps.den, den: spec.fps.num };
            c.framerate = spec.fps;
            c.bit_rate = spec.bitrate;
            c.gop_size = spec.gop;
            c.keyint_min = spec.gop;
            c.thread_count = spec.threads;
            c.colorspace = AVCOL_SPC_BT709;
            c.color_primaries = AVCOL_PRI_BT709;
            c.color_trc = AVCOL_TRC_BT709;
            c.color_range = AVCOL_RANGE_MPEG;
            c.flags |= flags as c_int;
            if let Some(s) = &e._stats {
                c.stats_in = s.as_ptr() as *mut _;
            }
            let mut options = Dict::new(&spec.options);
            check(avcodec_open2(ctx, codec, &mut options.0), tr_key!("无法打开编码器"))?;
            Ok(e)
        }
    }

    pub fn send(&mut self, frame: Option<&Frame>) -> Result<()> {
        // SAFETY: 指针有效；空指针表示冲刷
        check(unsafe { avcodec_send_frame(self.ctx, frame.map_or(ptr::null(), |f| f.0)) }, tr_key!("编码失败")).map(|_| ())
    }

    pub fn receive(&mut self, packet: &mut Packet) -> Result<Pull> {
        // SAFETY: 指针有效
        match unsafe { avcodec_receive_packet(self.ctx, packet.0) } {
            AVERROR_EAGAIN => Ok(Pull::Again),
            AVERROR_EOF => Ok(Pull::Eof),
            code => check(code, tr_key!("编码失败")).map(|_| Pull::Got),
        }
    }

    /// 第一遍产生的统计信息，每次取包后收集
    pub fn take_stats(&mut self, into: &mut String) {
        // SAFETY: stats_out 为空或以 0 结尾
        unsafe {
            let p = (*self.ctx).stats_out;
            if !p.is_null() {
                into.push_str(&CStr::from_ptr(p).to_string_lossy());
                *p = 0;
            }
        }
    }
}

/// 单条或多条流的输出文件
pub struct Output {
    ctx: *mut AVFormatContext,
    started: bool,
}

// SAFETY: 所有权随 Output 移动
unsafe impl Send for Output {}

impl Drop for Output {
    fn drop(&mut self) {
        // SAFETY: pb 由 avio_open 打开；avio_closep 接受空指针
        unsafe {
            if !(*self.ctx).pb.is_null() {
                avio_closep(&mut (*self.ctx).pb);
            }
            avformat_free_context(self.ctx);
        }
    }
}

impl Output {
    /// `format` 为 None 时按扩展名决定封装
    pub fn create(path: &Path, format: Option<&CStr>) -> Result<Self> {
        let url = cstr(&path.to_string_lossy());
        // SAFETY: 按约定初始化
        unsafe {
            let mut ctx = ptr::null_mut();
            check(
                avformat_alloc_output_context2(&mut ctx, ptr::null(), format.map_or(ptr::null(), |f| f.as_ptr()), url.as_ptr()),
                tr_key!("无法创建输出文件"),
            )?;
            let o = Self { ctx, started: false };
            check(avio_open(&mut (*ctx).pb, url.as_ptr(), AVIO_FLAG_WRITE as c_int), tr_key!("无法写入输出文件"))?;
            Ok(o)
        }
    }

    pub fn add_encoded(&mut self, encoder: &VideoEncoder) -> Result<usize> {
        // SAFETY: 编码器已打开，参数完整
        unsafe {
            let s = avformat_new_stream(self.ctx, ptr::null());
            if s.is_null() {
                return Err(Error::new("stream", AVERROR_ENOMEM));
            }
            check(avcodec_parameters_from_context((*s).codecpar, encoder.ctx), tr_key!("输出参数无效"))?;
            (*s).time_base = (*encoder.ctx).time_base;
            (*s).avg_frame_rate = (*encoder.ctx).framerate;
            Ok((*s).index as usize)
        }
    }

    /// 原样复制一条输入流
    pub fn add_copy(&mut self, input: &Input, stream: usize) -> Result<usize> {
        let src = input.stream(stream);
        // SAFETY: 两端指针有效；codec_tag 清零让封装器自己选
        unsafe {
            let s = avformat_new_stream(self.ctx, ptr::null());
            if s.is_null() {
                return Err(Error::new("stream", AVERROR_ENOMEM));
            }
            check(avcodec_parameters_copy((*s).codecpar, src.0.codecpar), tr_key!("输出参数无效"))?;
            (*(*s).codecpar).codec_tag = 0;
            (*s).time_base = src.0.time_base;
            (*s).disposition = src.0.disposition;
            av_dict_copy(&mut (*s).metadata, src.0.metadata, 0);
            Ok((*s).index as usize)
        }
    }

    /// 容器支持的话写入透明标记
    pub fn set_stream_tag(&mut self, stream: usize, key: &str, value: &str) {
        let (k, v) = (cstr(key), cstr(value));
        // SAFETY: 下标由 add_* 返回
        unsafe { av_dict_set(&mut (**(*self.ctx).streams.add(stream)).metadata, k.as_ptr(), v.as_ptr(), 0) };
    }

    pub fn start(&mut self) -> Result<()> {
        // SAFETY: 流已添加完
        check(unsafe { avformat_write_header(self.ctx, ptr::null_mut()) }, tr_key!("无法写入文件头"))?;
        self.started = true;
        Ok(())
    }

    /// 写一个包，时间戳从 `time_base` 换算到输出流，并整体减去 `offset_us`
    pub fn write(&mut self, packet: &mut Packet, stream: usize, time_base: AVRational, offset_us: i64) -> Result<()> {
        // SAFETY: 下标由 add_* 返回；av_interleaved_write_frame 接管包里的引用
        unsafe {
            let out = **(*self.ctx).streams.add(stream);
            let p = &mut *packet.0;
            if offset_us != 0 {
                let off = av_rescale_q(offset_us, TIME_BASE_Q, time_base);
                for ts in [&mut p.pts, &mut p.dts] {
                    if *ts != NOPTS {
                        *ts -= off;
                    }
                }
            }
            av_packet_rescale_ts(p, time_base, out.time_base);
            p.stream_index = stream as c_int;
            p.pos = -1;
            check(av_interleaved_write_frame(self.ctx, p), tr_key!("写入文件失败")).map(|_| ())
        }
    }

    pub fn finish(self) -> Result<()> {
        if self.started {
            // SAFETY: 已写过文件头
            check(unsafe { av_write_trailer(self.ctx) }, tr_key!("写入文件失败"))?;
        }
        // SAFETY: 关闭时会刷新缓冲，磁盘写满在这里才会报错
        check(unsafe { avio_closep(&mut (*self.ctx).pb) }, tr_key!("写入文件失败")).map(|_| ())
    }
}

impl Packet {
    /// 时间戳（秒），以给定时间基换算
    pub fn pts_us(&self, time_base: AVRational) -> Option<i64> {
        // SAFETY: 指针有效
        unsafe {
            let p = &*self.0;
            let ts = if p.pts != NOPTS { p.pts } else { p.dts };
            (ts != NOPTS).then(|| av_rescale_q(ts, time_base, TIME_BASE_Q))
        }
    }
    pub fn is_key(&self) -> bool {
        // SAFETY: 指针有效
        unsafe { (*self.0).flags as u32 & AV_PKT_FLAG_KEY != 0 }
    }
}
