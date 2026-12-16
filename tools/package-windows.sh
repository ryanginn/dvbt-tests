#!/usr/bin/env bash
# Builds dist/dvbt-tx-windows.zip: dvbt-tx.exe + hackrf.dll + libusb + licences + example line-up.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
[ -f dist/windows-deps/hackrf.dll ] || ./tools/build-windows-deps.sh
[ -f dist/windows-deps/ffmpeg.exe ] || ./tools/build-windows-ffmpeg.sh
cargo build --release --target x86_64-pc-windows-gnu
PKG=dist/dvbt-tx-windows
rm -rf "$PKG" "$PKG.zip"
mkdir -p "$PKG/licenses"
cp target/x86_64-pc-windows-gnu/release/dvbt-tx.exe "$PKG/"
cp dist/windows-deps/*.dll dist/windows-deps/ffmpeg.exe "$PKG/"
cp dist/windows-deps/LICENSE-* dist/windows-deps/SOURCES.txt "$PKG/licenses/"
cp examples/channels.toml "$PKG/"
cp -r examples/slides examples/teletext "$PKG/"
cp README.md "$PKG/README.md"
cat > "$PKG/START HERE.txt" <<'T'
dvbt-tx: DVB-T transmitter for the HackRF One

1. Double-click dvbt-tx.exe. The window opens with the channels from channels.toml.
2. Plug in the HackRF and press "Check HackRF".
   If it says no HackRF found / USB error: install the WinUSB driver for "HackRF One"
   with Zadig (https://zadig.akeo.ie), then try again.
3. Connect HackRF TX -> 20-30 dB attenuator -> tuner aerial input (coax, no antenna).
4. Press "Start transmitting", then scan/tune your tuner to the UHF channel shown
   (default channel 25 = 506 MHz, 8 MHz bandwidth).

ffmpeg.exe (with x264 and x265) is included and used automatically. To use another one, set DVBT_FFMPEG to its full path.
While on air you can edit channels and press "Apply changes to air": only changed channels restart.
"Record 30 s test .ts" builds the multiplex without transmitting: open it in VLC to check channels.
Command line still works: dvbt-tx.exe --help
T
(cd dist && rm -f dvbt-tx-windows.zip && python3 -c "import shutil; shutil.make_archive('dvbt-tx-windows','zip','.','dvbt-tx-windows')")
ls -la dist/dvbt-tx-windows.zip
