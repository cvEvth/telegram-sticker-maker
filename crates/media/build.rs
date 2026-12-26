//! 链接 FFmpeg 共享库（FFMPEG_ROOT 指向含 bin / include / lib 的目录）。

use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-env-changed=FFMPEG_ROOT");
    println!("cargo:rerun-if-changed=ffi");
    let root = PathBuf::from(env::var("FFMPEG_ROOT").expect("请把 FFMPEG_ROOT 设为 FFmpeg 开发包目录"));
    println!("cargo:rustc-link-search=native={}", root.join("lib").display());
    for lib in ["avcodec", "avfilter", "avformat", "avutil", "swresample", "swscale"] {
        println!("cargo:rustc-link-lib=dylib={lib}");
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        link_dlls(&root.join("bin"));
    } else {
        generate_bindings(&root);
    }
}

/// 让程序和测试编译完就能运行：DLL 链接到程序旁边，测试则从 OUT_DIR 找
fn link_dlls(bin: &Path) {
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    // cargo 运行测试时，会把 target 目录内的链接路径加进 PATH
    println!("cargo:rustc-link-search=native={}", out.display());
    let profile = out.ancestors().find(|p| p.file_name().is_some_and(|n| n == "build")).and_then(Path::parent);
    for entry in fs::read_dir(bin).into_iter().flatten().flatten() {
        let (path, name) = (entry.path(), entry.file_name());
        if path.extension().is_none_or(|e| !e.eq_ignore_ascii_case("dll")) || name.to_string_lossy().starts_with("avdevice") {
            continue;
        }
        for dir in [Some(out.as_path()), profile].into_iter().flatten() {
            let to = dir.join(&name);
            let len = |p: &Path| fs::metadata(p).ok().map(|m| m.len());
            if len(&to) != len(&path) {
                let _ = fs::remove_file(&to);
                // 同一个盘用硬链接，不多占空间
                if fs::hard_link(&path, &to).is_err() {
                    let _ = fs::copy(&path, &to);
                }
            }
        }
    }
}

// Windows 用仓库里预先生成的绑定，不需要 libclang；其他平台在编译时生成
#[cfg(not(windows))]
fn generate_bindings(root: &Path) {
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("bindings.rs");
    bindgen::Builder::default()
        .header("ffi/wrapper.h")
        .clang_arg(format!("-I{}", root.join("include").display()))
        .allowlist_function("(av_|avcodec_|avformat_|avfilter_|avio_|sws_|swr_|swscale_).*")
        .allowlist_type("(AV|Sws|Swr).*")
        .allowlist_var("(AV|SWS|SWR|FF_|LIBAV).*")
        .blocklist_function("av_vlog|av_log_default_callback|av_log_format_line.*|av_vbprintf")
        .default_enum_style(bindgen::EnumVariation::Consts)
        .prepend_enum_name(false)
        .layout_tests(false)
        .generate_comments(false)
        .generate()
        .expect("生成 FFmpeg 绑定失败")
        .write_to_file(out)
        .unwrap();
}

#[cfg(windows)]
fn generate_bindings(_: &Path) {}
