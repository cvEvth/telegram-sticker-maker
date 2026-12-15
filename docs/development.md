# 开发指南

技术栈：C++20 · Qt 6.8 Widgets / Multimedia · FFmpeg 8.1（LGPL 共享库）· libwebp · libzip · CMake + Ninja + vcpkg。
支持 Windows 和 macOS 构建（见「macOS 构建与打包」）；Linux 未验证。

版本改动见 [CHANGELOG.md](../CHANGELOG.md)。

## 环境

| 依赖 | 说明 |
|---|---|
| Visual Studio 2022 Build Tools | 勾选「使用 C++ 的桌面开发」，包含 CMake 与 Ninja |
| Qt 6.8（MSVC 2022 64 位） | 需要 Qt Multimedia、Qt Image Formats 和 Qt Tools（lrelease 编译翻译）；`QT_ROOT` 指向安装目录，如 `D:\Qt\6.8.3\msvc2022_64` |
| FFmpeg 8.1 LGPL 共享库 | [BtbN 构建](https://github.com/BtbN/FFmpeg-Builds/releases) 的 `ffmpeg-n8.1-latest-win64-lgpl-shared-8.1.zip`；`FFMPEG_ROOT` 指向解压目录 |
| vcpkg | `VCPKG_ROOT` 指向 vcpkg 目录；libwebp、libzip 按 `vcpkg.json` 自动安装 |
| Inno Setup 6（可选） | 仅打安装程序时需要；`ISCC` 指向 `ISCC.exe` |

`scripts\build.bat` 内置作者机器的默认路径，同名环境变量优先。

## 构建与测试

```bat
scripts\build.bat              :: dev（RelWithDebInfo）
scripts\build.bat dev test     :: 构建并运行全部测试
scripts\build.bat release      :: Release
scripts\build.bat release test
```

产物在 `build\<预设>\bin\`。构建时自动部署 Qt 与 FFmpeg 运行库，`TelegramStickerMaker.exe` 可直接运行。

测试分三类：

- `tst_core` / `tst_plan` / `tst_editor`：规则单元测试（命名、画质规划、裁切计算、时间轴等）
- `tst_media` / `tst_convert` / `tst_export` / `tst_ai`：用 FFmpeg 生成素材，测试解析、转换、导入导出和 AI 请求（本机模拟接口）
- `tst_editor_ui` / `tst_mainlist_ui`：打开真实窗口，模拟点击和按键。设置 `TSM_SNAPSHOT_DIR` 时将界面截图保存到该目录；`TSM_THEME=light` 时用浅色主题（默认深色）

### 重新生成 README 截图

`tst_readme_shots` 默认跳过。准备一个含 4 段短视频的目录，然后运行：

```bat
set TSM_README_MEDIA=D:\素材目录
set TSM_SNAPSHOT_DIR=D:\Code\s\docs\screenshots
build\dev\bin\tst_readme_shots.exe
```

程序转换这些素材，保存 `main-window.png`、`editor.png`、`done-dialog.png`。`TSM_README_LANG=en` 或 `ru` 切换界面语言，`TSM_THEME=light` 使用浅色主题。输出目录和数据目录临时建在 `TSM_README_ROOT` 下（默认 `D:\StickerDemo`，须为不存在的目录），截图中不含个人路径，结束后自动删除。

## 打包

```bat
powershell -ExecutionPolicy Bypass -File scripts\package.ps1
```

在 `dist\` 下生成：

- `TelegramStickerMaker-<版本>-win64.zip`：便携版，含 VC++ 运行库与第三方许可证
- `TelegramStickerMaker-<版本>-win64-setup.exe`：Inno Setup 安装程序，默认按当前用户安装，无需管理员权限；找不到 `ISCC.exe` 时跳过

版本号取自 `CMakeLists.txt` 中的 `set(TSM_VERSION x.y.z)`，可用环境变量 `TSM_VERSION` 覆盖。

## macOS 构建与打包

macOS 使用同一 CMake 工程生成 `.app`：`scripts/build-macos.sh` 构建，`scripts/package-macos.sh` 打包 DMG。

| 依赖 | 说明 |
|---|---|
| Xcode Command Line Tools | 提供 clang 与 SDK |
| CMake 3.25+、Ninja | `brew install cmake ninja` |
| Qt 6.8 macOS kit | 需要 Qt Multimedia、Qt Image Formats；`QT_ROOT` 指向 `Qt/6.8.x/macos` |
| libwebp、libzip | `TSM_DEPS_PREFIX` 指向含 `WebPConfig.cmake`、`libzip-config.cmake` 的前缀（vcpkg 为 `$VCPKG_ROOT/installed/arm64-osx`） |
| FFmpeg 8.x | 需包含 `libvpx`、`libwebp`（`brew install ffmpeg` 满足）；`FFMPEG_ROOT` 指向含 `bin/ffmpeg`、`bin/ffprobe` 的目录，未设置时使用 PATH |

macOS 版通过命令行调用 ffmpeg / ffprobe，不链接 libav*，FFmpeg 目录只需这两个可执行文件。构建后 `macdeployqt` 将 Qt 框架、插件和翻译复制进 `.app`，ffmpeg / ffprobe 复制到 `Contents/MacOS`。

```bash
export QT_ROOT=~/Qt/6.8.3/macos
export TSM_DEPS_PREFIX=~/deps        # 含 WebPConfig.cmake 和 libzip-config.cmake
export FFMPEG_ROOT=~/deps/ffmpeg    # bin/ffmpeg、bin/ffprobe
scripts/build-macos.sh release test # 构建并运行全部测试
scripts/package-macos.sh            # 生成 dist/TelegramStickerMaker-<版本>-macos-<arch>.dmg
```

DMG 包含 `.app` 和「应用程序」快捷方式。打包脚本只做 ad-hoc 签名，不做公证：在其他 Mac 上首次打开会提示「无法验证开发者」，处理方法见 README 常见问题。

Qt 6.8 的 `FindWrapOpenGL.cmake` 会链接 macOS 15+ 已移除的 `AGL.framework`，顶层 `CMakeLists.txt` 已将其从链接项中移除。

## 发版

1. 在 [CHANGELOG.md](../CHANGELOG.md) 添加 `## vX.Y.Z` 一节，列出本版改动（放在 Release 说明开头）；未添加时自动列出上一版以来的提交标题
2. 提交并推送
3. 打标签并推送：

```bat
git tag v0.2.0
git push origin v0.2.0
```

### Windows 版

推送 `v` 开头的标签后，`.github/workflows/release.yml` 在 Windows 上构建、测试、打包，成功后创建 GitHub Release，上传安装程序和便携 zip，附 SHA-256。失败时不发布。版本号取自标签。

- **PR**：向 `master` 提 PR 时执行同样的构建、测试和打包，不发布；版本号取自 `CMakeLists.txt`。安装包保留在该次运行的 Artifacts 中 7 天。同一 PR 推送新提交时，取消未完成的上一次检查。
- **手动运行**：在 Actions 页面运行并填写版本号，只构建打包，产物保留 7 天，不发布 Release。

发布说明模板为 `packaging/release-notes.md`。

### macOS 版

`.github/workflows/macos.yml` 独立于 Windows 发版，失败不影响 Windows 版发布：

- **PR**：在 macOS（Apple Silicon）上构建、测试、打包 DMG，DMG 保留在该次运行的 Artifacts 中 7 天。不应设为合并必需的检查。
- **发版后自动补包**：推送标签触发的 Release 工作流成功后，用同一标签的代码构建 DMG，上传到该 Release，并将 SHA-256 追加到发布说明的校验和中。失败时仅在 Actions 中显示。
- **手动补包**：在 Actions → macOS → Run workflow 中填写已发布的标签（如 `v0.4.0`），用所选分支（默认 master）的最新代码构建 DMG 并上传到该 Release，替换同名文件。构建的代码可能比该标签新。

依赖均在 CI 中安装：Qt 用 install-qt-action；libwebp / libzip / libvpx / opus 用 vcpkg 静态库（与 Windows 相同的 vcpkg 提交）；FFmpeg 从源码静态编译（版本见工作流中的 `FFMPEG_MAC_TAG`，LGPL，只链接 vcpkg 库和系统库）。工作流检查 ffmpeg / ffprobe 不依赖系统库以外的动态库，并包含 libvpx-vp9、libwebp、libopus 编码器。更新库版本时同步修改 `packaging/macos/THIRD_PARTY_NOTICES.txt`。

## 目录结构

```
src/
  app/        配置与数据目录、持久化设置、日志、批量转换与导出调度、会话保存、导入、AI 匹配
  core/       数据模型与规则：任务、主列表模型、输出命名、Telegram 规格、画质规划、关键词、清单格式、文件头解析
  io/         ZIP 读写、输出打包（压缩包 / 时间戳文件夹 + stickers.json）
  media/      FFmpeg 调用：素材解析、滤镜链、贴纸编码、WebM 时长改写、WebP 编码、动态 WebP 解码、缩略图、预览副本
  ui/         主窗口、右侧设置面板、拖放区、日志、列表委托、弹窗、主题
  ui/editor/  截取 / 裁切窗口：预览画布、时间轴、片段列表、窗口设置
resources/    样式表、程序图标
translations/ 英语 / 俄语界面翻译（Qt Linguist .ts），更新流程见其中的 README
packaging/    安装脚本（Inno Setup）、简体中文语言文件、第三方许可证清单、发布说明模板
tests/        单元测试与界面测试
docs/         开发文档与 README 截图
```

`tsm_core` 静态库不依赖 Widgets，规则测试直接链接它；界面代码在 `tsm_ui` 静态库中，主程序与界面测试共用。

## 界面翻译

界面文字以简体中文写在代码中，用 `tr("…")`（QObject 子类）或 `QCoreApplication::translate("上下文", "…")`（其他代码）包裹；含数量的句子用 `%n` 写成复数形式。英语和俄语译文在 `translations/tsm_en.ts`、`tsm_ru.ts`，构建时编译为 `.qm` 嵌入程序。修改界面文字后运行 `cmake --build --preset dev --target update_translations` 更新 `.ts` 并补充译文，详见 [translations/README.md](../translations/README.md)。
