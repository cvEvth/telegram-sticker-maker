<p align="center">
  <img src="resources/icons/app_256.png" width="128" alt="cvEvth Sticker Maker">
</p>

<h1 align="center">cvEvth Sticker Maker</h1>

<p align="center">
  <a href="README.md">简体中文</a> · <b>English</b> · <a href="README.ru.md">Русский</a>
</p>

<p align="center">
  A desktop tool for Windows and macOS that converts videos, GIFs and images to Telegram stickers in bulk<br>
  Trim clips, crop, set emoji and keywords, and also export for WeChat, QQ, WhatsApp, LINE and Discord, or as GIF<br>
  <sub>Formerly Telegram Sticker Maker</sub>
</p>

<p align="center">
  <a href="https://github.com/cvEvth/cvevth-sticker-maker/releases/latest"><img src="https://img.shields.io/github/v/release/cvEvth/cvevth-sticker-maker?label=latest" alt="Latest release"></a>
  <a href="https://github.com/cvEvth/cvevth-sticker-maker/releases"><img src="https://img.shields.io/github/downloads/cvEvth/cvevth-sticker-maker/total?label=downloads" alt="Downloads"></a>
  <img src="https://img.shields.io/badge/Windows-10%20%2F%2011-0078d4" alt="Windows 10 / 11">
  <img src="https://img.shields.io/badge/macOS-12%2B%20(Apple%20Silicon)-000000" alt="macOS 12+ (Apple Silicon)">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-blue" alt="GPL-3.0"></a>
</p>

<p align="center">
  <a href="https://github.com/cvEvth/cvevth-sticker-maker/releases/latest"><b>⬇️ Download latest</b></a>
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
- **Other platforms**: switch the output platform in the bottom bar to make stickers for WeChat, QQ, WhatsApp, LINE and Discord, or plain GIFs; dimensions, format and file size follow each platform, see the [specs](#-specs-for-other-platforms)
- **Size control**: bitrate and frame rate are planned from duration and motion, with two-pass encoding; output over 256 KB is re-encoded at a lower bitrate or frame rate, and undersized output at a higher bitrate; images are kept lossless where possible
- **Quality and frame rate**: measures how fast things move to find the lowest frame rate that still looks smooth, and spends the rest of the size on quality. If the picture is already clean, more frames are kept. When size is tight, the picture is softened slightly to avoid blocky artifacts, and the rate drops further only if that is not enough. When animations for other platforms have to lose frames, repeated and barely changing ones go first and fast motion keeps more
- **Videos longer than 3 seconds**: all frames are kept and only the duration in the file header is rewritten to 2.99 s, which passes the @Stickers bot's duration check. This relies on the bot reading only the header duration and may stop working if Telegram changes its rules
- **Input formats**: MP4, MKV, WebM, MOV, AVI, FLV, GIF, APNG, animated WebP, PNG, JPG, WebP, BMP, TIFF, HEIC; transparency in videos, GIFs and PNGs is preserved
- **Import from links**: paste links from X (Twitter), pixiv, Bilibili, YouTube and other sites to download their images and videos into the list, or import whole sticker packs from LINE, QQ, Bilibili, sticker.ly, 7TV and Signal; several links at once are supported
- **Custom emoji**: 100×100 mode for making Custom Emoji sets in bulk
- **Automatic splitting**: the bottom bar shows the current count against the pack limit (120 stickers or 200 emoji); larger sets are split into several zip files
- **Incremental conversion**: parallel processing across CPU cores; finished results are kept, and only modified stickers are converted again

### 🎬 Editing

- **Trim and crop**: drag the start and end points on a timeline with thumbnails, and cut several clips from one video; the crop box supports aspect-ratio lock, rounded corners, circles and mirroring; clips preview on loop
- **Bulk changes**: set the crop ratio, corners, mirroring and mosaic for all selected stickers
- **AI upscaling** (Windows): enlarges and restores small or blurry pictures, still or animated. Made for anime; photos and live-action footage lose texture. It runs locally with [Real-CUGAN](https://github.com/nihui/realcugan-ncnn-vulkan), which is fetched from GitHub and checked against its SHA-256 when you first turn it on
- **Before / after comparison**: choose “Compare” on the right and drag the slider between original and result; animations play in sync. Enlarge it for slider, side by side, fade, blink and difference views, with zoom and pan
- **Emoji and keywords**: a searchable emoji panel (Chinese / English / Russian) with bulk assignment; keywords already used in the list are offered as you type; an OpenAI-compatible vision model can pick emoji from the picture

### 💡 Other

- **Undo and redo**: adding, removing, reordering, cropping and emoji changes (`Ctrl+Z`)
- **Autosave**: the list and all edits are saved automatically and restored on restart; originals and edits can be exported to continue on another computer
- **Language and theme**: English, Simplified Chinese and Russian; light and dark; both follow the system by default

## 📦 Download

Download from [Releases](https://github.com/cvEvth/cvevth-sticker-maker/releases/latest):

| File | Description |
|---|---|
| `cvEvthStickerMaker-x.y.z-win64-setup.exe` | Installer; installs for the current user by default, no admin rights required |
| `cvEvthStickerMaker-x.y.z-win64.zip` | Portable version; unzip and run `cvEvthStickerMaker.exe` |
| `cvEvthStickerMaker-x.y.z-macos-arm64.dmg` | macOS version; open it and drag the app into Applications |

The Windows version can update itself: when a new version is out, click the notice in the top bar to download, install and restart. Startup checks can be turned off under "Settings" → "About".

Requirements: Windows 10 / 11, 64-bit; macOS 12 or later on Apple Silicon. All packages include the required runtimes.

## 🚀 Quick start

1. **Drag** videos, GIFs, images or folders **into the window**, or click "Add"; you can also paste a link in the main window with `Ctrl+V`
2. Select a sticker and set its emoji and keywords on the right; **double-click** it to open the trim view, where you can trim clips or crop the frame
3. Click "Convert" in the bottom-right corner. The output folder receives `TG_Stickers_<date>_<time>.zip` (`TG_Emoji_<date>_<time>.zip` for custom emoji), containing the stickers and a `stickers.json` with their emoji and keywords. For another platform, choose it first at the left of the bottom bar

The right-click menu includes AI emoji and converting only the selected stickers. The More menu in the top-right corner exports originals, edits and original-quality clips.

### 🧩 Emoji mosaic

Select an image, GIF or video, click "Mosaic…" on the right and set the number per row and the number of rows. Converting splits the picture into a set of 100×100 custom emoji. Create an emoji pack from them and send them in Telegram row by row, in number order, to restore the picture.

- A mosaic remains one item in the list, shown with its cut lines, and can be changed at any time
- For videos, every tile plays the same segment, so the tiles stay in sync
- Rounded corners and circles apply to the outer edge of the whole picture
- In the editor, "Lock 6:4" (per row : rows) fixes the crop box to the mosaic ratio so that no edges are cut off

### ✂️ Trim and crop

One video can be cut into several clips, each with its own start and end, crop box, rounded corners, mirroring and emoji. On the timeline, drag either end of a clip to change its start or end, drag the middle to move the whole clip, and use the mouse wheel to zoom the timeline.

Common shortcuts:

| Key | Action |
|---|---|
| `Space` | Play / pause |
| `[` `]` | Set the start / end at the playhead |
| `←` `→` | Step back / forward; `Shift` for a big step, `Ctrl` for one frame |
| `N` | Add a clip from the playhead |
| `C` / `M` | Crop on or off / mirror |
| `Esc` | Return to the list (changes are saved automatically) |

![Trim and crop window](docs/screenshots/editor.png)

### 🎉 Create a sticker pack

After converting, create your Telegram sticker pack at **[sticker.cvevth.top/new](https://sticker.cvevth.top/new)**, or send the zip to the Telegram bot **@cvEvth_sticker_bot**.

<p align="center"><img src="docs/screenshots/done-dialog.png" width="540" alt="Conversion result"></p>

## 📐 Telegram sticker specs

Output follows these official requirements:

| Type | Size | Format | Max file size |
|---|---|---|---|
| Video sticker | 512 px on the long side | WebM (VP9), no audio, ≤ 3 s, ≤ 30 fps | 256 KB |
| Static sticker | 512 px on the long side | WebP, transparency allowed | 512 KB |
| Custom emoji | 100×100 | WebM video / WebP static | 64 KB |

Videos longer than 3 seconds are not cut; see "Videos longer than 3 seconds" under Features.

## 📱 Specs for other platforms

| Platform | Animated | Static | Max file size (animated / static) | Max length |
|---|---|---|---|---|
| WeChat | GIF, long side ≤ 512 px | PNG, long side ≤ 512 px | 10 MB / 10 MB | — |
| QQ | GIF, long side ≤ 512 px | PNG, long side ≤ 512 px | 10 MB / 10 MB | — |
| WhatsApp | WebP, 512×512 | WebP, 512×512 | 500 KB / 100 KB | 10 s |
| LINE | APNG, within 320×270, 5–20 frames | PNG, within 370×320 | 1 MB / 1 MB | 4 s |
| Discord | APNG, 320×320 | PNG, 320×320 | 500 KB / 500 KB | 5 s |
| GIF | GIF, long side ≤ 512 px | GIF, long side ≤ 512 px | 5 MB / 5 MB | — |

- Animations run at up to 30 fps. Files over the limit get fewer colors and frames; WeChat, QQ and GIF output may also be scaled down
- LINE requires a whole number of seconds, so playback speed is adjusted slightly
- Clips over the maximum length are reported for trimming, not cut automatically
- The WeChat and QQ limits apply to sending in chats and adding as custom stickers. The WeChat sticker platform and the QQ emoji store have their own submission specs
- GIF has no partial transparency, so edges are either opaque or fully transparent

## ❓ FAQ

<details>
<summary><b>Windows says "Windows protected your PC" when I open it</b></summary>

The app is not code-signed, so Windows SmartScreen reports an "unknown publisher". Click "More info" → "Run anyway". Each release's notes list SHA-256 checksums for verifying the download.
</details>

<details>
<summary><b>macOS says the developer cannot be verified / the app can't be opened</b></summary>

The macOS version is not notarized by Apple and is blocked on first launch. In System Settings → Privacy & Security, click "Open Anyway", or run `xattr -dr com.apple.quarantine /Applications/cvEvthStickerMaker.app` in Terminal. This is needed only once.
</details>

<details>
<summary><b>Using AI emoji</b></summary>

Open "Settings" → "AI emoji" and enter the API address, API Key and model name. Any vision model compatible with the OpenAI Chat Completions format works, such as OpenAI, Gemini, Moonshot or OneAPI-style relays. The API Key is stored in the system's credential manager.

- The model name can be chosen from the list provided by the API (arrow on the right of the field; type to filter) or entered directly
- An empty model name uses `gpt-6-luna`
- An empty API address uses the official OpenAI address; for Gemini, enter `https://generativelanguage.googleapis.com/v1beta/openai/`
- With `gemini-decision-2` as the model (relays may call it `google/gemini-decision-2`), the Gemini decision API is used and emoji are chosen from about 250 common ones. The API address stays the same; a relay must support `/v1/decisions`
- The prompt can be edited in the settings to describe how emoji should be chosen, e.g. “cat emoji only”; the reply format is added automatically. Clear it or click “Reset” to restore the default
- If the API address points to the local machine (localhost / 127.0.0.1), the key may be empty

Recognition uses the final sticker area (with crop, rounded corners and mirroring applied); for videos, several frames are combined into one image.
</details>

<details>
<summary><b>Sites supported by "Import from links"</b></summary>

- **X (Twitter)**: images, videos and GIFs in a post, or in the post it quotes if it has none of its own. Posts are looked up through the public third-party API [FixTweet](https://github.com/FxEmbed/FxEmbed), with [vxTwitter](https://github.com/dylanpdx/BetterTwitFix) as a fallback; only the post ID is sent
- **pixiv**: all original images of illustrations and manga; animations keep the duration of each frame
- **Sticker packs** (animated stickers stay animated)
  - LINE: stickers and emoji, e.g. `store.line.me/stickershop/…`, `line.me/S/sticker/…`
  - QQ: packs from the emoticon store, e.g. `zb.vip.qq.com/…/emoticonmall/detail?id=…`
  - Bilibili: emote packs in decorations and collections, e.g. `bilibili.com/h5/mall/…`
  - sticker.ly (`sticker.ly/s/…`), 7TV emotes and emote sets (`7tv.app/…`), Signal (`signal.art/addstickers/…`, `signalstickers.org/pack/…`)
- **Direct image and video addresses**
- **Other sites**: Bilibili, YouTube, TikTok and more, downloaded with [yt-dlp](https://github.com/yt-dlp/yt-dlp) at up to 1080p. On first use, and with your confirmation, yt-dlp is fetched from GitHub and checked against its SHA-256; if a site changes and downloads start failing, update it in "Import from links"

Content that requires signing in, such as R-18 works on pixiv, is not supported. Files are kept in the `links` folder of the data directory; clearing the cache deletes the unused ones. Please respect each site's terms and the author's permissions.
</details>

<details>
<summary><b>Conversion fails or says the file is too large</b></summary>

Long clips with complex, fast-moving content may exceed 256 KB even at the lowest frame rate. Shorten the clip or crop away unneeded area. If the result looks blurry, make sure "Fast conversion" is off under "Settings" → "Output". Failed stickers are marked red; select one to see the reason and retry. The full record is under "Settings" → "About" → "View log".
</details>

<details>
<summary><b>Location of settings and caches</b></summary>

On Windows, stickers are saved to `output` in the program folder by default, and the autosaved list and converted results to `data` in the same folder. If the program folder is not writable (for example in Program Files), `TG_Stickers` on the desktop and `%LOCALAPPDATA%\cvEvthStickerMaker` are used instead. Settings are always in `%LOCALAPPDATA%\cvEvthStickerMaker`. On macOS, stickers go to `TG_Stickers` on the desktop and everything else to `~/Library/Preferences/cvEvthStickerMaker`.

In the default location, stickers and custom emoji go to separate `sticker` and `emoji` folders. Change the locations or clear the cache under "Settings" → "Output" and "Storage". To update the portable version, run the new one once to migrate the list and move your stickers out of the old `output` folder before deleting the old version. Uninstalling keeps this data; upgrading from 0.3 keeps your existing settings and list.
</details>

## 🛠️ Development

Rust · Slint · FFmpeg 8.1 · libwebp. Building, testing, packaging and releasing: [docs/development.md](docs/development.md) (Chinese). Version history: [CHANGELOG.md](CHANGELOG.md).

## 🙏 Acknowledgements

This app uses open-source components including [Slint](https://slint.dev/) (GPL v3), [FFmpeg](https://ffmpeg.org/) (LGPL), [Skia](https://skia.org/), [libwebp](https://chromium.googlesource.com/webm/libwebp), [Lucide](https://lucide.dev/) icons and [Unicode CLDR](https://cldr.unicode.org/) data. Their licences are in `THIRD_PARTY_NOTICES.txt` inside the package.

## 📄 License

This project is released under [GPL-3.0](LICENSE). If you distribute a modified version or software based on this project, you must also publish its source code under GPL-3.0.
