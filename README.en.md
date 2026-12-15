<p align="center">
  <img src="resources/icons/app_256.png" width="128" alt="Telegram Sticker Maker">
</p>

<h1 align="center">Telegram Sticker Maker</h1>

<p align="center">
  <a href="README.md">简体中文</a> · <b>English</b> · <a href="README.ru.md">Русский</a>
</p>

<p align="center">
  A desktop tool for Windows and macOS that converts videos, GIFs and images to Telegram stickers in bulk<br>
  Trim clips, crop, set emoji and keywords, and export spec-compliant WebM / WebP stickers
</p>

<p align="center">
  <a href="https://github.com/cvEvth/telegram-sticker-maker/releases/latest"><img src="https://img.shields.io/github/v/release/cvEvth/telegram-sticker-maker?label=latest" alt="Latest release"></a>
  <a href="https://github.com/cvEvth/telegram-sticker-maker/releases"><img src="https://img.shields.io/github/downloads/cvEvth/telegram-sticker-maker/total?label=downloads" alt="Downloads"></a>
  <img src="https://img.shields.io/badge/Windows-10%20%2F%2011-0078d4" alt="Windows 10 / 11">
  <img src="https://img.shields.io/badge/macOS-12%2B%20(Apple%20Silicon)-000000" alt="macOS 12+ (Apple Silicon)">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-blue" alt="GPL-3.0"></a>
</p>

<p align="center">
  <a href="https://github.com/cvEvth/telegram-sticker-maker/releases/latest"><b>⬇️ Download latest</b></a>
  ·
  <a href="https://sticker.cvevth.top/new"><b>🌐 Create a sticker pack online</b></a>
</p>

<p align="center">
  <a href="#-features">Features</a> · <a href="#-download">Download</a> · <a href="#-quick-start">Quick start</a> · <a href="#-telegram-sticker-specs">Sticker specs</a> · <a href="#-faq">FAQ</a>
</p>

![Main window](docs/screenshots/main-window.png)

## ✨ Features

### 🎯 Conversion

- **Telegram specs**: videos and GIFs become WebM (VP9) video stickers, images become WebP static stickers; dimensions, frame rate and file size are handled automatically
- **Within the size limit, at the highest quality**: bitrate and frame rate are planned from duration and motion, with two-pass encoding; output over 256 KB is re-encoded at a lower bitrate or frame rate, and undersized output at a higher bitrate
- **Videos longer than 3 seconds**: all frames are kept and only the duration in the file header is rewritten to 2.99 s, which passes the @Stickers bot's duration check. This relies on the bot reading only the header duration and may stop working if Telegram changes its rules
- **Input formats**: MP4, MKV, WebM, MOV, AVI, FLV, GIF, APNG, animated WebP, PNG, JPG, WebP, BMP, TIFF, HEIC; transparency in videos, GIFs and PNGs is preserved
- **Custom emoji**: 100×100 mode for making Custom Emoji sets in bulk

### 🎬 Editing

- **Trim and crop**: mark points on the timeline to cut several clips from one video; the crop box supports aspect-ratio lock, rounded corners, circles and mirroring; the selected clip previews on loop
- **Emoji and keywords**: double-click to set an emoji; right-click to set emoji and keywords in bulk; an OpenAI-compatible vision model can match emoji to each sticker automatically

### 💡 Everyday use

- **Interface languages**: English, Simplified Chinese and Russian; follows the system language by default; switch with the 🌏 button in the top-right corner
- **Light and dark themes**: follows the system by default; switch with the theme button (🌓 / ☀️ / 🌙) in the top-right corner; applies immediately
- **Autosave**: the list and all edits are saved automatically and restored on restart; source files can be exported with a settings manifest to continue on another computer

## 📦 Download

Download from [Releases](https://github.com/cvEvth/telegram-sticker-maker/releases/latest):

| File | Description |
|---|---|
| `TelegramStickerMaker-x.y.z-win64-setup.exe` | Installer; installs for the current user by default, no admin rights required |
| `TelegramStickerMaker-x.y.z-win64.zip` | Portable version; unzip and run `TelegramStickerMaker.exe` |
| `TelegramStickerMaker-x.y.z-macos-arm64.dmg` | macOS version; open it and drag the app into Applications |

Requirements: Windows 10 / 11, 64-bit; macOS 12 or later on Apple Silicon. All packages include the required runtimes.

## 🚀 Quick start

1. **Drag** videos, GIFs or images **into the window**, or click "Add files" / "Add folder"
2. Click ✂️ on a row to open the editor and trim clips or crop the frame
3. **Double-click "Target file name"** to set an emoji; the right-click menu sets emoji and keywords in bulk or matches emoji with AI
4. Click "🚀 Start conversion". The output folder receives `TG_Stickers_<date>_<time>.zip`, containing the stickers and a `stickers.json` with their emoji and keywords

### ✂️ Trim and crop

One video can be cut into several clips, each with its own start and end, crop box, rounded corners, mirroring and emoji. Click a clip card or its block on the timeline to loop playback within the clip; `[` / `]` set the start / end point, `Space` plays / pauses.

![Trim and crop window](docs/screenshots/editor.png)

### 🎉 Create a sticker pack

After converting, create your Telegram sticker pack at **[sticker.cvevth.top/new](https://sticker.cvevth.top/new)**, or send the zip to the Telegram bot **@cvEvthBot**.

<p align="center"><img src="docs/screenshots/done-dialog.png" width="540" alt="Conversion finished"></p>

## 📐 Telegram sticker specs

Output follows these official requirements:

| Type | Size | Format | Max file size |
|---|---|---|---|
| Video sticker | 512 px on the long side | WebM (VP9), no audio, ≤ 3 s, ≤ 30 fps | 256 KB |
| Static sticker | 512 px on the long side | WebP, transparency allowed | 512 KB |
| Custom emoji | 100×100 | WebM video / WebP static | 64 KB |

Videos longer than 3 seconds are not cut; see "Videos longer than 3 seconds" under Features.

## ❓ FAQ

<details>
<summary><b>Windows says "Windows protected your PC" when I open it</b></summary>

The app is not code-signed, so Windows SmartScreen reports an "unknown publisher". Click "More info" → "Run anyway". Each release's notes list SHA-256 checksums for verifying the download.
</details>

<details>
<summary><b>macOS says the developer cannot be verified / the app can't be opened</b></summary>

The macOS version is not notarized by Apple and is blocked on first launch. In System Settings → Privacy & Security, click "Open Anyway", or run `xattr -dr com.apple.quarantine /Applications/TelegramStickerMaker.app` in Terminal. This is needed only once.
</details>

<details>
<summary><b>How do I use AI emoji matching?</b></summary>

Click "⚙️ AI settings" in the toolbar and enter the API key, base URL and model name. Any vision model compatible with the OpenAI Chat Completions format works, such as OpenAI, Gemini, Moonshot or OneAPI-style relays.

- An empty model name uses `gemini-3.5-flash-lite`
- An empty base URL uses the official OpenAI address; for Gemini, enter `https://generativelanguage.googleapis.com/v1beta/openai/`
- If the base URL points to the local machine (localhost / 127.0.0.1), the key may be empty

Recognition uses the final sticker area (with crop, rounded corners and mirroring applied); for videos, several frames are combined into one image.
</details>

<details>
<summary><b>Conversion fails or says the file is too large</b></summary>

Long clips with complex, fast-moving content may exceed 256 KB even at the lowest frame rate. Shorten the clip or crop away unneeded area. If "Encoding preset" is "⚡ Fast export", switch to the default "✨ High quality" (two-pass encoding with light denoising, better quality at the same size). The cause of a failure is shown in the status bar and the log.
</details>

<details>
<summary><b>Where are settings and caches stored?</b></summary>

In `%LOCALAPPDATA%\TelegramStickerMaker` on Windows and `~/Library/Preferences/TelegramStickerMaker` on macOS: settings, the autosaved list and preview caches. Change the location with "Data folder" on the right; "Clear preview cache" frees space. Uninstalling keeps this data.
</details>

## 🛠️ Development

C++20 · Qt 6.8 · FFmpeg 8.1 · libwebp · libzip · CMake + vcpkg. Building, testing, packaging and releasing: [docs/development.md](docs/development.md) (Chinese). Version history: [CHANGELOG.md](CHANGELOG.md).
