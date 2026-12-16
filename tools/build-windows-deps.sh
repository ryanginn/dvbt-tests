#!/usr/bin/env bash
# Cross-compiles libusb-1.0.dll and hackrf.dll for 64-bit Windows from the
# official source releases (needs: x86_64-w64-mingw32-gcc, cmake, make, curl).
# Output: dist/windows-deps/{libusb-1.0.dll,hackrf.dll,LICENSE-*}
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
WORK=${WORK:-$ROOT/target/windows-deps-build}
OUT=$ROOT/dist/windows-deps
HOST=x86_64-w64-mingw32
LIBUSB_VER=1.0.27
LIBUSB_SHA=ffaa41d741a8a3bee244ac8e54a72ea05bf2879663c098c82fc5757853441575
HACKRF_VER=2024.02.1
HACKRF_SHA=d9ced67e6b801cd02c18d0c4654ed18a4bcb36c24a64330c347dfccbd859ad16
mkdir -p "$WORK" "$OUT"
cd "$WORK"

fetch() { # url sha
  local f; f=$(basename "$1")
  [ -f "$f" ] || curl -sSL -o "$f" "$1"
  echo "$2  $f" | sha256sum -c --quiet
}
fetch https://github.com/libusb/libusb/releases/download/v$LIBUSB_VER/libusb-$LIBUSB_VER.tar.bz2 $LIBUSB_SHA
fetch https://github.com/greatscottgadgets/hackrf/releases/download/v$HACKRF_VER/hackrf-$HACKRF_VER.tar.xz $HACKRF_SHA

# libusb (shared, static libgcc so it only needs Windows system DLLs)
rm -rf libusb-$LIBUSB_VER prefix && tar xf libusb-$LIBUSB_VER.tar.bz2
(cd libusb-$LIBUSB_VER && ./configure -q --host=$HOST --prefix="$WORK/prefix" --enable-shared --disable-static \
   LDFLAGS="-static-libgcc" >/dev/null && make -s -j"$(nproc)" >/dev/null && make -s install >/dev/null)

# libhackrf only (no tools), linked to that libusb; winpthreads/libgcc linked statically
rm -rf hackrf-$HACKRF_VER && tar xf hackrf-$HACKRF_VER.tar.xz
cat > toolchain.cmake <<TC
set(CMAKE_SYSTEM_NAME Windows)
set(CMAKE_C_COMPILER $HOST-gcc)
set(CMAKE_FIND_ROOT_PATH $WORK/prefix /usr/$HOST)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
TC
cmake -S hackrf-$HACKRF_VER/host/libhackrf -B hackrf-build -DCMAKE_TOOLCHAIN_FILE="$WORK/toolchain.cmake" \
  -DCMAKE_BUILD_TYPE=Release -DLIBUSB_INCLUDE_DIR="$WORK/prefix/include/libusb-1.0" \
  -DLIBUSB_LIBRARIES="$WORK/prefix/lib/libusb-1.0.dll.a" \
  -DCMAKE_SHARED_LINKER_FLAGS="-static-libgcc" >/dev/null
cmake --build hackrf-build -j"$(nproc)" >/dev/null

cp prefix/bin/libusb-1.0.dll "$OUT/"
cp "$(find hackrf-build -name '*hackrf*.dll' | head -1)" "$OUT/hackrf.dll"
# hackrf.dll needs MinGW's winpthreads runtime (MIT/BSD-style licence)
cp /usr/$HOST/lib/libwinpthread-1.dll "$OUT/"
cp /usr/share/doc/mingw-w64-common/copyright "$OUT/LICENSE-mingw-w64-winpthreads.txt"
cp libusb-$LIBUSB_VER/COPYING "$OUT/LICENSE-libusb.txt"
cp hackrf-$HACKRF_VER/COPYING "$OUT/LICENSE-hackrf.txt"
cat > "$OUT/SOURCES.txt" <<S
hackrf.dll      built from https://github.com/greatscottgadgets/hackrf/releases/tag/v$HACKRF_VER (GPL-2.0, sha256 $HACKRF_SHA)
libusb-1.0.dll  built from https://github.com/libusb/libusb/releases/tag/v$LIBUSB_VER (LGPL-2.1, sha256 $LIBUSB_SHA)
libwinpthread-1.dll from the MinGW-w64 toolchain (Ubuntu package gcc-mingw-w64-x86-64)
Build script: tools/build-windows-deps.sh in https://github.com/ryanginn/dvbt-tests
S
for d in "$OUT"/*.dll; do echo "$(basename "$d"): $($HOST-objdump -p "$d" | grep 'DLL Name' | awk '{print $3}' | sort -u | tr '\n' ' ')"; done
