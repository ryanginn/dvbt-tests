# dvbt-tx

A DVB-T multiplexer and modulator for the HackRF One, written in Rust. No GNU Radio.

```
TVHeadend / HLS / DASH (.mpd) / RTMP / files / slides ──ffmpeg──► CBR remux + DVB SI ──► DVB-T modulator ──► HackRF
                                         (one per      (PAT/SDT/NIT/TDT,      (EN 300 744,       (libhackrf,
                                          channel)      LCNs, PCR restamp)     2k/8k, all rates)  loaded at runtime)
```

## What has been verified

- **Modulator matches the reference.** Output agrees with GNU Radio's `gr-dtv` DVB-T transmitter sample for sample (correlation > 0.99999 on every OFDM symbol). That transmitter is known to be received by real TVs. Checked for 2k/8k, QPSK/16QAM/64QAM, all code rates and all guard intervals (`tools/oracle/`).
- **DVB-C checked against the standard.** The 16/64/256-QAM bit layouts and the 128-QAM table come from EN 300 429 figures 7 and 8. A loopback test decodes every QAM order at every 90° rotation, which only works if the differential coding matches the standard's rotation rule. A separate numpy receiver decoded the program's own 8-bit IQ (256-QAM, 39.6 dB MER) back to a playable transport stream, with 0 continuity errors.
- **Loopback.** A test receiver in `src/dvbt/rx.rs` decodes the transmitter's 8-bit IQ back to a transport stream identical to the input, for all 30 mode/constellation/rate combinations.
- **Mux quality.** PCR accuracy is within 0.2 µs (the DVB limit is 0.5 µs) and there are zero continuity errors.
- **Full chain.** Channels built from feeds → mux → modulator → IQ → test receiver → all 3 test channels decode (`decoded_channels.png`).
- **GUI** checked under a virtual X display: line-up editing, Start/Stop, per-channel status, clean errors without a HackRF.
- **Not yet tested:** a real HackRF, a real tuner, and the Windows `.exe` on real Windows.

## Windows quick start

1. Download/unzip `dvbt-tx-windows.zip` (build it with `tools/package-windows.sh`). It contains `dvbt-tx.exe`, `ffmpeg.exe` (FFmpeg 7.1.1 + x264), `hackrf.dll`, `libusb-1.0.dll` and `libwinpthread-1.dll`, all built from official source releases by `tools/build-windows-deps.sh` / `tools/build-windows-ffmpeg.sh`; licences in `licenses/`.
2. ffmpeg lookup order: `DVBT_FFMPEG`, then `ffmpeg.exe` next to `dvbt-tx.exe`, then PATH. If the ffmpeg found has no libx264, channels are encoded as MPEG-2 instead (every DVB-T tuner decodes it).
3. **Double-click `dvbt-tx.exe`**: the window opens with the line-up from `channels.toml` next to it.
   - Edit channels (TVHeadend link, HLS, DASH .mpd, RTMP, file, test pattern, radio + slideshow folder), channel numbers and bitrates.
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
| `source` | Any of:<br>• `test`<br>• a TVHeadend URL (`http://host:9981/stream/channel/<uuid>?profile=pass`)<br>• `https://…m3u8`<br>• `http(s)://…mpd` (MPEG-DASH: dvbt-tx reads the manifest itself, keeps the best video up to 1080p and the best audio, fixes the segment addresses and the clock, and feeds ffmpeg through a local helper; the bundled ffmpeg includes DASH, your own needs libxml2)<br>• `rtmp://…`<br>• a local file (looped) |
| `kind` | `tv` (H.264 720×576 16:9), `hd` (H.264 1080p25) or `radio` |
| `slides` | Folder of jpg/png. The radio becomes a slideshow channel with the audio from `source` (or `audio_source`). |
| `video_codec` | `h264`, `mpeg2`, `hevc` (DVB-T2-era tuners only) or `copy`. Default: H.264 if available. `copy` passes the source's video through untouched, which costs almost no CPU and suits TVHeadend channels; `video_kbps` is then the space reserved for it. |
| `resolution`, `fps`, `aspect` | `"1280x720"` etc., `25`/`50` (50 costs about twice the CPU), `"16:9"`/`"4:3"` |
| `audio_codec`, `x264_preset`, `gop` | `mp2`/`aac`/`ac3`/`copy`, `ultrafast`…`medium` (also used for x265), keyframe interval in frames |
| `[second]` | A second multiplex on the channel right above or below (`frequency_mhz` = first ± bandwidth), with its own `transport_stream_id` and `[[second.service]]` channels. The same HackRF sends both: each is modulated on its own thread at twice the rate, shifted half a channel down or up and added, and the HackRF tunes to the gap between them (so its centre leak falls between the channels). Each gets 3 dB less power; the USB rate is the same as `oversample = 2` (about 37 MB/s for 8 MHz). Both share the modulation settings and channel numbers must differ across them. By default both belong to one network and each multiplex's NIT lists both. Add `[second.network]` (same keys as `[network]`) to give the second its own network id, original network id, network name and provider; then each NIT lists only its own multiplex, and the transport stream ids may be equal if the original network ids differ. Recording to .ts writes `name.ts` and `name-2.ts`. |
| `epg` | Pass the source's programme guide through (now/next and the schedule), with the ids changed to this channel's. dvbt-tx then fetches the stream itself and feeds it to ffmpeg, reading the guide on the way. Needs a live transport stream over http(s), such as a TVHeadend link with `?profile=pass`. Default: on for those when `video_codec = "copy"`. |
| `subtitles` | Pass the source's DVB subtitles and teletext subtitles through, with their languages. Default as for `epg`. |
| `all_audio` | Send all of the source's audio tracks (other languages, audio description), with their languages, instead of only `audio_track`. |
| `teletext`, `teletext_name` | Folder of `.tti` pages (wxTED / edit.tf / VBIT format), and the name shown in green in the header row. Sent as DVB teletext (about 76 kbit/s). Files are re-read every few seconds while on air. |
| `mheg` | Interactive pages (MHEG-5). Build them in the GUI: channel editor > Interactive pages > **Open the page editor**. Each page is a stack of layers: boxes, text, pictures (a file or an http(s) URL, optionally fetched again every N seconds and updated on air, e.g. album art), a menu (arrow keys move the highlight, OK opens a page), a quarter-screen window of the channel's own video, and a news list from an RSS/Atom feed (OK opens the story, Up/Down step through stories, Back returns). An optional news ticker (`[service.mheg.ticker]`) runs headlines along the bottom of the screen over the TV picture, scrolling or one at a time. Feeds are fetched again every few minutes and new stories go on air without a restart. Colour keys link pages. TV channels get a "Press RED" prompt; radio channels can open straight away. `bitrate` (kbit/s, default 250) sets how fast pages and pictures arrive. Apps can be exported and imported as files. See `examples/channels.toml`. |
| `provider`, `hidden` | Provider name for this channel (default: the network's), and whether to hide it from the TV's list |
| `video_kbps` / `audio_kbps` | Fixed rates. Leave `video_kbps` out to share the spare capacity automatically. |
| `lcn`, `service_id` | Channel number shown on the TV, and the DVB service id (default `0x100 + lcn`; PIDs follow it) |

Network settings (`[network]`):

- **IDs.** `original_network_id` is the DVB-T value for your country, 0x2000 + the ISO 3166 code: Ireland 0x2174, UK 0x233a. `network_id` and `transport_stream_id` are also here.
- **Names.** `network_name` and `provider`.
- **Channel numbers.** `lcn_style` is `eacem` (default), `uk`, `nordig` or `none`.

Transmitter settings:

- **Modulation.** `mode`, `constellation`, `code_rate` and `guard` set the payload. `dvbt-tx rates` prints the whole table. The default 8k/64QAM/2/3/1/32 gives 24.13 Mbit/s.
- **Level.** `tx_gain_db` (HackRF TX VGA, 0–47) and `amp`. `iq_rms` is the digital level (22 is about 1e-7 clipping).
- **Spectrum.** `oversample = 2` gives a cleaner spectrum (DAC images about −41 dB) at twice the USB rate.
- **DVB-C (cable).** `system = "dvbc"` sends one QAM carrier (EN 300 429) for a TV's cable tuner instead of DVB-T. Set `qam` (16, 64, 128 or 256; default 256) and `symbol_rate_ksym` (default 6952, which fills an 8 MHz channel). 256-QAM at 6952 carries 51.25 Mbit/s, about twice DVB-T; `dvbt-tx rates` lists the rest. Same channels, teletext, MHEG and guide; the NIT carries a cable delivery descriptor, so a network scan finds the multiplex. On the TV, scan in Cable mode with the frequency and symbol rate. With `oversample = 1` it sends 2 samples per symbol (13.9 MS/s); with `oversample = 2`, 2.5 (17.4 MS/s, cleaner spectrum). Connect through coax and attenuators: this is for cable inputs, not an aerial. A `[second]` multiplex is not sent in DVB-C mode. (DVB-C2, the ~80 Mbit/s successor, is not supported; hardly any TVs receive it.)

## How the mux works

- **One encoder per channel.** Each channel is its own supervised `ffmpeg`: x264 CBR plus MP2, written as a CBR TS at a planned rate. If one feed dies, only that channel restarts.
- **Timing.** The remux places every packet at the time its position in its input implies, and restamps the PCR, so PCR jitter stays tiny.
- **SI tables.** It drops each encoder's own SI and generates PAT, SDT, NIT, TDT and, for Irish and UK network ids, a TOT with the local time offset (GMT/IST/BST, so guide times show in local time). Guides passed through from sources are sent on PID 0x12: present/following every second, the schedule at about 24 kbit/s per channel. The NIT carries the terrestrial delivery descriptor and logical channel numbers. For `copy` channels the service type is read from the encoder's PMT. Teletext is inserted per channel, timed from that channel's PCR, and added to its PMT. MHEG-5 apps are compiled to ASN.1 BER and sent in a DSM-CC object carousel (stream type 0x0B), signalled with data_broadcast_id 0x0106 and application types 0x0101 and 0x0505.
- **Constant rate.** It pads with nulls to the exact DVB-T payload rate. The HackRF's sample clock paces everything.

## Not done yet

- **MHEG-5 extras.** No clock/date layer and no return channel. The scrolling ticker's text spacing is estimated from the TV font, so the joins between ticker chunks can jump slightly on some sets; "one at a time" avoids this. Live pictures need a URL that returns the picture itself (not a JSON "now playing" API).
- **EIT.** No now/next EPG (could come from XMLTV).
- **Spectrum mask.** No symbol windowing for a tighter shoulder.

## Development

```
cargo test --release                 # unit tests + loopback through the test receiver
cargo build --release --target x86_64-pc-windows-gnu    # Windows exe from Linux
tools/oracle/runall.sh               # compare against GNU Radio (dev only, needs gnuradio)
tools/package-windows.sh             # Windows zip incl. hackrf/libusb DLLs (needs mingw-w64, cmake)
python3 tools/oracle/tscheck.py capture.ts 24128342     # CC errors / PCR accuracy of a TS
```
