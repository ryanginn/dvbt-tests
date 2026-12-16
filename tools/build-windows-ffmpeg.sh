#!/usr/bin/env bash
# Cross-compiles a static ffmpeg.exe (with libx264, schannel TLS for https/HLS, zlib)
# for 64-bit Windows. Needs: mingw-w64, nasm, make, curl, libz-mingw-w64-dev.
# Output: dist/windows-deps/ffmpeg.exe (+ licence files).
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
WORK=${WORK:-$ROOT/target/windows-deps-build}
OUT=$ROOT/dist/windows-deps
HOST=x86_64-w64-mingw32
FFMPEG_VER=7.1.1
FFMPEG_SHA=733984395e0dbbe5c046abda2dc49a5544e7e0e1e2366bba849222ae9e3a03b1
X264_COMMIT=b35605ace3ddf7c1a5d67a2eb553f034aef41d55   # x264 "stable" branch, 2025-06-08
X264_SHA=6eeb82934e69fd51e043bd8c5b0d152839638d1ce7aa4eea65a3fedcf83ff224
mkdir -p "$WORK" "$OUT"
cd "$WORK"
P=$WORK/ffprefix
fetch() { local f="$2"; [ -f "$f" ] || curl -sSL -o "$f" "$1"; echo "$3  $f" | sha256sum -c --quiet; }
fetch https://ffmpeg.org/releases/ffmpeg-$FFMPEG_VER.tar.xz ffmpeg-$FFMPEG_VER.tar.xz $FFMPEG_SHA
fetch https://code.videolan.org/videolan/x264/-/archive/$X264_COMMIT/x264-$X264_COMMIT.tar.bz2 x264-$X264_COMMIT.tar.bz2 $X264_SHA

rm -rf "$P" x264-$X264_COMMIT ffmpeg-$FFMPEG_VER
tar xf x264-$X264_COMMIT.tar.bz2
(cd x264-$X264_COMMIT && ./configure --host=$HOST --cross-prefix=$HOST- --prefix="$P" \
   --enable-static --disable-cli --enable-pic >/dev/null && make -j"$(nproc)" >/dev/null && make install >/dev/null)

tar xf ffmpeg-$FFMPEG_VER.tar.xz
cd ffmpeg-$FFMPEG_VER
PKG_CONFIG_LIBDIR="$P/lib/pkgconfig" ./configure --prefix="$P" --arch=x86_64 --target-os=mingw32 \
  --cross-prefix=$HOST- --pkg-config=pkg-config --pkg-config-flags=--static \
  --enable-gpl --enable-version3 --enable-libx264 --enable-schannel --enable-zlib \
  --disable-autodetect --enable-w32threads \
  --disable-doc --disable-ffplay --disable-ffprobe --disable-debug \
  --enable-static --disable-shared \
  --extra-cflags="-I$P/include" --extra-ldflags="-L$P/lib -static" >/dev/null
make -j"$(nproc)" >/dev/null
$HOST-strip ffmpeg.exe
cp ffmpeg.exe "$OUT/ffmpeg.exe"
cp COPYING.GPLv3 "$OUT/LICENSE-ffmpeg-GPLv3.txt"
cp "$WORK/x264-$X264_COMMIT/COPYING" "$OUT/LICENSE-x264.txt"
cat >> "$OUT/SOURCES.txt" <<S
ffmpeg.exe      FFmpeg $FFMPEG_VER (https://ffmpeg.org/releases/ffmpeg-$FFMPEG_VER.tar.xz, sha256 $FFMPEG_SHA)
                with x264 $X264_COMMIT (https://code.videolan.org/videolan/x264), GPL; built by tools/build-windows-ffmpeg.sh
S
echo "ffmpeg.exe: $($HOST-objdump -p "$OUT/ffmpeg.exe" | grep 'DLL Name' | awk '{print $3}' | sort -u | tr '\n' ' ')"
ls -la "$OUT/ffmpeg.exe"
