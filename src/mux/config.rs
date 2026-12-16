//! channels.toml: transmitter settings + services built from feeds via ffmpeg.

use crate::dvbt::params::*;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Deserialize, Serialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub transmitter: Transmitter,
    #[serde(default)]
    pub network: Network,
    #[serde(default, rename = "service")]
    pub services: Vec<Service>,
}

#[derive(Deserialize, Serialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Transmitter {
    pub frequency_mhz: f64,
    #[serde(default = "d_bw")]
    pub bandwidth_mhz: u32,
    #[serde(default = "d_mode")]
    pub mode: String,
    #[serde(default = "d_const")]
    pub constellation: String,
    #[serde(default = "d_rate")]
    pub code_rate: String,
    #[serde(default = "d_guard")]
    pub guard: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_id: Option<u16>,
    /// HackRF TX VGA gain 0-47 dB
    #[serde(default = "d_txvga")]
    pub tx_gain_db: u32,
    /// HackRF +14 dB RF amp (leave off when cabled straight into a tuner)
    #[serde(default)]
    pub amp: bool,
    /// digital back-off: RMS of each I/Q component in 8-bit DAC units
    #[serde(default = "d_rms")]
    pub iq_rms: f32,
    /// 1 or 2 (2 = interpolate to 2x sample rate, cleaner spectrum)
    #[serde(default = "d_os")]
    pub oversample: u32,
}
fn d_bw() -> u32 { 8 }
fn d_mode() -> String { "8k".into() }
fn d_const() -> String { "64qam".into() }
fn d_rate() -> String { "2/3".into() }
fn d_guard() -> String { "1/32".into() }
fn d_txvga() -> u32 { 20 }
fn d_rms() -> f32 { 22.0 }
fn d_os() -> u32 { 1 }

#[derive(Deserialize, Serialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Network {
    #[serde(default = "d_nid")]
    pub network_id: u16,
    #[serde(default = "d_nid")]
    pub original_network_id: u16,
    #[serde(default = "d_tsid")]
    pub transport_stream_id: u16,
    #[serde(default = "d_nname")]
    pub network_name: String,
    #[serde(default = "d_prov")]
    pub provider: String,
}
fn d_nid() -> u16 { 0xff01 }
fn d_tsid() -> u16 { 1 }
fn d_nname() -> String { "Home DVB-T".into() }
fn d_prov() -> String { "dvbt-tx".into() }
impl Default for Network {
    fn default() -> Self {
        Network { network_id: d_nid(), original_network_id: d_nid(), transport_stream_id: d_tsid(), network_name: d_nname(), provider: d_prov() }
    }
}

#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// H.264 SD 720x576
    Tv,
    /// H.264 HD 1920x1080
    Hd,
    /// audio only
    Radio,
}

#[derive(Deserialize, Serialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub name: String,
    pub lcn: u16,
    #[serde(default = "d_kind")]
    pub kind: Kind,
    /// URL or file: http(s) TS (e.g. TVHeadend /stream/channel/...), rtmp://, .m3u8 HLS,
    /// a local file, or "test" for a generated test pattern + tone.
    pub source: String,
    /// Optional separate audio source (e.g. a radio stream when using `slides`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_source: Option<String>,
    /// Directory of JPEG/PNG slides shown as a slideshow (makes the service a TV service).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slides: Option<String>,
    #[serde(default = "d_slide_secs")]
    pub slide_seconds: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_kbps: Option<u32>,
    #[serde(default = "d_akbps")]
    pub audio_kbps: u32,
    /// pace input at native speed (default: true for local files and "test")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub realtime: Option<bool>,
    /// which audio track of the source to use (0-based)
    #[serde(default)]
    pub audio_track: u32,
    /// extra ffmpeg args placed before -i
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_args: Vec<String>,
}
fn d_kind() -> Kind { Kind::Tv }
fn d_slide_secs() -> u32 { 8 }
fn d_akbps() -> u32 { 192 }

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let s = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let c: Config = toml::from_str(&s).context("parsing config")?;
        if c.services.is_empty() {
            bail!("no [[service]] entries in config");
        }
        Ok(c)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let s = toml::to_string_pretty(self).context("serialising config")?;
        std::fs::write(path, s).with_context(|| format!("writing {}", path.display()))
    }

    /// A starter line-up: one test card.
    pub fn starter() -> Self {
        toml::from_str(
            r#"
[transmitter]
frequency_mhz = 506.0
tx_gain_db = 10
[[service]]
name = "Test Card"
lcn = 1
kind = "tv"
source = "test"
video_kbps = 2500
"#,
        )
        .unwrap()
    }

    pub fn params(&self) -> Result<Params> {
        let t = &self.transmitter;
        Ok(Params {
            mode: Mode::parse(&t.mode)?,
            constellation: Constellation::parse(&t.constellation)?,
            code_rate: CodeRate::parse(&t.code_rate)?,
            guard: Guard::parse(&t.guard)?,
            bandwidth: Bandwidth::parse_mhz(t.bandwidth_mhz)?,
            cell_id: t.cell_id,
        })
    }
}

/// A fully planned service: ids, pids, bitrates, ffmpeg arguments.
#[derive(Debug, Clone)]
pub struct Planned {
    pub name: String,
    pub lcn: u16,
    pub service_id: u16,
    pub pmt_pid: u16,
    pub es_pid: u16,
    pub service_type: u8,
    pub video_kbps: u32,
    pub audio_kbps: u32,
    pub mux_bps: u32,
    pub ffmpeg_args: Vec<String>,
}

fn is_local(src: &str) -> bool {
    !src.contains("://")
}

/// Bitrate plan only (no side effects): used by the GUI on every frame.
pub fn plan_rates(cfg: &Config, payload_bps: f64) -> Result<Vec<Planned>> {
    plan_inner(cfg, payload_bps, None, false)
}

/// Full plan including ffmpeg arguments. Relative paths in sources/slides are
/// resolved against `base_dir` (the folder of the config file).
pub fn plan(cfg: &Config, payload_bps: f64, base_dir: Option<&Path>) -> Result<Vec<Planned>> {
    plan_inner(cfg, payload_bps, base_dir, true)
}

fn resolve(base: Option<&Path>, p: &str) -> String {
    match base {
        Some(b) if is_local(p) && p != "test" && Path::new(p).is_relative() => b.join(p).to_string_lossy().to_string(),
        _ => p.to_string(),
    }
}

fn plan_inner(cfg: &Config, payload_bps: f64, base_dir: Option<&Path>, build_args: bool) -> Result<Vec<Planned>> {
    // budget: payload minus SI allowance, minus 2% safety
    let budget = payload_bps * 0.98 - 60_000.0;
    let fixed: f64 = cfg
        .services
        .iter()
        .map(|s| s.video_kbps.unwrap_or(0) as f64 + s.audio_kbps as f64)
        .sum::<f64>()
        * 1000.0;
    let auto_video: Vec<usize> = cfg
        .services
        .iter()
        .enumerate()
        .filter(|(_, s)| s.video_kbps.is_none() && (s.kind != Kind::Radio || s.slides.is_some()))
        .map(|(i, _)| i)
        .collect();
    let overhead = 1.10;
    let per_service_fixed = 40_000.0;
    let n = cfg.services.len() as f64;
    let spare = budget / overhead - fixed - n * per_service_fixed / overhead;
    let auto_each = if auto_video.is_empty() { 0.0 } else { spare / auto_video.len() as f64 / 1000.0 };
    if !auto_video.is_empty() && auto_each < 300.0 {
        bail!("not enough capacity: {:.0} kbit/s per auto-rate video service; raise constellation/code rate or set video_kbps", auto_each);
    }

    let mut out = Vec::new();
    let mut total = 0.0;
    for (i, s) in cfg.services.iter().enumerate() {
        let slideshow = s.slides.is_some();
        let has_video = s.kind != Kind::Radio || slideshow;
        let vk = if has_video {
            s.video_kbps.unwrap_or(match (s.kind, slideshow) {
                (_, true) => 250.min(auto_each as u32),
                _ => (auto_each as u32).min(if s.kind == Kind::Hd { 12000 } else { 5000 }),
            })
        } else {
            0
        };
        let ak = s.audio_kbps;
        let mux_bps = (((vk + ak) as f64 * 1000.0 * overhead + per_service_fixed) / 1000.0).ceil() as u32 * 1000;
        total += mux_bps as f64;
        let service_id = service_id_for(s, i);
        let pmt_pid = 0x1000 + i as u16;
        let es_pid = 0x100 + 0x20 * i as u16;
        let service_type = match (s.kind, slideshow) {
            (Kind::Radio, false) => 0x02,
            (Kind::Hd, _) => 0x19,
            _ => 0x16,
        };

        let mut a: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "warning".into(), "-nostdin".into()];
        let s = &{
            let mut s = s.clone();
            s.source = resolve(base_dir, &s.source);
            s.audio_source = s.audio_source.as_deref().map(|x| resolve(base_dir, x));
            s.slides = s.slides.as_deref().map(|x| resolve(base_dir, x));
            s
        };
        let push = |a: &mut Vec<String>, xs: &[&str]| a.extend(xs.iter().map(|x| x.to_string()));
        let (w, h) = if s.kind == Kind::Hd { (1920, 1080) } else { (720, 576) };
        let mut audio_input = 0;
        let sine = format!("sine=frequency={}:sample_rate=48000", 440 + 110 * i);
        if let Some(dir) = &s.slides {
            let list = if build_args { slides_playlist(dir, s.slide_seconds, service_id_for(s, i))? } else { String::new() };
            push(&mut a, &["-re", "-stream_loop", "-1", "-f", "concat", "-safe", "0", "-i", &list]);
            let src = s.audio_source.as_deref().unwrap_or(&s.source);
            if src == "test" {
                push(&mut a, &["-re", "-f", "lavfi", "-i", &sine]);
            } else {
                add_input(&mut a, s, src);
            }
            audio_input = 1;
        } else if s.source == "test" {
            push(&mut a, &["-re", "-f", "lavfi", "-i", &format!("testsrc2=size={w}x{h}:rate=25")]);
            push(&mut a, &["-re", "-f", "lavfi", "-i", &sine]);
            audio_input = 1;
        } else {
            add_input(&mut a, s, &s.source);
            if let Some(asrc) = &s.audio_source {
                add_input(&mut a, s, asrc);
                audio_input = 1;
            }
        }
        if has_video {
            push(&mut a, &["-map", "0:v:0"]);
            // normalise to square pixels, fit into the 16:9 display raster, then (SD) squeeze to 720x576 anamorphic
            let (dw, dh) = if s.kind == Kind::Hd { (1920, 1080) } else { (1024, 576) };
            let vf = format!(
                "bwdif=deint=interlaced,scale='trunc(iw*sar/2)*2':ih,setsar=1,scale={dw}:{dh}:force_original_aspect_ratio=decrease,pad={dw}:{dh}:(ow-iw)/2:(oh-ih)/2,scale={w}:{h},setsar={sar},fps=25,format=yuv420p",
                sar = if s.kind == Kind::Hd { "1" } else { "64/45" }
            );
            let vb = format!("{vk}k");
            push(&mut a, &["-vf", &vf, "-c:v", "libx264", "-preset", "veryfast", "-profile:v", "high", "-level:v", if s.kind == Kind::Hd { "4.0" } else { "3.0" }]);
            push(&mut a, &["-b:v", &vb, "-minrate", &vb, "-maxrate", &vb, "-bufsize", &format!("{}k", vk)]);
            push(&mut a, &["-x264-params", "nal-hrd=cbr:force-cfr=1", "-g", "50", "-bf", "2"]);
            if s.kind != Kind::Hd {
                push(&mut a, &["-aspect", "16:9"]);
            }
        }
        push(&mut a, &["-map", &format!("{audio_input}:a:{}", s.audio_track)]);
        push(&mut a, &["-c:a", "mp2", "-b:a", &format!("{ak}k"), "-ar", "48000", "-ac", "2"]);
        push(&mut a, &["-f", "mpegts", "-muxrate", &mux_bps.to_string()]);
        push(&mut a, &["-mpegts_service_id", &service_id.to_string()]);
        push(&mut a, &["-mpegts_pmt_start_pid", &pmt_pid.to_string(), "-mpegts_start_pid", &es_pid.to_string()]);
        push(&mut a, &["-mpegts_transport_stream_id", &cfg.network.transport_stream_id.to_string()]);
        push(&mut a, &["-mpegts_original_network_id", &cfg.network.original_network_id.to_string()]);
        push(&mut a, &["-metadata", &format!("service_name={}", s.name), "-metadata", &format!("service_provider={}", cfg.network.provider)]);
        push(&mut a, &["-pcr_period", "30", "-max_muxing_queue_size", "4096", "pipe:1"]);

        out.push(Planned {
            name: s.name.clone(),
            lcn: s.lcn,
            service_id,
            pmt_pid,
            es_pid,
            service_type,
            video_kbps: vk,
            audio_kbps: ak,
            mux_bps,
            ffmpeg_args: if build_args { a } else { Vec::new() },
        });
    }
    if total > budget {
        bail!(
            "services need {:.2} Mbit/s but the multiplex carries {:.2} Mbit/s; lower video_kbps or change modulation",
            total / 1e6,
            budget / 1e6
        );
    }
    Ok(out)
}

fn add_input(a: &mut Vec<String>, s: &Service, src: &str) {
    let realtime = s.realtime.unwrap_or(is_local(src));
    if realtime {
        a.push("-re".into());
    }
    if is_local(src) && s.realtime.is_none() {
        a.extend(["-stream_loop".to_string(), "-1".to_string()]);
    }
    if src.starts_with("http://") || src.starts_with("https://") {
        a.extend(
            ["-reconnect", "1", "-reconnect_streamed", "1", "-reconnect_on_network_error", "1", "-reconnect_delay_max", "5"]
                .iter()
                .map(|x| x.to_string()),
        );
    }
    a.extend(["-fflags".to_string(), "+genpts+discardcorrupt".to_string()]);
    a.extend(s.input_args.iter().cloned());
    a.push("-i".into());
    a.push(src.to_string());
}

fn service_id_for(s: &Service, i: usize) -> u16 {
    s.service_id.unwrap_or(0x100 + i as u16 + 1)
}

/// Writes an ffconcat playlist cycling through the images in `dir` (works on Windows,
/// where ffmpeg has no glob support). All slides must share one format; the most common
/// extension in the folder is used.
fn slides_playlist(dir: &str, secs: u32, sid: u16) -> Result<String> {
    let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("reading slides dir {dir}"))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            matches!(
                p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(),
                Some("jpg" | "jpeg" | "png")
            )
        })
        .collect();
    files.sort();
    let ext = |p: &std::path::PathBuf| {
        let e = p.extension().unwrap().to_str().unwrap().to_ascii_lowercase();
        if e == "jpeg" { "jpg".to_string() } else { e }
    };
    let jpg = files.iter().filter(|p| ext(p) == "jpg").count();
    let want = if jpg * 2 >= files.len() { "jpg" } else { "png" };
    let skipped = files.iter().filter(|p| ext(p) != want).count();
    files.retain(|p| ext(p) == want);
    if files.is_empty() {
        bail!("no .jpg/.png slides in {dir}");
    }
    if skipped > 0 {
        crate::logln!("[plan] {dir}: using {} .{want} slides, skipping {skipped} of the other format", files.len());
    }
    let mut s = String::from("ffconcat version 1.0\n");
    for f in files.iter() {
        let abs = std::fs::canonicalize(f).unwrap_or(f.clone());
        let p = abs.to_string_lossy().replace('\\', "/").replace("//?/", "").replace('\'', "'\\''");
        // each slide is a looping 25 fps still, cut after `secs`: keeps video and audio flowing steadily
        s += &format!("file '{p}'\noption loop 1\noption framerate 25\noutpoint {secs}\n");
    }
    let path = std::env::temp_dir().join(format!("dvbt-tx-slides-{sid}.ffconcat"));
    std::fs::write(&path, s)?;
    Ok(path.to_string_lossy().to_string())
}
