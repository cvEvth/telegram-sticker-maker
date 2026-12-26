use std::env;

fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("界面文件编译失败");

    // 发版时用标签里的版本号，平时用 Cargo.toml 里的
    println!("cargo:rerun-if-env-changed=TSM_VERSION");
    let version = env::var("TSM_VERSION").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| env::var("CARGO_PKG_VERSION").unwrap());
    println!("cargo:rustc-env=TSM_VERSION={version}");

    match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("windows") => windows_resource(&version),
        // FFmpeg 的库放在 .app/Contents/Frameworks；直接运行 target 里的程序时用 FFMPEG_ROOT
        Ok("macos") => {
            println!("cargo:rustc-link-arg-bins=-Wl,-rpath,@executable_path/../Frameworks");
            println!("cargo:rerun-if-env-changed=FFMPEG_ROOT");
            if env::var("PROFILE").as_deref() == Ok("debug")
                && let Ok(root) = env::var("FFMPEG_ROOT")
            {
                println!("cargo:rustc-link-arg-bins=-Wl,-rpath,{root}/lib");
            }
        }
        _ => {}
    }
}

/// 程序图标和“属性 → 详细信息”里的版本
#[cfg(windows)]
fn windows_resource(version: &str) {
    println!("cargo:rerun-if-changed=../../resources/icons/app.ico");
    let numbers: Vec<u64> = version.split('.').filter_map(|p| p.parse().ok()).collect();
    let packed = (0..4).fold(0, |all, i| all << 16 | numbers.get(i).copied().unwrap_or(0));
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("../../resources/icons/app.ico")
        .set("ProductName", "Telegram Sticker Maker")
        .set("FileDescription", "Telegram Sticker Maker")
        .set("CompanyName", "cvEvth")
        .set("InternalName", "TelegramStickerMaker")
        .set("OriginalFilename", "TelegramStickerMaker.exe")
        .set("LegalCopyright", "GPL-3.0")
        .set("FileVersion", version)
        .set("ProductVersion", version)
        .set_version_info(winresource::VersionInfo::FILEVERSION, packed)
        .set_version_info(winresource::VersionInfo::PRODUCTVERSION, packed);
    resource.compile().expect("写入程序图标失败");
}

#[cfg(not(windows))]
fn windows_resource(_: &str) {}
