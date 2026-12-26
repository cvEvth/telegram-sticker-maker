//! 与操作系统打交道的零碎。

use std::path::Path;
use std::process::Command;

#[cfg(windows)]
mod imp {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;

    use windows_sys::Win32::System::{Power, Registry, Threading};
    use windows_sys::Win32::UI::{Shell, WindowsAndMessaging as Wm};

    use super::*;

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain([0]).collect()
    }

    pub fn open(target: &std::ffi::OsStr) {
        let target = wide(target);
        // SAFETY: 字符串以 0 结尾，其余参数允许为空
        unsafe {
            Shell::ShellExecuteW(
                std::ptr::null_mut(),
                std::ptr::null(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                Wm::SW_SHOWNORMAL,
            )
        };
    }

    pub fn reveal(file: &Path) {
        // explorer 自己解析命令行，路径必须写成 /select,"路径"
        let arg = format!("/select,\"{}\"", file.to_string_lossy().replace('/', "\\"));
        let _ = Command::new("explorer.exe").raw_arg(arg).spawn();
    }

    pub fn system_is_dark() -> bool {
        let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize".as_ref());
        let name = wide("AppsUseLightTheme".as_ref());
        let (mut value, mut size) = (1u32, 4u32);
        // SAFETY: 缓冲区大小与类型一致
        let status = unsafe {
            Registry::RegGetValueW(
                Registry::HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                Registry::RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&raw mut value).cast(),
                &mut size,
            )
        };
        status == 0 && value == 0
    }

    pub fn wants_motion() -> bool {
        let mut on = 1i32;
        // SAFETY: 参数要求一个 BOOL 指针
        unsafe { Wm::SystemParametersInfoW(Wm::SPI_GETCLIENTAREAANIMATION, 0, (&raw mut on).cast(), 0) };
        on != 0
    }

    pub fn prefer_ui_thread() {
        // SAFETY: 只影响当前线程
        unsafe { Threading::SetThreadPriority(Threading::GetCurrentThread(), Threading::THREAD_PRIORITY_ABOVE_NORMAL) };
    }

    pub fn keep_awake(on: bool) {
        let flags = if on { Power::ES_CONTINUOUS | Power::ES_SYSTEM_REQUIRED } else { Power::ES_CONTINUOUS };
        // SAFETY: 无指针参数
        unsafe { Power::SetThreadExecutionState(flags) };
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;

    pub fn open(target: &std::ffi::OsStr) {
        let _ = Command::new("open").arg(target).spawn();
    }
    pub fn reveal(file: &Path) {
        let _ = Command::new("open").arg("-R").arg(file).spawn();
    }
    fn default_is(domain: &str, key: &str, value: &str) -> bool {
        Command::new("defaults")
            .args(["read", domain, key])
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == value)
    }
    pub fn system_is_dark() -> bool {
        default_is("-g", "AppleInterfaceStyle", "Dark")
    }
    pub fn wants_motion() -> bool {
        !default_is("com.apple.universalaccess", "reduceMotion", "1")
    }
    pub fn prefer_ui_thread() {}
    pub fn keep_awake(_: bool) {}
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use super::*;

    pub fn open(target: &std::ffi::OsStr) {
        let _ = Command::new("xdg-open").arg(target).spawn();
    }
    pub fn reveal(file: &Path) {
        if let Some(dir) = file.parent() {
            open(dir.as_os_str());
        }
    }
    pub fn system_is_dark() -> bool {
        false
    }
    pub fn wants_motion() -> bool {
        true
    }
    pub fn prefer_ui_thread() {}
    pub fn keep_awake(_: bool) {}
}

pub use imp::{keep_awake, prefer_ui_thread, reveal, system_is_dark, wants_motion};

/// 用默认程序打开文件夹或文件
pub fn open_path(path: &Path) {
    imp::open(path.as_os_str());
}

pub fn open_url(url: &str) {
    imp::open(url.as_ref());
}

pub fn system_language() -> tsm_core::i18n::Lang {
    tsm_core::i18n::Lang::from_locale(&locale())
}

#[cfg(windows)]
fn locale() -> String {
    let mut buffer = [0u16; 85];
    // SAFETY: 传入的长度就是缓冲区长度
    let n = unsafe { windows_sys::Win32::Globalization::GetUserDefaultLocaleName(buffer.as_mut_ptr(), buffer.len() as i32) };
    String::from_utf16_lossy(&buffer[..(n.max(1) - 1) as usize])
}

#[cfg(not(windows))]
fn locale() -> String {
    if cfg!(target_os = "macos")
        && let Ok(o) = Command::new("defaults").args(["read", "-g", "AppleLocale"]).output()
        && o.status.success()
    {
        return String::from_utf8_lossy(&o.stdout).trim().to_owned();
    }
    std::env::var("LANG").unwrap_or_default()
}
