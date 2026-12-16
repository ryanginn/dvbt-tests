#!/usr/bin/env bash
# Cross-compiles a static ffmpeg.exe (with libx264, libx265, schannel TLS for https/HLS, zlib,
# libxml2 for DASH .mpd sources)
# for 64-bit Windows. Needs: gcc/g++-mingw-w64-x86-64-win32, nasm, cmake, make, curl, libz-mingw-w64-dev.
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
X265_VER=4.1
X265_SHA=a31699c6a89806b74b0151e5e6a7df65de4b49050482fe5ebf8a4379d7af8f29
LIBXML2_VER=2.13.8
LIBXML2_SHA=277294cb33119ab71b2bc81f2f445e9bc9435b893ad15bb2cd2b0e859a0ee84a
mkdir -p "$WORK" "$OUT"
cd "$WORK"
P=$WORK/ffprefix
fetch() { local f="$2"; [ -f "$f" ] || curl -sSL -o "$f" "$1"; echo "$3  $f" | sha256sum -c --quiet; }
fetch https://ffmpeg.org/releases/ffmpeg-$FFMPEG_VER.tar.xz ffmpeg-$FFMPEG_VER.tar.xz $FFMPEG_SHA
fetch https://code.videolan.org/videolan/x264/-/archive/$X264_COMMIT/x264-$X264_COMMIT.tar.bz2 x264-$X264_COMMIT.tar.bz2 $X264_SHA
fetch https://bitbucket.org/multicoreware/x265_git/downloads/x265_$X265_VER.tar.gz x265_$X265_VER.tar.gz $X265_SHA
fetch https://download.gnome.org/sources/libxml2/${LIBXML2_VER%.*}/libxml2-$LIBXML2_VER.tar.xz libxml2-$LIBXML2_VER.tar.xz $LIBXML2_SHA

rm -rf "$P" x264-$X264_COMMIT ffmpeg-$FFMPEG_VER x265_$X265_VER libxml2-$LIBXML2_VER
tar xf x264-$X264_COMMIT.tar.bz2
(cd x264-$X264_COMMIT && ./configure --host=$HOST --cross-prefix=$HOST- --prefix="$P" \
   --enable-static --disable-cli --enable-pic >/dev/null && make -j"$(nproc)" >/dev/null && make install >/dev/null)

tar xf x265_$X265_VER.tar.gz
mkdir -p x265_$X265_VER/build-win
(cd x265_$X265_VER/build-win && cmake ../source -DCMAKE_SYSTEM_NAME=Windows -DCMAKE_SYSTEM_PROCESSOR=x86_64 \
   -DCMAKE_C_COMPILER=$HOST-gcc-win32 -DCMAKE_CXX_COMPILER=$HOST-g++-win32 -DCMAKE_RC_COMPILER=$HOST-windres \
   -DCMAKE_ASM_NASM_COMPILER=nasm -DCMAKE_INSTALL_PREFIX="$P" -DCMAKE_BUILD_TYPE=Release \
   -DENABLE_SHARED=OFF -DENABLE_CLI=OFF -DENABLE_ASSEMBLY=ON -DSTATIC_LINK_CRT=ON \
   -DCMAKE_POLICY_VERSION_MINIMUM=3.5 >/dev/null && make -j"$(nproc)" >/dev/null && make install >/dev/null)
# link the C++ runtime statically (x265's .pc names libgcc_s, which would need a DLL)
sed -i 's/^Libs.private:.*/Libs.private: -lstdc++/' "$P/lib/pkgconfig/x265.pc"

# libxml2: only what ffmpeg's DASH demuxer needs (no network, iconv, zlib, python)
tar xf libxml2-$LIBXML2_VER.tar.xz
mkdir -p libxml2-$LIBXML2_VER/build-win
(cd libxml2-$LIBXML2_VER/build-win && cmake .. -DCMAKE_SYSTEM_NAME=Windows -DCMAKE_SYSTEM_PROCESSOR=x86_64 \
   -DCMAKE_C_COMPILER=$HOST-gcc-win32 -DCMAKE_RC_COMPILER=$HOST-windres -DCMAKE_INSTALL_PREFIX="$P" \
   -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF -DLIBXML2_WITH_PYTHON=OFF -DLIBXML2_WITH_ICONV=OFF \
   -DLIBXML2_WITH_LZMA=OFF -DLIBXML2_WITH_ZLIB=OFF -DLIBXML2_WITH_HTTP=OFF -DLIBXML2_WITH_FTP=OFF \
   -DLIBXML2_WITH_TESTS=OFF -DLIBXML2_WITH_PROGRAMS=OFF -DLIBXML2_WITH_ICU=OFF >/dev/null \
   && make -j"$(nproc)" >/dev/null && make install >/dev/null)

tar xf ffmpeg-$FFMPEG_VER.tar.xz
cd ffmpeg-$FFMPEG_VER
PKG_CONFIG_LIBDIR="$P/lib/pkgconfig" ./configure --prefix="$P" --arch=x86_64 --target-os=mingw32 \
  --cross-prefix=$HOST- --pkg-config=pkg-config --pkg-config-flags=--static \
  --enable-gpl --enable-version3 --enable-libx264 --enable-libx265 --enable-schannel --enable-zlib --enable-libxml2 \
  --disable-autodetect --enable-w32threads \
  --disable-doc --disable-ffplay --disable-ffprobe --disable-debug \
  --enable-static --disable-shared \
  --extra-cflags="-I$P/include -DLIBXML_STATIC" --extra-ldflags="-L$P/lib -static" >/dev/null
make -j"$(nproc)" >/dev/null
$HOST-strip ffmpeg.exe
cp ffmpeg.exe "$OUT/ffmpeg.exe"
cp COPYING.GPLv3 "$OUT/LICENSE-ffmpeg-GPLv3.txt"
cp "$WORK/x264-$X264_COMMIT/COPYING" "$OUT/LICENSE-x264.txt"
cp "$WORK/x265_$X265_VER/COPYING" "$OUT/LICENSE-x265.txt"
cp "$WORK/libxml2-$LIBXML2_VER/Copyright" "$OUT/LICENSE-libxml2.txt"
# replace any earlier ffmpeg entry (it is always the last block)
[ -f "$OUT/SOURCES.txt" ] && sed -i '/^ffmpeg.exe/,$d' "$OUT/SOURCES.txt"
cat >> "$OUT/SOURCES.txt" <<S
ffmpeg.exe      FFmpeg $FFMPEG_VER (https://ffmpeg.org/releases/ffmpeg-$FFMPEG_VER.tar.xz, sha256 $FFMPEG_SHA)
                with x264 $X264_COMMIT (https://code.videolan.org/videolan/x264) and
                x265 $X265_VER (https://bitbucket.org/multicoreware/x265_git, sha256 $X265_SHA) and
                libxml2 $LIBXML2_VER (https://download.gnome.org/sources/libxml2/, sha256 $LIBXML2_SHA), GPL;
                built by tools/build-windows-ffmpeg.sh
S
echo "ffmpeg.exe: $($HOST-objdump -p "$OUT/ffmpeg.exe" | grep 'DLL Name' | awk '{print $3}' | sort -u | tr '\n' ' ')"
ls -la "$OUT/ffmpeg.exe"
