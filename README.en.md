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
- **Within the size limit, at the highest quality**: bitrate and frame rate are planned from duration and motion, with two-pass encoding; output over 256 KB is re-encoded at a lower bitrate or frame rate, and undersized output at a higher bitrate; images are kept lossless where possible
- **Videos longer than 3 seconds**: all frames are kept and only the duration in the file header is rewritten to 2.99 s, which passes the @Stickers bot's duration check. This relies on the bot reading only the header duration and may stop working if Telegram changes its rules
- **Input formats**: MP4, MKV, WebM, MOV, AVI, FLV, GIF, APNG, animated WebP, PNG, JPG, WebP, BMP, TIFF, HEIC; transparency in videos, GIFs and PNGs is preserved
- **Custom emoji**: 100×100 mode for making Custom Emoji sets in bulk
- **Automatic splitting**: the bottom bar shows how close you are to the limit of one pack (120 stickers or 200 emoji); anything beyond that goes into additional zip files
- **Fast, with no repeated work**: converts in parallel across CPU cores; finished results are kept, and later runs convert only the stickers that changed

### 🎬 Editing

- **Trim and crop**: drag the start and end points on a timeline with thumbnails, and cut several clips from one video; the crop box supports aspect-ratio lock, rounded corners, circles and mirroring; clips preview on loop
- **Text, outline and shadow**: write on stickers with any installed font, size, color and stroke, color emoji included, and drag the text into place on the picture; the white outline and shadow follow the shape of the image
- **Bulk changes**: select several stickers to change crop ratio, corners, mirroring, text, outline, shadow and mosaic together
- **Emoji and keywords**: a built-in searchable emoji panel (Chinese / English / Russian) with multi-select for bulk changes; an OpenAI-compatible vision model can pick emoji from what is on screen

### 💡 Everyday use

- **Undo anything**: adding, removing, reordering, cropping and emoji can all be undone with `Ctrl+Z`
- **Autosave**: the list and all edits are saved automatically and restored on restart; originals and edits can be exported to continue on another computer
- **Language and theme**: English, Simplified Chinese and Russian; light and dark; both follow the system by default and can be changed in Settings

## 📦 Download

Download from [Releases](https://github.com/cvEvth/telegram-sticker-maker/releases/latest):

| File | Description |
|---|---|
| `TelegramStickerMaker-x.y.z-win64-setup.exe` | Installer; installs for the current user by default, no admin rights required |
| `TelegramStickerMaker-x.y.z-win64.zip` | Portable version; unzip and run `TelegramStickerMaker.exe` |
| `TelegramStickerMaker-x.y.z-macos-arm64.dmg` | macOS version; open it and drag the app into Applications |

Requirements: Windows 10 / 11, 64-bit; macOS 12 or later on Apple Silicon. All packages include the required runtimes.

## 🚀 Quick start

1. **Drag** videos, GIFs, images or folders **into the window**, or click "Add"
2. Click a sticker, then pick an emoji and enter keywords on the right; **double-click** it to open the trim view and trim clips or crop the frame
3. Click "Convert" in the bottom-right corner. The output folder receives `TG_Stickers_<date>_<time>.zip` (`TG_Emoji_<date>_<time>.zip` for custom emoji), containing the stickers and a `stickers.json` with their emoji and keywords

The right-click menu has more actions, such as letting AI pick emoji, converting only the selected stickers and exporting clips in original quality.

### 🧩 Emoji mosaic

Select an image, GIF or video, click "Mosaic…" on the right and choose how many per row and how many rows. It stays a single item in the list, with the cut lines shown, and you can change it any time. Converting splits it into a set of 100×100 custom emoji; upload them as an emoji pack and send them in number order, row by row, to form the whole picture. For videos every tile plays the same segment, so the motion lines up. Rounded corners or a circle set in the editor apply to the outer edge of the whole picture. The editor shows the cut lines too; click "Lock 6:4" (columns and rows) and the crop box always holds a whole number of tiles with nothing cut off.

### ✂️ Trim and crop

One video can be cut into several clips, each with its own start and end, crop box, rounded corners, mirroring and emoji. On the timeline, drag either end of a clip to change its start or end, drag the middle to move the whole clip, and scroll the mouse wheel to zoom the timeline.

Common shortcuts:

| Key | Action |
|---|---|
| `Space` | Play / pause |
| `[` `]` | Set the start / end at the playhead |
| `←` `→` | Step back / forward; add `Shift` for a larger step, `Ctrl` to go frame by frame |
| `N` | Add a new clip from the playhead |
| `C` / `M` | Crop on or off / mirror |
| `Esc` | Return to the list; changes are already saved |

![Trim and crop window](docs/screenshots/editor.png)

### 🎉 Create a sticker pack

After converting, create your Telegram sticker pack at **[sticker.cvevth.top/new](https://sticker.cvevth.top/new)**, or send the zip to the Telegram bot **@cvEvth_sticker_bot**.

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

Open "Settings" → "AI emoji" and enter the API address, API Key and model name. Any vision model compatible with the OpenAI Chat Completions format works, such as OpenAI, Gemini, Moonshot or OneAPI-style relays. The API Key is stored in the system's credential manager.

- Pick the model from the list your API provides (arrow on the right of the field), type to filter it, or just enter a name
- An empty model name uses `gemini-3.5-flash-lite`
- An empty API address uses the official OpenAI address; for Gemini, enter `https://generativelanguage.googleapis.com/v1beta/openai/`
- With `gemini-decision-2` as the model (relays may call it `google/gemini-decision-2`) the app switches to Gemini’s decision API and chooses from about 250 common emoji. The API address stays the same; a relay must support `/v1/decisions`
- If the API address points to the local machine (localhost / 127.0.0.1), the key may be empty

Recognition uses the final sticker area (with crop, rounded corners and mirroring applied); for videos, several frames are combined into one image.
</details>

<details>
<summary><b>Conversion fails or says the file is too large</b></summary>

Long clips with complex, fast-moving content may exceed 256 KB even at the lowest frame rate. Shorten the clip or crop away unneeded area. If "Fast" is selected at the bottom of the window, switch to the default "High quality" (two-pass encoding with light denoising, better quality at the same size). Failed stickers are marked red; click one to see why and retry it. The full record is under "Settings" → "About" → "View log".
</details>

<details>
<summary><b>Where are settings and caches stored?</b></summary>

On Windows, stickers are saved to `output` in the program folder by default, and the autosaved list and converted results to `data` in the same folder. If the program folder is not writable (for example in Program Files), `TG_Stickers` on the desktop and `%LOCALAPPDATA%\TelegramStickerMaker` are used instead. Settings are always in `%LOCALAPPDATA%\TelegramStickerMaker`. On macOS, stickers go to `TG_Stickers` on the desktop and everything else to `~/Library/Preferences/TelegramStickerMaker`.

In the default location, stickers and custom emoji go to separate `sticker` and `emoji` folders. Change the locations or clear the cache under "Settings" → "Output" and "Storage". When replacing the portable version, run the new one once (it picks up your list) and move your stickers out of `output` before deleting the old folder. Uninstalling keeps this data; upgrading from 0.3 keeps your existing settings and list.
</details>

## 🛠️ Development

Rust · Slint · FFmpeg 8.1 · libwebp. Building, testing, packaging and releasing: [docs/development.md](docs/development.md) (Chinese). Version history: [CHANGELOG.md](CHANGELOG.md).

## 🙏 Acknowledgements

This app uses open-source components including [Slint](https://slint.dev/) (GPL v3), [FFmpeg](https://ffmpeg.org/) (LGPL), [Skia](https://skia.org/), [libwebp](https://chromium.googlesource.com/webm/libwebp), [Lucide](https://lucide.dev/) icons and [Unicode CLDR](https://cldr.unicode.org/) data. Their licences are in `THIRD_PARTY_NOTICES.txt` inside the package.

## 📄 License

This project is released under [GPL-3.0](LICENSE). If you distribute a modified version or software based on this project, you must also publish its source code under GPL-3.0.
