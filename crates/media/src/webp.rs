//! libwebp：动态 WebP 的解码（FFmpeg 不支持）和编码，静态 WebP 编码。

use std::mem::MaybeUninit;

use libwebp_sys as w;

use crate::av::{Error, Frame, Result};
use crate::ffi::AV_PIX_FMT_RGBA;
use csm_core::image_headers::DEFAULT_FRAME_MS;
use csm_core::model::Size;

/// 逐帧解码的动图
pub struct Animation {
    // 解码器引用这块内存，必须比它活得久
    _bytes: Vec<u8>,
    decoder: *mut w::WebPAnimDecoder,
    size: (i32, i32),
    prev_ms: i32,
    clock_ms: i64,
}

// SAFETY: 解码器不依赖创建它的线程，所有方法都要求独占引用
unsafe impl Send for Animation {}

impl Drop for Animation {
    fn drop(&mut self) {
        // SAFETY: 指针由 WebPAnimDecoderNew 得到，只释放一次
        unsafe { w::WebPAnimDecoderDelete(self.decoder) }
    }
}

fn bad() -> Error {
    Error::new(csm_core::tr!("无法解码动态 WebP"), 0)
}

impl Animation {
    pub fn open(path: &std::path::Path) -> Result<Self> {
        let bytes = std::fs::read(path).map_err(|e| Error::new(e.to_string(), 0))?;
        // SAFETY: 按 libwebp 约定初始化选项；bytes 移入结构体后堆地址不变
        unsafe {
            let mut options = MaybeUninit::<w::WebPAnimDecoderOptions>::uninit();
            if w::WebPAnimDecoderOptionsInit(options.as_mut_ptr()) == 0 {
                return Err(bad());
            }
            let mut options = options.assume_init();
            options.color_mode = w::MODE_RGBA;
            options.use_threads = 1;
            let data = w::WebPData { bytes: bytes.as_ptr(), size: bytes.len() };
            let decoder = w::WebPAnimDecoderNew(&data, &options);
            if decoder.is_null() {
                return Err(bad());
            }
            let mut anim = Self { _bytes: bytes, decoder, size: (0, 0), prev_ms: 0, clock_ms: 0 };
            let mut info = MaybeUninit::<w::WebPAnimInfo>::zeroed().assume_init();
            if w::WebPAnimDecoderGetInfo(decoder, &mut info) == 0 || info.frame_count == 0 {
                return Err(bad());
            }
            anim.size = (info.canvas_width as i32, info.canvas_height as i32);
            Ok(anim)
        }
    }

    pub fn rewind(&mut self) {
        // SAFETY: 指针有效
        unsafe { w::WebPAnimDecoderReset(self.decoder) };
        (self.prev_ms, self.clock_ms) = (0, 0);
    }

    /// 下一帧：(画面, 起始毫秒, 结束毫秒)
    pub fn next_frame(&mut self) -> Result<Option<(Frame, i64, i64)>> {
        // SAFETY: 返回的画面指向解码器内部缓冲区，立即复制出来
        unsafe {
            if w::WebPAnimDecoderHasMoreFrames(self.decoder) == 0 {
                return Ok(None);
            }
            let (mut rgba, mut end) = (std::ptr::null_mut(), 0);
            if w::WebPAnimDecoderGetNext(self.decoder, &mut rgba, &mut end) == 0 {
                return Err(bad());
            }
            let (width, height) = self.size;
            let pixels = std::slice::from_raw_parts(rgba, width as usize * height as usize * 4);
            let frame = Frame::from_packed(AV_PIX_FMT_RGBA, width, height, 4, pixels);
            let shown = i64::from(end - self.prev_ms);
            self.prev_ms = end;
            let from = self.clock_ms;
            self.clock_ms += if shown > 0 { shown } else { DEFAULT_FRAME_MS };
            Ok(Some((frame, from, self.clock_ms)))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// `effort` 0 最快，6 最小
    Lossless {
        effort: i32,
    },
    NearLossless {
        level: i32,
    },
    Lossy {
        quality: f32,
    },
}

extern "C" fn memory_write(data: *const u8, size: usize, picture: *const w::WebPPicture) -> std::ffi::c_int {
    // SAFETY: 只由 WebPEncode 回调，参数由它保证有效
    unsafe { w::WebPMemoryWrite(data, size, picture) }
}

/// 把紧密排列的 RGBA 编码为 WebP
pub fn encode(rgba: &[u8], width: i32, height: i32, mode: Mode) -> Result<Vec<u8>> {
    assert!(rgba.len() >= width as usize * height as usize * 4);
    let fail = |code: i32| Error::new(csm_core::tr!("WebP 编码失败（{code}）", code = code), 0);
    // SAFETY: 按 libwebp 约定初始化；picture 和 writer 在所有分支都会释放
    unsafe {
        let mut config = MaybeUninit::<w::WebPConfig>::zeroed().assume_init();
        if w::WebPConfigInit(&mut config) == 0 {
            return Err(fail(-1));
        }
        config.thread_level = 1;
        match mode {
            Mode::Lossless { effort } => {
                config.lossless = 1;
                config.method = effort;
                config.quality = if effort >= 6 { 100.0 } else { 40.0 };
            }
            Mode::NearLossless { level } => {
                config.lossless = 1;
                config.near_lossless = level;
                config.method = 4;
                config.quality = 75.0;
            }
            Mode::Lossy { quality } => {
                config.quality = quality;
                config.method = 5;
                config.alpha_quality = 100;
                config.use_sharp_yuv = 1;
            }
        }
        let mut picture = MaybeUninit::<w::WebPPicture>::zeroed().assume_init();
        if w::WebPPictureInit(&mut picture) == 0 {
            return Err(fail(-1));
        }
        picture.use_argb = 1;
        picture.width = width;
        picture.height = height;
        if w::WebPPictureImportRGBA(&mut picture, rgba.as_ptr(), width * 4) == 0 {
            w::WebPPictureFree(&mut picture);
            return Err(fail(-1));
        }
        let mut writer = MaybeUninit::<w::WebPMemoryWriter>::zeroed().assume_init();
        w::WebPMemoryWriterInit(&mut writer);
        picture.writer = Some(memory_write);
        picture.custom_ptr = (&raw mut writer).cast();
        let ok = w::WebPEncode(&config, &mut picture) != 0;
        let code = picture.error_code as i32;
        let out = if ok { std::slice::from_raw_parts(writer.mem, writer.size).to_vec() } else { Vec::new() };
        w::WebPPictureFree(&mut picture);
        w::WebPMemoryWriterClear(&mut writer);
        if ok { Ok(out) } else { Err(fail(code)) }
    }
}

/// 编码动态 WebP
pub struct AnimationEncoder {
    encoder: *mut w::WebPAnimEncoder,
    config: w::WebPConfig,
    size: Size,
}

impl Drop for AnimationEncoder {
    fn drop(&mut self) {
        // SAFETY: 指针由 WebPAnimEncoderNew 得到，只释放一次
        unsafe { w::WebPAnimEncoderDelete(self.encoder) }
    }
}

impl AnimationEncoder {
    pub fn new(size: Size, quality: f32) -> Result<Self> {
        let fail = || Error::new(csm_core::tr!("WebP 编码失败（{code}）", code = -1), 0);
        // SAFETY: 按 libwebp 约定初始化
        unsafe {
            let mut config = MaybeUninit::<w::WebPConfig>::zeroed().assume_init();
            let mut options = MaybeUninit::<w::WebPAnimEncoderOptions>::zeroed().assume_init();
            if w::WebPConfigInit(&mut config) == 0 || w::WebPAnimEncoderOptionsInit(&mut options) == 0 {
                return Err(fail());
            }
            config.quality = quality;
            // 再高要慢几倍，体积只小百分之几
            config.method = 3;
            config.thread_level = 1;
            let encoder = w::WebPAnimEncoderNew(size.w, size.h, &options);
            if encoder.is_null() { Err(fail()) } else { Ok(Self { encoder, config, size }) }
        }
    }

    /// 加一帧，从 `at` 毫秒开始显示
    pub fn add(&mut self, rgba: &[u8], at: i32) -> Result<()> {
        assert!(rgba.len() >= self.size.w as usize * self.size.h as usize * 4);
        // SAFETY: 像素数量已核对；picture 在所有分支都会释放
        unsafe {
            let mut picture = MaybeUninit::<w::WebPPicture>::zeroed().assume_init();
            let mut ok = w::WebPPictureInit(&mut picture) != 0;
            picture.use_argb = 1;
            (picture.width, picture.height) = (self.size.w, self.size.h);
            ok = ok
                && w::WebPPictureImportRGBA(&mut picture, rgba.as_ptr(), self.size.w * 4) != 0
                && w::WebPAnimEncoderAdd(self.encoder, &mut picture, at, &self.config) != 0;
            let code = picture.error_code as i32;
            w::WebPPictureFree(&mut picture);
            if ok { Ok(()) } else { Err(Error::new(csm_core::tr!("WebP 编码失败（{code}）", code = code), 0)) }
        }
    }

    /// `end`：最后一帧显示到第几毫秒
    pub fn finish(self, end: i32) -> Result<Vec<u8>> {
        // SAFETY: 空帧表示结束；取出的数据复制后立即释放
        unsafe {
            let mut data = w::WebPData { bytes: std::ptr::null(), size: 0 };
            let ok = w::WebPAnimEncoderAdd(self.encoder, std::ptr::null_mut(), end, std::ptr::null()) != 0
                && w::WebPAnimEncoderAssemble(self.encoder, &mut data) != 0;
            let out = if ok { std::slice::from_raw_parts(data.bytes, data.size).to_vec() } else { Vec::new() };
            w::WebPFree(data.bytes.cast_mut().cast());
            if ok { Ok(out) } else { Err(Error::new(csm_core::tr!("WebP 编码失败（{code}）", code = -1), 0)) }
        }
    }
}
