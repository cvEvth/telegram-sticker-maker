<p align="center">
  <img src="resources/icons/app_256.png" width="128" alt="Telegram Sticker Maker">
</p>

<h1 align="center">Telegram Sticker Maker</h1>

<p align="center">
  <b>简体中文</b> · <a href="README.en.md">English</a> · <a href="README.ru.md">Русский</a>
</p>

<p align="center">
  批量将视频、动图和图片转换为 Telegram 贴纸的桌面工具（Windows / macOS）<br>
  支持截取片段、裁切画面、设置 Emoji 和关键词，输出符合官方规格的 WebM / WebP 贴纸
</p>

<p align="center">
  <a href="https://github.com/cvEvth/telegram-sticker-maker/releases/latest"><img src="https://img.shields.io/github/v/release/cvEvth/telegram-sticker-maker?label=%E6%9C%80%E6%96%B0%E7%89%88%E6%9C%AC" alt="最新版本"></a>
  <a href="https://github.com/cvEvth/telegram-sticker-maker/releases"><img src="https://img.shields.io/github/downloads/cvEvth/telegram-sticker-maker/total?label=%E4%B8%8B%E8%BD%BD" alt="下载次数"></a>
  <img src="https://img.shields.io/badge/Windows-10%20%2F%2011-0078d4" alt="Windows 10 / 11">
  <img src="https://img.shields.io/badge/macOS-12%2B%20(Apple%20Silicon)-000000" alt="macOS 12+ (Apple Silicon)">
  <a href="LICENSE"><img src="https://img.shields.io/badge/%E8%AE%B8%E5%8F%AF%E8%AF%81-GPL--3.0-blue" alt="GPL-3.0"></a>
</p>

<p align="center">
  <a href="https://github.com/cvEvth/telegram-sticker-maker/releases/latest"><b>⬇️ 下载最新版</b></a>
  ·
  <a href="https://sticker.cvevth.top/new"><b>🌐 在线创建贴纸包</b></a>
</p>

<p align="center">
  <a href="#-功能">功能</a> · <a href="#-下载安装">下载安装</a> · <a href="#-快速上手">快速上手</a> · <a href="#-telegram-贴纸规格">贴纸规格</a> · <a href="#-常见问题">常见问题</a>
</p>

![主窗口](docs/screenshots/main-window.png)

## ✨ 功能

### 🎯 转换

- **符合 Telegram 规格**：视频和动图转为 WebM（VP9）视频贴纸，图片转为 WebP 静态贴纸；尺寸、帧率和体积自动处理
- **体积不超限，画质尽量高**：按时长和运动量规划码率与帧率，两遍编码；超过 256 KB 时降低码率或帧率重试，体积偏小时提高码率；图片优先无损
- **支持超过 3 秒的视频**：保留全部帧，仅将文件头中的时长改写为 2.99 秒，以通过 @Stickers 机器人的时长检查。该做法依赖机器人只读取文件头时长，Telegram 调整规则后可能失效
- **输入格式**：MP4、MKV、WebM、MOV、AVI、FLV、GIF、APNG、动态 WebP、PNG、JPG、WebP、BMP、TIFF、HEIC；保留视频、GIF 和 PNG 的透明通道
- **自定义表情**：100×100 模式，批量制作自定义表情（Custom Emoji）
- **自动分包**：底栏显示离一个包的上限（贴纸 120 个、表情 200 个）还有多远，超出时自动分成几个压缩包
- **快，而且不重复做**：充分利用多核并行转换；转好的结果会留着，之后只转换改动过的贴纸

### 🎬 剪辑

- **截取与裁切**：在带缩略图的时间轴上拖出起点和终点，一段视频可截取多个片段；裁切框支持锁定比例、圆角、圆形和镜像；片段循环预览
- **文字、白边和阴影**：在贴纸上写字，自选字体、大小、颜色和描边，直接在画面上拖着摆，彩色 emoji 也能写；白边和阴影沿着画面轮廓走
- **批量修改**：选中多张，一起改裁切比例、圆角、镜像、文字、白边、阴影和拼图
- **Emoji 与关键词**：自带可搜索的 Emoji 面板（中 / 英 / 俄），可多选批量设置；可接入兼容 OpenAI 的视觉模型，根据画面自动选 Emoji

### 💡 体验

- **都能撤销**：添加、移除、排序、裁切、Emoji，全部可以 `Ctrl+Z`
- **自动保存**：列表和全部编辑自动保存，重启后恢复；可导出原片和编辑记录，在其他电脑上继续
- **界面语言和主题**：简体中文、English、Русский，浅色 / 深色，默认都跟随系统，在设置中切换

## 📦 下载安装

从 [Releases](https://github.com/cvEvth/telegram-sticker-maker/releases/latest) 下载：

| 文件 | 说明 |
|---|---|
| `TelegramStickerMaker-x.y.z-win64-setup.exe` | 安装程序，默认安装到当前用户，无需管理员权限 |
| `TelegramStickerMaker-x.y.z-win64.zip` | 便携版，解压后运行 `TelegramStickerMaker.exe` |
| `TelegramStickerMaker-x.y.z-macos-arm64.dmg` | macOS 版，打开后将程序拖入「应用程序」文件夹 |

系统要求：Windows 10 / 11 64 位；macOS 12 及以上，Apple Silicon。安装包已包含所需运行库。

## 🚀 快速上手

1. 将视频、动图、图片或文件夹**拖入窗口**，或点「添加」
2. 点一张贴纸，在右侧选 Emoji、写关键词；**双击**打开剪辑页，截取片段或裁切画面
3. 点右下角「转换 N 张」，输出文件夹中生成 `TG_Stickers_日期_时间.zip`（自定义表情为 `TG_Emoji_日期_时间.zip`），内含贴纸和记录 Emoji、关键词的 `stickers.json`

更多操作在右键菜单里，例如让 AI 选 Emoji、只转换选中的几张、导出原画质片段。

### 🧩 表情拼图

选中一张图片、动图或视频，点右侧的「切拼图…」，选好每行几个、一共几行。它在列表里仍是一张，画面上标出切割线，随时能改；转换时才切成一组 100×100 的自定义表情。上传成表情包后，在 Telegram 里按编号一行行发出来，就拼回整张图。视频的每一块播放同一段，动起来也对得上。在剪辑页设了圆角或圆形的话，切的是整张图的外圈。剪辑页里也能看到切割线，点「锁定 6:4」（数字是每行个数和行数）后，裁切框始终正好容下整数块，边上不浪费。

### ✂️ 截取与裁切

一段视频可截取多个片段，每个片段有独立的起止时间、裁切框、圆角、镜像和 Emoji。拖动时间轴上的片段两端调整起止，拖动中间整段移动，滚轮放大时间轴。

常用快捷键：

| 按键 | 作用 |
|---|---|
| `空格` | 播放 / 暂停 |
| `[` `]` | 把播放位置设为起点 / 终点 |
| `←` `→` | 前后跳一小步；加 `Shift` 跳一大步，加 `Ctrl` 逐帧 |
| `N` | 从播放位置开始新加一个片段 |
| `C` / `M` | 裁切开关 / 镜像 |
| `Esc` | 返回列表，改动已自动保存 |

![截取与裁切窗口](docs/screenshots/editor.png)

### 🎉 创建贴纸包

转换完成后，在 **[sticker.cvevth.top/new](https://sticker.cvevth.top/new)** 创建 Telegram 贴纸包，或将压缩包发送给 Telegram 机器人 **@cvEvth_sticker_bot**。

<p align="center"><img src="docs/screenshots/done-dialog.png" width="540" alt="转换成功"></p>

## 📐 Telegram 贴纸规格

输出遵循以下官方规格：

| 类型 | 尺寸 | 格式 | 体积上限 |
|---|---|---|---|
| 视频贴纸 | 长边 512px | WebM（VP9），无音轨，≤ 3 秒，≤ 30fps | 256 KB |
| 静态贴纸 | 长边 512px | WebP，可透明 | 512 KB |
| 自定义表情 | 100×100 | 视频 WebM / 静态 WebP | 64 KB |

超过 3 秒的视频不截断，见「功能」中的「支持超过 3 秒的视频」。

## ❓ 常见问题

<details>
<summary><b>打开时 Windows 提示"已保护你的电脑"</b></summary>

程序未做代码签名，Windows SmartScreen 会提示"未知发布者"。点「更多信息」→「仍要运行」。每个版本的 Release 说明附有 SHA-256，可用于校验下载的文件。
</details>

<details>
<summary><b>macOS 提示无法验证开发者 / 无法打开</b></summary>

macOS 版未经 Apple 公证，首次打开会被阻止。在「系统设置 → 隐私与安全性」中点「仍要打开」，或在终端执行 `xattr -dr com.apple.quarantine /Applications/TelegramStickerMaker.app`。仅需操作一次。
</details>

<details>
<summary><b>AI 选 Emoji 怎么用</b></summary>

打开「设置 → AI 选表情」，填写接口地址、API Key 和模型名称。支持兼容 OpenAI Chat Completions 格式的视觉模型，如 OpenAI、Gemini、Moonshot，或 OneAPI 等中转。API Key 保存在系统的凭据管理器中。

- 模型名称可以点右侧箭头从接口提供的列表里选，打字即可筛选，也可以直接输入
- 模型名称留空时使用 `gemini-3.5-flash-lite`
- 接口地址留空时使用 OpenAI 官方地址；使用 Gemini 时填 `https://generativelanguage.googleapis.com/v1beta/openai/`
- 模型填 `gemini-decision-2`（中转站可能写作 `google/gemini-decision-2`）时，会自动换用 Gemini 的决策接口，从约 250 个常用表情里挑；接口地址照常填写，中转站需要支持 `/v1/decisions`
- 接口地址指向本机（localhost / 127.0.0.1）时，Key 可留空

识别范围为最终贴纸区域（已应用裁切、圆角和镜像）；视频取若干帧拼成一张图。
</details>

<details>
<summary><b>转换失败或提示体积超限</b></summary>

画面复杂、运动剧烈的长片段，即使降到最低帧率也可能超过 256 KB。可缩短片段或裁掉多余画面；如果窗口下方选的是「快速」，改用默认的「高画质」（两遍编码加轻度降噪，同体积下画质更好）。失败的贴纸会标红，点它可以看到原因并单独重试；完整记录见「设置 → 关于 → 查看运行日志」。
</details>

<details>
<summary><b>设置和缓存保存在哪里</b></summary>

Windows 上，输出的贴纸默认在程序文件夹的 `output`，自动保存的列表和转换结果在程序文件夹的 `data`；程序文件夹不能写入时（如装在 Program Files），分别改用桌面的 `TG_Stickers` 和 `%LOCALAPPDATA%\TelegramStickerMaker`。设置始终保存在 `%LOCALAPPDATA%\TelegramStickerMaker`。macOS 上，贴纸输出到桌面的 `TG_Stickers`，其余在 `~/Library/Preferences/TelegramStickerMaker`。

默认位置下，贴纸和自定义表情分别放进 `sticker` 和 `emoji` 文件夹。可在「设置 → 输出」和「设置 → 存储」中更改位置或清除缓存。卸载时保留这些数据；从 0.3 升级会沿用原来的设置和列表。便携版换新版本时，先运行一次新版（列表会自动带过去）并取走 `output` 里的贴纸，再删旧文件夹。
</details>

## 🛠️ 开发

Rust · Slint · FFmpeg 8.1 · libwebp。构建、测试、打包和发版见 [docs/development.md](docs/development.md)，版本改动见 [CHANGELOG.md](CHANGELOG.md)。

## 🙏 致谢

本程序使用 [Slint](https://slint.dev/)（GPL v3）、[FFmpeg](https://ffmpeg.org/)（LGPL）、[Skia](https://skia.org/)、[libwebp](https://chromium.googlesource.com/webm/libwebp)、[Lucide](https://lucide.dev/) 图标和 [Unicode CLDR](https://cldr.unicode.org/) 数据等开源组件，许可证见安装包内的 `THIRD_PARTY_NOTICES.txt`。

## 📄 许可证

本项目以 [GPL-3.0](LICENSE) 许可证发布。分发修改版或基于本项目的软件时，须同样以 GPL-3.0 公开源代码。
