<p align="center">
  <img src="resources/icons/app_256.png" width="128" alt="cvEvth Sticker Maker">
</p>

<h1 align="center">cvEvth Sticker Maker</h1>

<p align="center">
  <b>简体中文</b> · <a href="README.en.md">English</a> · <a href="README.ru.md">Русский</a>
</p>

<p align="center">
  批量将视频、动图和图片转换为 Telegram 贴纸的桌面工具（Windows / macOS）<br>
  支持截取片段、裁切画面、设置 Emoji 和关键词，也可输出微信、QQ、WhatsApp、LINE、Discord 贴纸和 GIF<br>
  <sub>原名 Telegram Sticker Maker</sub>
</p>

<p align="center">
  <a href="https://github.com/cvEvth/cvevth-sticker-maker/releases/latest"><img src="https://img.shields.io/github/v/release/cvEvth/cvevth-sticker-maker?label=%E6%9C%80%E6%96%B0%E7%89%88%E6%9C%AC" alt="最新版本"></a>
  <a href="https://github.com/cvEvth/cvevth-sticker-maker/releases"><img src="https://img.shields.io/github/downloads/cvEvth/cvevth-sticker-maker/total?label=%E4%B8%8B%E8%BD%BD" alt="下载次数"></a>
  <img src="https://img.shields.io/badge/Windows-10%20%2F%2011-0078d4" alt="Windows 10 / 11">
  <img src="https://img.shields.io/badge/macOS-12%2B%20(Apple%20Silicon)-000000" alt="macOS 12+ (Apple Silicon)">
  <a href="LICENSE"><img src="https://img.shields.io/badge/%E8%AE%B8%E5%8F%AF%E8%AF%81-GPL--3.0-blue" alt="GPL-3.0"></a>
</p>

<p align="center">
  <a href="https://github.com/cvEvth/cvevth-sticker-maker/releases/latest"><b>⬇️ 下载最新版</b></a>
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
- **其他平台**：底栏切换输出平台，可输出微信、QQ、WhatsApp、LINE、Discord 贴纸，或通用 GIF；尺寸、格式和体积按各平台要求处理，见[规格表](#-其他平台规格)
- **控制体积**：按时长和运动量规划码率与帧率，两遍编码；超过 256 KB 时降低码率或帧率重试，体积偏小时提高码率；图片优先无损
- **画质与帧率**：检测画面中物体移动的速度，确定不显卡顿的最低帧率，其余体积用于画质；画面足够清晰时保留更多帧。体积不足时先略微柔化画面以减少色块，仍无法改善才进一步降低帧率。其他平台的动图需要减帧时，先去掉重复和变化小的画面，动作快的部分多留
- **支持超过 3 秒的视频**：保留全部帧，仅将文件头中的时长改写为 2.99 秒，以通过 @Stickers 机器人的时长检查。该做法依赖机器人只读取文件头时长，Telegram 调整规则后可能失效
- **输入格式**：MP4、MKV、WebM、MOV、AVI、FLV、GIF、APNG、动态 WebP、PNG、JPG、WebP、BMP、TIFF、HEIC；保留视频、GIF 和 PNG 的透明通道
- **从链接导入**：粘贴推特（X）、pixiv、B 站、YouTube 等网站的链接，下载其中的图片和视频并添加到列表；也可导入 LINE、QQ、B 站、sticker.ly、7TV、Signal 的整个贴纸包，一次可导入多个链接
- **自定义表情**：100×100 模式，批量制作自定义表情（Custom Emoji）
- **自动分包**：底栏显示当前数量与单包上限（贴纸 120 个、表情 200 个），超出时拆分为多个压缩包
- **增量转换**：多核并行处理；保留已完成的结果，仅重新转换修改过的贴纸

### 🎬 剪辑

- **截取与裁切**：在带缩略图的时间轴上拖出起点和终点，一段视频可截取多个片段；裁切框支持锁定比例、圆角、圆形和镜像；片段循环预览
- **批量修改**：对选中的多张贴纸统一设置裁切比例、圆角、镜像和拼图
- **AI 超分**（Windows）：放大并修复小图、模糊图，静态图和动图均可，适合动漫画面；实拍会丢失纹理，不建议使用。由 [Real-CUGAN](https://github.com/nihui/realcugan-ncnn-vulkan) 在本机处理，首次开启时经确认后从 GitHub 下载并核对 SHA-256
- **处理前后对比**：在右侧选择「对比」，拖动滑块查看原片与成品的差别，动图两边同步播放；放大后可选滑块、并排、淡化、闪烁、差异，并可缩放和平移
- **Emoji 与关键词**：内置可搜索的 Emoji 面板（中 / 英 / 俄），支持批量设置；输入关键词时可从列表中已用过的词里选择；可接入兼容 OpenAI 的视觉模型，根据画面自动选择 Emoji

### 💡 其他

- **撤销与重做**：添加、移除、排序、裁切和 Emoji 均可撤销（`Ctrl+Z`）
- **自动保存**：列表和全部编辑自动保存，重启后恢复；可导出原片和编辑记录，在其他电脑上继续
- **界面语言和主题**：简体中文、English、Русский；浅色 / 深色；默认跟随系统

## 📦 下载安装

从 [Releases](https://github.com/cvEvth/cvevth-sticker-maker/releases/latest) 下载：

| 文件 | 说明 |
|---|---|
| `cvEvthStickerMaker-x.y.z-win64-setup.exe` | 安装程序，默认安装到当前用户，无需管理员权限 |
| `cvEvthStickerMaker-x.y.z-win64.zip` | 便携版，解压后运行 `cvEvthStickerMaker.exe` |
| `cvEvthStickerMaker-x.y.z-macos-arm64.dmg` | macOS 版，打开后将程序拖入「应用程序」文件夹 |

Windows 版可在软件内更新：有新版本时点击顶栏的提示，自动下载、安装并重启。可在「设置 → 关于」关闭启动时检查更新。

系统要求：Windows 10 / 11 64 位；macOS 12 及以上，Apple Silicon。安装包已包含所需运行库。

## 🚀 快速上手

1. 将视频、动图、图片或文件夹**拖入窗口**，或点击「添加」；也可在主界面按 `Ctrl+V` 粘贴作品链接
2. 选中贴纸，在右侧设置 Emoji 和关键词；**双击**打开剪辑页，截取片段或裁切画面
3. 点击右下角「转换 N 张」，输出文件夹中生成 `TG_Stickers_日期_时间.zip`（自定义表情为 `TG_Emoji_日期_时间.zip`），内含贴纸和记录 Emoji、关键词的 `stickers.json`。要用于其他平台，先在底栏左侧选择平台

右键菜单提供 AI 选表情、仅转换选中项等操作；右上角的更多菜单可导出原片、编辑记录和原画质片段。

### 🧩 表情拼图

选中图片、动图或视频，点击右侧的「表情拼图…」，设置每行个数和行数。转换时，画面切分为一组 100×100 的自定义表情；创建表情包后，在 Telegram 中按编号逐行发送即可还原画面。

- 拼图在列表中仍为一张，画面上显示切割线，可随时修改
- 视频的各格播放同一片段，画面保持同步
- 圆角和圆形作用于整张图的外缘
- 在剪辑页点击「锁定 6:4」（每行个数:行数），可将裁切框固定为拼图比例，避免边缘被裁去

### ✂️ 截取与裁切

一段视频可截取多个片段，每个片段有独立的起止时间、裁切框、圆角、镜像和 Emoji。拖动时间轴上的片段两端调整起止，拖动中间整段移动，滚轮缩放时间轴。

常用快捷键：

| 按键 | 作用 |
|---|---|
| `空格` | 播放 / 暂停 |
| `[` `]` | 将播放位置设为起点 / 终点 |
| `←` `→` | 后退 / 前进；`Shift` 大步，`Ctrl` 逐帧 |
| `N` | 从播放位置添加片段 |
| `C` / `M` | 裁切开关 / 镜像 |
| `Esc` | 返回列表（更改自动保存） |

![截取与裁切窗口](docs/screenshots/editor.png)

### 🎉 创建贴纸包

转换完成后，在 **[sticker.cvevth.top/new](https://sticker.cvevth.top/new)** 创建 Telegram 贴纸包，或将压缩包发送给 Telegram 机器人 **@cvEvth_sticker_bot**。

<p align="center"><img src="docs/screenshots/done-dialog.png" width="540" alt="转换结果"></p>

## 📐 Telegram 贴纸规格

输出遵循以下官方规格：

| 类型 | 尺寸 | 格式 | 体积上限 |
|---|---|---|---|
| 视频贴纸 | 长边 512px | WebM（VP9），无音轨，≤ 3 秒，≤ 30fps | 256 KB |
| 静态贴纸 | 长边 512px | WebP，可透明 | 512 KB |
| 自定义表情 | 100×100 | 视频 WebM / 静态 WebP | 64 KB |

超过 3 秒的视频不截断，见「功能」中的「支持超过 3 秒的视频」。

## 📱 其他平台规格

| 平台 | 动图 | 静态图片 | 体积上限（动图 / 静态） | 最长时长 |
|---|---|---|---|---|
| 微信 | GIF，长边 ≤ 512px | PNG，长边 ≤ 512px | 10 MB / 10 MB | — |
| QQ | GIF，长边 ≤ 512px | PNG，长边 ≤ 512px | 10 MB / 10 MB | — |
| WhatsApp | WebP，512×512 | WebP，512×512 | 500 KB / 100 KB | 10 秒 |
| LINE | APNG，320×270 以内，5～20 帧 | PNG，370×320 以内 | 1 MB / 1 MB | 4 秒 |
| Discord | APNG，320×320 | PNG，320×320 | 500 KB / 500 KB | 5 秒 |
| 通用 GIF | GIF，长边 ≤ 512px | GIF，长边 ≤ 512px | 5 MB / 5 MB | — |

- 动图帧率最高 30fps；体积超限时减少颜色和帧数，微信、QQ 和通用 GIF 还会缩小尺寸
- LINE 要求播放时长为整数秒，输出时会略微调整播放速度
- 片段超过最长时长时提示截短，不会自动截断
- 微信和 QQ 的上限适用于在聊天中发送和添加表情；投稿微信表情开放平台、QQ 表情商城另有规格要求
- GIF 不支持半透明，边缘按不透明或全透明处理

## ❓ 常见问题

<details>
<summary><b>打开时 Windows 提示"已保护你的电脑"</b></summary>

程序未做代码签名，Windows SmartScreen 会提示"未知发布者"。点「更多信息」→「仍要运行」。每个版本的 Release 说明附有 SHA-256，可用于校验下载的文件。
</details>

<details>
<summary><b>macOS 提示无法验证开发者 / 无法打开</b></summary>

macOS 版未经 Apple 公证，首次打开会被阻止。在「系统设置 → 隐私与安全性」中点「仍要打开」，或在终端执行 `xattr -dr com.apple.quarantine /Applications/cvEvthStickerMaker.app`。仅需操作一次。
</details>

<details>
<summary><b>如何使用 AI 选表情</b></summary>

打开「设置 → AI 选表情」，填写接口地址、API Key 和模型名称。支持兼容 OpenAI Chat Completions 格式的视觉模型，如 OpenAI、Gemini、Moonshot，或 OneAPI 等中转。API Key 存储于系统凭据管理器。

- 模型名称可从接口提供的列表中选择（点击右侧箭头，输入文字可筛选），也可直接输入
- 模型名称留空时使用 `gpt-6-luna`
- 接口地址留空时使用 OpenAI 官方地址；使用 Gemini 时填 `https://generativelanguage.googleapis.com/v1beta/openai/`
- 模型名称为 `gemini-decision-2`（中转站可能写作 `google/gemini-decision-2`）时，使用 Gemini 决策接口，从约 250 个常用表情中选择；接口地址不变，中转站需支持 `/v1/decisions`
- 提示词可在设置中修改，用于说明选择表情的标准，如「只用猫的表情」；回复格式由软件自动附加，清空或点击「恢复默认」即还原
- 接口地址指向本机（localhost / 127.0.0.1）时，Key 可留空

识别范围为最终贴纸区域（已应用裁切、圆角和镜像）；视频取若干帧拼成一张图。
</details>

<details>
<summary><b>从链接导入支持哪些网站</b></summary>

- **推特（X）**：推文中的图片、视频和 GIF；推文自身没有时，取其引用的推文。通过第三方公开接口 [FixTweet](https://github.com/FxEmbed/FxEmbed) 查询，失败时改用 [vxTwitter](https://github.com/dylanpdx/BetterTwitFix)，发送的内容仅有推文编号
- **pixiv**：插画、漫画的全部原图；动图保留每帧的时长
- **贴纸包**（动图保留动画）
  - LINE：贴图和表情，如 `store.line.me/stickershop/…`、`line.me/S/sticker/…`
  - QQ：表情商城的表情包，如 `zb.vip.qq.com/…/emoticonmall/detail?id=…`
  - B 站：装扮和收藏集中的表情包，如 `bilibili.com/h5/mall/…`
  - sticker.ly（`sticker.ly/s/…`）、7TV 表情和表情合集（`7tv.app/…`）、Signal（`signal.art/addstickers/…`、`signalstickers.org/pack/…`）
- **图片和视频的直接地址**
- **其他网站**：B 站、YouTube、TikTok 等，由 [yt-dlp](https://github.com/yt-dlp/yt-dlp) 下载，最高 1080p。首次使用时，经确认后从 GitHub 下载 yt-dlp 并核对 SHA-256；网站改版导致下载失败时，可在「从链接导入」中更新

不支持需要登录才能查看的内容，如 pixiv 的 R-18 作品。素材保存在数据目录的 `links` 文件夹，清除缓存时删除未使用的部分。请遵守各网站的规定和作者的授权范围。
</details>

<details>
<summary><b>转换失败或提示体积超限</b></summary>

画面复杂、运动剧烈的长片段，即使降到最低帧率也可能超过 256 KB。可缩短片段或裁掉多余画面；画面模糊时，请确认「设置 → 输出」中的「快速转换」未开启。失败的贴纸会标红，选中可查看原因并重试；完整记录见「设置 → 关于 → 查看运行日志」。
</details>

<details>
<summary><b>设置和缓存的存储位置</b></summary>

Windows 上，输出的贴纸默认在程序文件夹的 `output`，自动保存的列表和转换结果在程序文件夹的 `data`；程序文件夹不能写入时（如装在 Program Files），分别改用桌面的 `TG_Stickers` 和 `%LOCALAPPDATA%\cvEvthStickerMaker`。设置始终保存在 `%LOCALAPPDATA%\cvEvthStickerMaker`。macOS 上，贴纸输出到桌面的 `TG_Stickers`，其余在 `~/Library/Preferences/cvEvthStickerMaker`。

默认位置下，贴纸和自定义表情分别保存在 `sticker` 和 `emoji` 文件夹。可在「设置 → 输出」和「设置 → 存储」中更改位置或清除缓存。卸载时保留这些数据；从 0.3 升级会沿用原来的设置和列表。更新便携版时，先运行一次新版以迁移列表，并取出旧文件夹 `output` 中的贴纸，再删除旧文件夹。
</details>

## 🛠️ 开发

Rust · Slint · FFmpeg 8.1 · libwebp。构建、测试、打包和发版见 [docs/development.md](docs/development.md)，版本改动见 [CHANGELOG.md](CHANGELOG.md)。

## 🙏 致谢

本程序使用 [Slint](https://slint.dev/)（GPL v3）、[FFmpeg](https://ffmpeg.org/)（LGPL）、[Skia](https://skia.org/)、[libwebp](https://chromium.googlesource.com/webm/libwebp)、[Lucide](https://lucide.dev/) 图标和 [Unicode CLDR](https://cldr.unicode.org/) 数据等开源组件，许可证见安装包内的 `THIRD_PARTY_NOTICES.txt`。

## 📄 许可证

本项目以 [GPL-3.0](LICENSE) 许可证发布。分发修改版或基于本项目的软件时，须同样以 GPL-3.0 公开源代码。
