# 开发指南

技术栈：Rust（edition 2024）· [Slint](https://slint.dev/) 1.19（Skia 渲染）· FFmpeg 8.1（LGPL 共享库，直接链接）· libwebp。
支持 Windows 和 macOS；Linux 未验证。

版本改动见 [CHANGELOG.md](../CHANGELOG.md)。

## 环境

| 依赖 | 说明 |
|---|---|
| Rust 1.101 或更新 | `rustup toolchain install stable` |
| Visual Studio 2022 或更新的 Build Tools | 勾选「使用 C++ 的桌面开发」；macOS 为 Xcode Command Line Tools |
| 精简版 FFmpeg 8.1 | 由 `scripts/build-ffmpeg.sh` 编译，见下文；`FFMPEG_ROOT` 指向输出目录，默认 `D:\deps\ffmpeg-slim` |
| 完整版 FFmpeg 8.1 | 测试用它生成素材：[BtbN 构建](https://github.com/BtbN/FFmpeg-Builds/releases) 的 `ffmpeg-n8.1-latest-win64-lgpl-shared-8.1.zip`；`CSM_TEST_FFMPEG` 指向其中的 `ffmpeg.exe`，默认 `D:\deps\ffmpeg\bin\ffmpeg.exe` |
| Inno Setup 6（可选） | 仅打安装程序时需要；`ISCC` 指向 `ISCC.exe` |
| Python 3（可选） | 仅打包时收集第三方许可证需要 |

Skia 用预编译包，首次编译时自动下载。下载不了时，把包放到本地并设 `SKIA_BINARIES_URL=file://…/skia-binaries-{key}.tar.gz`。

### 精简版 FFmpeg

现成的完整版约 166 MB，大部分是用不到的编码器和滤镜。`scripts/build-ffmpeg.sh` 从源码编译随程序分发的版本：读取格式和解码器全部保留，编码器、滤镜和写出格式只留程序用到的。在 [MSYS2](https://www.msys2.org/) 的 UCRT64 终端里运行：

```bash
pacman -S --needed make diffutils perl mingw-w64-ucrt-x86_64-{gcc,nasm,meson,ninja,pkgconf,zlib,bzip2,xz}
scripts/build-ffmpeg.sh /d/deps/ffmpeg-slim
```

源码包会自动下载并核对 SHA-256。代码里用到新的滤镜、编码器或导出格式时，先加进脚本里的清单，否则会在运行时报错。升级版本时同步修改 `packaging/THIRD_PARTY_NOTICES.txt`。只想改界面时，也可以把 `FFMPEG_ROOT` 指向完整版。

## 构建与测试

```bat
cargo run -p csm-app              :: 编译并运行
cargo test --workspace            :: 全部测试
cargo clippy --workspace --all-targets
cargo build --release -p csm-app
```

编译时会把 FFmpeg 的 DLL 链接到程序旁边，`target\debug\cvEvthStickerMaker.exe` 可直接运行。

测试用完整版 FFmpeg 现场生成素材，再用精简版读取和转换，覆盖规则、转换、播放、导入导出、AI 请求和链接导入（本机模拟接口）、译文是否齐全。

### 用脚本操作真实界面

调试版设环境变量 `CSM_SCRIPT=脚本文件` 后，会按脚本点击、拖动、输入和截图，命令见 `crates/app/src/script.rs`。务必同时设 `CSM_CONFIG_DIR` 指向临时目录：这样不会碰到真实的设置和列表，密钥也只放在内存里。

```
size 1280 800
drop D:\素材\猫.mp4
wait 3000
dclick 200 200
shot editor.png
quit
```

## 打包

```bat
powershell -ExecutionPolicy Bypass -File scripts\package.ps1
```

在 `dist\` 下生成：

- `cvEvthStickerMaker-<版本>-win64.zip`：便携版，含 FFmpeg、VC++ 运行库与第三方许可证
- `cvEvthStickerMaker-<版本>-win64-setup.exe`：Inno Setup 安装程序，默认按当前用户安装，无需管理员权限；找不到 `ISCC.exe` 时跳过

版本号取自 `Cargo.toml`，可用环境变量 `CSM_VERSION` 覆盖。

macOS 用 `scripts/package-macos.sh` 生成 `dist/cvEvthStickerMaker-<版本>-macos-<arch>.dmg`，需要 `FFMPEG_ROOT` 指向 FFmpeg 共享库（编译参数见 `.github/workflows/macos.yml`）。只做 ad-hoc 签名，不做公证：在其他 Mac 上首次打开会提示「无法验证开发者」，处理方法见 README 常见问题。

## 发版

1. 修改 `Cargo.toml` 中的 `version`，运行一次 `cargo check` 更新 `Cargo.lock`
2. 在 [CHANGELOG.md](../CHANGELOG.md) 添加 `## vX.Y.Z` 一节，列出本版改动（放在 Release 说明开头）；未添加时自动列出上一版以来的提交标题
3. 提交并推送
4. 打标签并推送：

```bat
git tag v0.2.0
git push origin v0.2.0
```

### Windows 版

推送 `v` 开头的标签后，`.github/workflows/release.yml` 在 Windows 上构建、测试、打包，成功后创建 GitHub Release，上传安装程序和便携 zip，附 SHA-256。失败时不发布。版本号取自标签。

- **PR**：向 `master` 提 PR 时执行同样的构建、测试和打包，不发布；版本号取自 `Cargo.toml`。安装包保留在该次运行的 Artifacts 中 7 天。同一 PR 推送新提交时，取消未完成的上一次检查。
- **手动运行**：在 Actions 页面运行并填写版本号，只构建打包，产物保留 7 天，不发布 Release。

发布说明模板为 `packaging/release-notes.md`。

### macOS 版

`.github/workflows/macos.yml` 独立于 Windows 发版，失败不影响 Windows 版发布：

- **PR**：在 macOS（Apple Silicon）上构建、测试、打包 DMG，DMG 保留在该次运行的 Artifacts 中 7 天。不应设为合并必需的检查。
- **发版后自动补包**：推送标签触发的 Release 工作流成功后，用同一标签的代码构建 DMG，上传到该 Release，并将 SHA-256 追加到发布说明的校验和中。失败时仅在 Actions 中显示。
- **手动补包**：在 Actions → macOS → Run workflow 中填写已发布的标签（如 `v0.4.0`），用所选分支（默认 master）的最新代码构建 DMG 并上传到该 Release，替换同名文件。构建的代码可能比该标签新。

libwebp / libvpx / opus 用 vcpkg 静态库；FFmpeg 从源码编译成共享库（版本见工作流中的 `FFMPEG_MAC_TAG`，LGPL），库的安装名为 `@rpath/…`，打包时放进 `.app/Contents/Frameworks`。工作流检查 FFmpeg 只依赖系统库和自带的库，并包含 libvpx-vp9、libwebp、libopus 编码器。更新库版本时同步修改 `packaging/macos/THIRD_PARTY_NOTICES.txt`。

### 软件内更新

实现见 `crates/services/src/update.rs`（查询、下载、替换）和 `crates/app/src/updates.rs`（界面）。发版时不要改动它依赖的内容：

- 附件名以 `-win64-setup.exe`、`-win64.zip` 结尾，zip 内的程序名为 `cvEvthStickerMaker.exe`
- 发布说明中有标题含「更新内容」的一节
- GitHub 为附件生成的 SHA-256；缺少时不自动安装，只打开下载页

安装版（程序旁有 `unins000.exe`）静默运行新的安装包；便携版直接替换程序文件，不动 `data` 和 `output`。调试版可设 `CSM_UPDATE_URL` 指向 `http://127.0.0.1:端口/…` 的模拟接口，走一遍完整流程；开发时的 `target` 文件夹不会被替换。

## 目录结构

```
crates/
  core/       数据模型与规则：任务、命名、裁切、画质规划、关键词、清单格式、多语言。不依赖 FFmpeg 和界面
  media/      视频引擎：解析、取帧、播放、贴纸编码、各平台输出、WebP、原画质导出
  services/   设置、会话、清单、压缩包、导入导出、密钥、AI、更新检查
  app/        桌面程序：src 是逻辑，ui 是界面（.slint），assets 是图标和 Emoji 数据
translations/ 英语 / 俄语译文，说明见其中的 README
packaging/    安装脚本（Inno Setup）、第三方许可证、发布说明模板、macOS 配置
scripts/      打包脚本
resources/    程序图标
docs/         开发文档与 README 截图
```

`app/src` 的主要文件：`app.rs` 是全局状态和界面刷新，`doc.rs` 是列表与撤销，`editor.rs` 是剪辑页，`convert.rs` 是批量转换，`jobs.rs` 是添加 / 导入 / 导出 / AI 等后台任务，`links.rs` 是从链接导入，`results.rs` 是转换结果缓存。

画面的处理顺序是先镜像、再裁切，`StickerTask.crop` 用的是镜像后画面的坐标。

## 输出平台

各平台的尺寸、格式、体积和时长要求都在 `core/src/platforms.rs`；`OutputMode::target()` 为 `None` 的是 Telegram，走 `media/src/encoder.rs` 的 WebM / WebP 流程，其余走 `media/src/platform.rs`：

- 画面只处理一次，留在内存或临时文件里，之后各次尝试都从这里取。Telegram 的 60、50 帧原片全部留着，挑 20 帧时间隔才均匀
- `timeline.rs` 决定留下哪些帧：没有变化的画面合并，其余用动态规划求总差距最小的分法。帧数只按固定比例减少（`KEEP`），间隔才均匀
- 帧率的原则是不显得卡的前提下画质尽量好。`motion.rs` 把画面缩小后按块匹配，量出东西每秒移动多少个画面；闪烁和切换场景找不到对应的位置，不算在动。`encode_plan.rs` 的 `smooth_fps` 由此算出最低帧率
- Telegram：先按最高帧率快速编一份，由 `judge.rs` 估计画面还原（与编码前的画面比较轮廓，GMSD，按 VMAF 拟合到 0～98.5 分）。达到 `CLEAN` 就用最高帧率；否则再按最低帧率编一份，两次的分数定出其他档的估计值，选出够清楚的最高一档。都不够清楚时用最低帧率，并再编一份柔化的（先缩到 `SOFT_SCALE` 再放回来，去掉细纹理），分数相差在 `soft_margin` 以内也选柔化：分数把发软和色块算得一样重，看起来却是色块刺眼得多。低于 `BROKEN` 时已经碎成色块，才再降帧率。动得快时不靠降帧换画质：每帧之间差得更多，画面也干净不了多少。表情拼图的各块必须同步，不试编，按比特数估计
- 其他平台：`platforms.rs` 的 `least_quality` 是每种帧数下的画质下限，低于下限就再减几帧；定下帧数后按体积把画质提到刚好装满。`setting()` 是画质 0～1 对应的颜色数、容差和 WebP 质量
- 以上阈值和各档组合都是在实拍和动漫素材上看画面定的，改动后要重新对比
- `palette.rs` 选颜色表，GIF 的各个场景颜色差得多时各用一张；`animation.rs` 写 GIF 和 APNG，相邻两帧只存变化的矩形，颜色容差按局部纹理分配：平整处收紧，否则会留下残影和杂点。动态 WebP 用 libwebp 的 WebPAnimEncoder
- 改动会影响成品时，把 `app/src/results.rs` 的 `ENGINE` 加一，否则会继续用以前的缓存
- 随程序分发的 FFmpeg 不含 GIF、APNG 编码器，也不需要

增加平台时，在 `OutputMode` 末尾加一项，补全 `platforms.rs`、`ui/theme.slint` 里的图标和 README 的规格表；图标取自 [Simple Icons](https://simpleicons.org/)（CC0）；`media/tests/engine.rs` 的 `PLATFORMS` 也要加上。

## AI 超分

`StickerTask.upscale` 开启时，`media/src/upscale.rs` 在编码前先把片段的每一帧（已镜像、裁切）存成 PNG，用 Real-CUGAN 放大，再合成新的素材（动图为 PNG 编码的 MKV，保留各帧时长），后面的流程不变。圆角在最后编码时才做。

- 放大倍数按成品尺寸取 2～4 倍；比成品还大的先缩到成品大小
- 用 `models-se` 的最强降噪（`-n 3`）：小图大多压缩过，不降噪会把噪点当成细节画出来。与 Real-ESRGAN 的动漫模型对比过：它更慢，线条会变粗变黑，且没有可用显卡时不能运行
- 组件不随程序分发，由 `services/src/upscaler.rs` 下载固定版本并核对写在代码里的 SHA-256。换版本时同步修改校验值，并重新对比画面
- 放大后的素材缓存在数据目录的 `upscaled` 文件夹，最多 1 GB；改圆角、换平台（倍数不变时）不用重新放大。换模型或参数时要改 `app/src/results.rs` 的 `upscale_key`，并把 `ENGINE` 加一
- 没有可用的 Vulkan 显卡时组件自动改用 CPU，约慢 4 倍
- 测试需要真正的组件：设 `CSM_TEST_UPSCALER` 指向 `realcugan-ncnn-vulkan.exe`，不设时跳过

## 从链接导入

`services/src/links.rs` 识别链接：推文经 FixTweet / vxTwitter 的公开接口查询，pixiv 用网页版接口，图片和视频的直接地址直接下载，贴纸包见 `services/src/packs.rs`，其余交给 `services/src/ytdlp.rs`。

- yt-dlp 不随程序分发。用到时从 GitHub 最新的 Release 下载到数据目录的 `tools` 文件夹，与同一 Release 的 `SHA2-256SUMS` 核对
- 程序发出的请求使用自己的 User-Agent。yt-dlp 默认冒充浏览器，会被 B 站拦截，因此下载 B 站视频时也替换为它
- pixiv 动图是一组 JPEG 和各帧时长，由 `csm_media::export::join_frames` 原样封装成 MKV
- 贴纸包用各平台免登录的接口：先取清单，再由 `links::in_parallel` 同时下载 6 张，按原顺序添加
- Signal 贴纸包是加密的，密钥在分享链接的 `#` 之后，只在本机使用，不会发送出去；signalstickers.org 的页面链接不含密钥，从它的公开目录中查
- `b23.tv`、`lin.ee` 短链接先查出实际地址再识别
- 测试使用本机模拟接口。怀疑网站接口有变时，运行 `cargo test -p csm-services -- --ignored --nocapture real_sites` 访问真实网站

## 界面翻译

界面文字以简体中文写在代码中：Rust 用 `tr!("已添加 {n} 张", n = 3)`，Slint 用 `T.t("添加")`。译文在 `translations/en.json`、`ru.json`，漏译或占位符不一致时 `cargo test -p csm-core` 会报错并列出具体条目，详见 [translations/README.md](../translations/README.md)。
