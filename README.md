# dvbt-tx

A DVB-T multiplexer and modulator for the HackRF One, written in Rust. No GNU Radio.

```
TVHeadend / HLS / RTMP / files / slides ──ffmpeg──► CBR remux + DVB SI ──► DVB-T modulator ──► HackRF
                                         (one per      (PAT/SDT/NIT/TDT,      (EN 300 744,       (libhackrf,
                                          channel)      LCNs, PCR restamp)     2k/8k, all rates)  loaded at runtime)
```

## What has been verified

- **Modulator matches the reference.** Output agrees with GNU Radio's `gr-dtv` DVB-T transmitter sample for sample (correlation > 0.99999 on every OFDM symbol). That transmitter is known to be received by real TVs. Checked for 2k/8k, QPSK/16QAM/64QAM, all code rates and all guard intervals (`tools/oracle/`).
- **Loopback.** A test receiver in `src/dvbt/rx.rs` decodes the transmitter's 8-bit IQ back to a transport stream identical to the input, for all 30 mode/constellation/rate combinations.
- **Mux quality.** PCR accuracy is within 0.2 µs (the DVB limit is 0.5 µs) and there are zero continuity errors.
- **Full chain.** Channels built from feeds → mux → modulator → IQ → test receiver → all 3 test channels decode (`decoded_channels.png`).
- **GUI** checked under a virtual X display: line-up editing, Start/Stop, per-channel status, clean errors without a HackRF.
- **Not yet tested:** a real HackRF, a real tuner, and the Windows `.exe` on real Windows.

## Windows quick start

1. Download/unzip `dvbt-tx-windows.zip` (build it with `tools/package-windows.sh`). It contains `dvbt-tx.exe`, `ffmpeg.exe` (FFmpeg 7.1.1 + x264), `hackrf.dll`, `libusb-1.0.dll` and `libwinpthread-1.dll`, all built from official source releases by `tools/build-windows-deps.sh` / `tools/build-windows-ffmpeg.sh`; licences in `licenses/`.
2. ffmpeg lookup order: `DVBT_FFMPEG`, then `ffmpeg.exe` next to `dvbt-tx.exe`, then PATH. If the ffmpeg found has no libx264, channels are encoded as MPEG-2 instead (every DVB-T tuner decodes it).
3. **Double-click `dvbt-tx.exe`**: the window opens with the line-up from `channels.toml` next to it.
   - Edit channels (TVHeadend link, HLS, RTMP, file, test pattern, radio + slideshow folder), channel numbers and bitrates.
   - Pick the UHF channel, modulation and HackRF gain on the left; the bar shows how full the multiplex is.
   - Per channel: video codec (H.264 / MPEG-2), resolution, 25/50 fps, 16:9 / 4:3, audio codec (MP2 / AAC / AC-3), x264 speed, keyframe interval.
   - **Check HackRF**, then **Start transmitting**. Per-channel status and the log show underneath.
   - **While on air** you can keep editing and press **Apply changes to air**: only channels whose encoding changed restart, renames and channel numbers update instantly (new table versions), frequency and gain retune live, and a modulation change restarts the transmitter for a moment.
   - **Record 30 s test .ts…** builds the multiplex without transmitting, to check channels in VLC.
   - If the HackRF isn't found, install the WinUSB driver for "HackRF One" with Zadig.
4. **Use coax, not an antenna**: HackRF TX → 20–30 dB attenuator → Xbox tuner aerial input. On-air use of UHF TV channels needs a ComReg licence.
5. Tune the tuner to the channel shown (default UHF 25 = 506 MHz, 8 MHz), e.g. in VLC: `dvb-t://frequency=506000000:bandwidth=8`.

The command line still works (`dvbt-tx plan|mux|run|modulate|rates`, see `--help`). Setting `DVBT_IQ_OUT=file.cs8`
makes the GUI's Start button write HackRF samples to a file instead (testing without a HackRF).

## channels.toml

See `examples/channels.toml`. Per service:

| key | meaning |
|---|---|
| `source` | Any of:<br>• `test`<br>• a TVHeadend URL (`http://host:9981/stream/channel/<uuid>?profile=pass`)<br>• `https://…m3u8`<br>• `rtmp://…`<br>• a local file (looped) |
| `kind` | `tv` (H.264 720×576 16:9), `hd` (H.264 1080p25) or `radio` |
| `slides` | Folder of jpg/png. The radio becomes a slideshow channel with the audio from `source` (or `audio_source`). |
| `video_codec`, `resolution`, `fps`, `aspect` | `h264`/`mpeg2` (default: H.264 if available), `"1280x720"` etc., `25`/`50`, `"16:9"`/`"4:3"` |
| `audio_codec`, `x264_preset`, `gop` | `mp2`/`aac`/`ac3`, `ultrafast`…`medium`, keyframe interval in frames |
| `video_kbps` / `audio_kbps` | Fixed rates. Leave `video_kbps` out to share the spare capacity automatically. |
| `lcn`, `service_id` | Channel number shown on the TV, and the DVB service id (default `0x100 + lcn`; PIDs follow it) |

Transmitter settings:

- **Modulation.** `mode`, `constellation`, `code_rate` and `guard` set the payload. `dvbt-tx rates` prints the whole table. The default 8k/64QAM/2/3/1/32 gives 24.13 Mbit/s.
- **Level.** `tx_gain_db` (HackRF TX VGA, 0–47) and `amp`. `iq_rms` is the digital level (22 is about 1e-7 clipping).
- **Spectrum.** `oversample = 2` gives a cleaner spectrum (DAC images about −41 dB) at twice the USB rate.

## How the mux works

- **One encoder per channel.** Each channel is its own supervised `ffmpeg`: x264 CBR plus MP2, written as a CBR TS at a planned rate. If one feed dies, only that channel restarts.
- **Timing.** The remux places every packet at the time its position in its input implies, and restamps the PCR, so PCR jitter stays tiny.
- **SI tables.** It drops each encoder's own SI and generates PAT, SDT, NIT and TDT. The NIT carries the terrestrial delivery descriptor and EACEM logical channel numbers.
- **Constant rate.** It pads with nulls to the exact DVB-T payload rate. The HackRF's sample clock paces everything.

## Not done yet

- **MHEG-5.** DSM-CC carousel and red-button apps. Slideshow radio is currently a video service.
- **EIT.** No now/next EPG (could come from XMLTV).
- **Passthrough.** Feeds are always re-encoded; there's no remux-only mode for feeds that are already CBR-friendly.
- **Spectrum mask.** No symbol windowing for a tighter shoulder.

## Development

```
cargo test --release                 # unit tests + loopback through the test receiver
cargo build --release --target x86_64-pc-windows-gnu    # Windows exe from Linux
tools/oracle/runall.sh               # compare against GNU Radio (dev only, needs gnuradio)
tools/package-windows.sh             # Windows zip incl. hackrf/libusb DLLs (needs mingw-w64, cmake)
python3 tools/oracle/tscheck.py capture.ts 24128342     # CC errors / PCR accuracy of a TS
```
