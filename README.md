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
- **Not yet tested:** a real HackRF, a real tuner, and the Windows `.exe` on real Windows.

## Windows quick start

1. **ffmpeg.** Get a full build (for example gyan.dev "full") and put `ffmpeg.exe` on PATH, or set `DVBT_FFMPEG=C:\path\to\ffmpeg.exe`.
2. **HackRF DLLs.** You need `hackrf.dll` and its dependencies (`libusb-1.0.dll`, and `pthreadVC2.dll` on some builds). They come with radioconda (`Library\bin`) or PothosSDR (`bin`).
   - Copy them next to `dvbt-tx.exe`, or set `DVBT_HACKRF_LIB=C:\...\hackrf.dll`.
   - If `hackrf_info` can't see the board, install the WinUSB driver with Zadig.
3. **Wiring.** **Use coax, not an antenna**: HackRF TX → 20–30 dB attenuator → Xbox tuner's aerial input. Transmitting over the air on UHF TV channels needs a ComReg licence.
4. **Run it:**

   ```
   dvbt-tx plan channels.toml      # check bitrates and the ffmpeg command for each channel
   dvbt-tx mux  channels.toml -o test.ts --seconds 30   # optional: open test.ts in VLC first
   dvbt-tx run  channels.toml      # on air
   ```
5. **Tune the Xbox tuner.** In VLC use `dvb-t://frequency=506000000:bandwidth=8`, or scan UHF channel 25 in DVBViewer, ProgDVB or similar. You should see "Test Card", "Test HD" and "Radio Slides" on LCNs 1–3.

## channels.toml

See `examples/channels.toml`. Per service:

| key | meaning |
|---|---|
| `source` | Any of:<br>• `test`<br>• a TVHeadend URL (`http://host:9981/stream/channel/<uuid>?profile=pass`)<br>• `https://…m3u8`<br>• `rtmp://…`<br>• a local file (looped) |
| `kind` | `tv` (H.264 720×576 16:9), `hd` (H.264 1080p25) or `radio` |
| `slides` | Folder of jpg/png. The radio becomes a slideshow channel with the audio from `source` (or `audio_source`). |
| `video_kbps` / `audio_kbps` | Fixed rates. Leave `video_kbps` out to share the spare capacity automatically. |
| `lcn`, `service_id` | Channel number shown on the TV, and the DVB service id |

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
python3 tools/oracle/tscheck.py capture.ts 24128342     # CC errors / PCR accuracy of a TS
```
