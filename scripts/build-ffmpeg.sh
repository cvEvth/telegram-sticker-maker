#!/bin/bash
# 编译随程序分发的精简版 FFmpeg（Windows x64，LGPL 共享库）。在 MSYS2 的 UCRT64 环境里运行：
#   scripts/build-ffmpeg.sh <输出目录> [源码包目录] [编译目录]
# 需要 gcc、make、nasm、meson、ninja、pkgconf，以及 zlib / bzip2 / xz 的静态库。
#
# 解码器和读取格式全部保留（FFmpeg 自带的 + dav1d），能打开的素材与完整版一致；
# 编码器、滤镜、写出格式只留程序用到的，增删时对照 crates/core/src/filter_graph.rs 和 crates/media/src。
set -euo pipefail

FFMPEG=8.1.4 VPX=1.17.0 DAV1D=1.6.0 OPUS=1.6.1
out=${1:?用法: build-ffmpeg.sh <输出目录> [源码包目录] [编译目录]}
mkdir -p "$out" "${2:-$out/../ffmpeg-src}" "${3:-$out/../ffmpeg-build}"
out=$(cd "$out" && pwd) src=$(cd "${2:-$out/../ffmpeg-src}" && pwd) work=$(cd "${3:-$out/../ffmpeg-build}" && pwd)
deps=$work/deps jobs=${JOBS:-$(nproc)}
[ "${MSYSTEM:-}" = UCRT64 ] || { echo '请在 MSYS2 的 UCRT64 环境里运行' >&2; exit 1; }

# 解压到 $work/<名字>；源码包缺失时下载，内容必须与校验值一致
fetch() {
  local name=$1 file=$2 sum=$3 url=$4
  [ -f "$src/$file" ] || curl -fL --retry 3 -o "$src/$file" "$url"
  echo "$sum *$src/$file" | sha256sum -c --quiet -
  rm -rf "${work:?}/$name" && mkdir "$work/$name"
  tar -xf "$src/$file" -C "$work/$name" --strip-components=1
}
fetch vpx "libvpx-$VPX.tar.gz" 1020f184046187baa2985dbde38e0691f49c44088bca7a1842b0236c6081dc0a \
  "https://github.com/webmproject/libvpx/archive/refs/tags/v$VPX.tar.gz"
fetch dav1d "dav1d-$DAV1D.tar.xz" bf6e056c1260cd0de03bacc41a49c738809750c7c3544ec2629070dc512562b7 \
  "https://downloads.videolan.org/pub/videolan/dav1d/$DAV1D/dav1d-$DAV1D.tar.xz"
fetch opus "opus-$OPUS.tar.gz" 6ffcb593207be92584df15b32466ed64bbec99109f007c82205f0194572411a1 \
  "https://downloads.xiph.org/releases/opus/opus-$OPUS.tar.gz"
fetch ffmpeg "ffmpeg-$FFMPEG.tar.xz" 8155bdaf6640bfcec206d543a152832d1737a225eb64edf7d9e4f912f0f04bac \
  "https://ffmpeg.org/releases/ffmpeg-$FFMPEG.tar.xz"

rm -rf "$deps" && mkdir -p "$deps/lib/pkgconfig"
# 这里只放静态库，并且排在系统目录前面：成品不能依赖 MSYS2 的 DLL
for lib in z bz2 lzma pthread winpthread; do cp "$MINGW_PREFIX/lib/lib$lib.a" "$deps/lib/"; done

echo '== libvpx'
mkdir "$work/vpx/out" && cd "$work/vpx/out"
../configure --target=x86_64-win64-gcc --prefix="$deps" --as=nasm --enable-runtime-cpu-detect --disable-vp8-encoder \
  --disable-examples --disable-tools --disable-docs --disable-unit-tests --disable-install-bins --disable-debug > "$work/vpx.log" 2>&1
make -j"$jobs" >> "$work/vpx.log" 2>&1
make install >> "$work/vpx.log" 2>&1

meson_lib() {
  echo "== $1"
  cd "$work/$1"
  CC=gcc meson setup out --prefix="$(cygpath -m "$deps")" --libdir=lib --buildtype=release --default-library=static "${@:2}" > "$work/$1.log" 2>&1
  meson compile -C out >> "$work/$1.log" 2>&1
  meson install -C out >> "$work/$1.log" 2>&1
}
meson_lib dav1d -Denable_tools=false -Denable_tests=false
meson_lib opus -Dtests=disabled -Ddocs=disabled -Dextra-programs=disabled

echo '== FFmpeg'
cd "$work/ffmpeg"
join() { local IFS=,; echo "$*"; }
# aresample、scale、premultiply_dynamic 会在协商格式时自动插入；transpose、hflip、vflip、rotate 按素材的旋转信息插入
filters=(aformat alphaextract alphamerge anull aresample atadenoise atempo atrim blend crop format fps hflip null pad
  premultiply_dynamic rotate scale split transpose trim vflip xstack)
PKG_CONFIG_LIBDIR=$deps/lib/pkgconfig ./configure --prefix="$out" --arch=x86_64 --target-os=mingw64 \
  --pkg-config=pkg-config --pkg-config-flags=--static \
  --extra-cflags="-I$deps/include -DLZMA_API_STATIC" --extra-ldflags="-L$deps/lib -static-libgcc" \
  --enable-shared --disable-static --disable-debug --disable-doc --disable-ffplay --disable-ffprobe \
  --disable-avdevice --disable-network --disable-autodetect --disable-hwaccels \
  --enable-w32threads --enable-zlib --enable-bzlib --enable-lzma \
  --enable-libvpx --enable-libdav1d --enable-libopus --disable-decoder=av1 \
  --disable-encoders --enable-encoder=libvpx_vp9,libopus \
  --disable-muxers --enable-muxer=avi,flv,ipod,matroska,mov,mp4,webm \
  --disable-protocols --enable-protocol=file,pipe \
  --disable-filters --enable-filter="$(join "${filters[@]}")" > "$work/ffmpeg.log" 2>&1 || { tail -5 "$work/ffmpeg.log" ffbuild/config.log; exit 1; }
! grep 'did not match' "$work/ffmpeg.log" || exit 1
make -j"$jobs" >> "$work/ffmpeg.log" 2>&1
rm -rf "${out:?}"/{bin,include,lib,share,licenses}
make install >> "$work/ffmpeg.log" 2>&1
mv "$out"/bin/*.lib "$out/lib/"

# 许可证全文随程序分发
mkdir -p "$out/licenses"
cp COPYING.LGPLv2.1 "$out/LICENSE.txt"
cp "$work/vpx/LICENSE" "$out/licenses/libvpx.txt"
cp "$work/dav1d/COPYING" "$out/licenses/dav1d.txt"
cp "$work/opus/COPYING" "$out/licenses/opus.txt"
for lib in zlib/LICENSE bzip2/LICENSE winpthreads/COPYING; do
  cp "$MINGW_PREFIX/share/licenses/$lib" "$out/licenses/${lib%/*}.txt"
done

# 除自己的库外只允许依赖 Windows 自带的 DLL，否则换一台电脑就运行不了
bad=$(for f in "$out"/bin/*.dll "$out"/bin/ffmpeg.exe; do objdump -p "$f"; done | sed -n 's/.*DLL Name: //p' | sort -u |
  grep -viE '^(av|sw)[a-z]+-[0-9]+\.dll$|^api-ms-win-|^(kernel32|user32|advapi32|bcrypt|ole32|oleaut32|shell32|psapi|gdi32|ws2_32|secur32)\.dll$' || true)
[ -z "$bad" ] || { echo "依赖了不该依赖的库: $bad" >&2; exit 1; }
du -ch "$out"/bin/*
