#!/usr/bin/env bash
# Usage: scripts/package-macos.sh [--skip-build]
#
# Builds TelegramStickerMaker.app and wraps it in a .dmg that contains the app plus an
# /Applications shortcut. The app is ad-hoc code signed; it is not notarized (no Developer ID here).
# Required environment:
#   FFMPEG_ROOT   FFmpeg 8.x shared build whose libraries use @rpath install names
#                 (bin/ffmpeg, include, lib; see the FFmpeg step in .github/workflows/macos.yml)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
: "${FFMPEG_ROOT:?set FFMPEG_ROOT to a shared FFmpeg 8 build}"
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-12.0}"

# ---- version: TSM_VERSION (CI tag), else the one in Cargo.toml
VERSION="${TSM_VERSION:-$(sed -n 's/^version = "\([0-9.]*\)"$/\1/p' Cargo.toml | head -1)}"
if ! [[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "invalid version '$VERSION' (expected x.y.z)" >&2
    exit 2
fi
echo "[package] version $VERSION"

if [ "${1:-}" != "--skip-build" ]; then
    cargo build --release --locked -p tsm-app
fi
EXE="${CARGO_TARGET_DIR:-target}/release/TelegramStickerMaker"
[ -x "$EXE" ] || { echo "release build not found: $EXE" >&2; exit 1; }

ARCH="$(lipo -archs "$EXE" | awk '{print $1}')"
NAME="TelegramStickerMaker-$VERSION-macos-$ARCH"
DIST="$ROOT/dist"
STAGE="$DIST/$NAME"
APP="$STAGE/TelegramStickerMaker.app"
rm -rf "$STAGE"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Frameworks" "$APP/Contents/Resources"

# ---- app bundle
sed "s/@VERSION@/$VERSION/g" packaging/macos/Info.plist.in > "$APP/Contents/Info.plist"
plutil -lint "$APP/Contents/Info.plist"
cp "$EXE" "$FFMPEG_ROOT/bin/ffmpeg" "$APP/Contents/MacOS/"
cp resources/icons/AppIcon.icns "$APP/Contents/Resources/"

# 只带用到的库，名字取程序里记录的那个（如 libavcodec.62.dylib）
needed() { otool -L "$1" | awk '/@rpath\//{sub("@rpath/", "", $1); print $1}'; }
for lib in $( { needed "$EXE"; needed "$FFMPEG_ROOT/bin/ffmpeg"; } | sort -u); do
    cp -L "$FFMPEG_ROOT/lib/$lib" "$APP/Contents/Frameworks/$lib"
done
# 库之间也会互相依赖，确认都带齐了
for file in "$APP"/Contents/Frameworks/*.dylib "$APP"/Contents/MacOS/*; do
    for lib in $(needed "$file"); do
        [ -f "$APP/Contents/Frameworks/$lib" ] || { echo "missing $lib (needed by $(basename "$file"))" >&2; exit 1; }
    done
done

# ---- licenses
RES="$APP/Contents/Resources"
cp LICENSE "$RES/LICENSE"
cp packaging/macos/THIRD_PARTY_NOTICES.txt "$RES/"
cp -R packaging/licenses "$RES/licenses"
cp "$FFMPEG_ROOT/LICENSE.txt" "$RES/licenses/LGPL-2.1.txt"
python3 scripts/collect-licenses.py "$(rustc -vV | sed -n 's/^host: //p')" "$RES/licenses/rust-crates.txt"

# ---- ad-hoc 签名：Apple Silicon 上未签名 / 签名损坏的 app 无法启动
codesign --force --sign - "$APP"/Contents/Frameworks/*.dylib "$APP/Contents/MacOS/ffmpeg"
codesign --force --sign - "$APP"
codesign --verify --deep --strict "$APP"
"$APP/Contents/MacOS/ffmpeg" -hide_banner -version | sed -n 1p

# ---- dmg
ln -s /Applications "$STAGE/Applications"
DMG="$DIST/$NAME.dmg"
rm -f "$DMG"
hdiutil create -volname "Telegram Sticker Maker $VERSION" \
    -srcfolder "$STAGE" -ov -format UDZO -fs HFS+ "$DMG" >/dev/null
rm -rf "$STAGE"
echo "[package] $DMG"
echo "[package] sha256 $(shasum -a 256 "$DMG" | awk '{print $1}')"
