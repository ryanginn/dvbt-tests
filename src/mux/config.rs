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
    /// a second multiplex on the next channel up or down, sent by the same HackRF
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second: Option<SecondMux>,
}

/// The second multiplex: same transmission settings and network, its own channels.
#[derive(Deserialize, Serialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct SecondMux {
    /// must be the channel right above or below the first (frequency ± bandwidth)
    pub frequency_mhz: f64,
    #[serde(default = "d_tsid2")]
    pub transport_stream_id: u16,
    /// its own network id / original network id / names (absent: same as the first;
    /// its transport_stream_id is ignored, the one above counts)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<Network>,
    #[serde(default, rename = "service")]
    pub services: Vec<Service>,
}
fn d_tsid2() -> u16 { 2 }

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
    /// "dvbt" (default) or "dvbc" (cable: one QAM carrier, needs a TV with a DVB-C tuner)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    /// DVB-C: 16, 64, 128 or 256 (default 256)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qam: Option<u32>,
    /// DVB-C symbol rate in ksym/s (default 6952, the most an 8 MHz channel takes)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol_rate_ksym: Option<u32>,
}

impl Transmitter {
    pub fn is_cable(&self) -> bool {
        self.system.as_deref().map(|s| s.eq_ignore_ascii_case("dvbc") || s.eq_ignore_ascii_case("dvb-c")).unwrap_or(false)
    }
}

/// DVB-C parameters: QAM order, symbol rate (ksym/s); oversample 1 = 2 samples per symbol,
/// 2 = 2.5 (cleaner spectrum; DVB-C is too wide for a further 2x on the HackRF).
pub fn cable_params(qam: u32, symbol_rate_ksym: u32, oversample: u32) -> Result<crate::dvbt::params::Cable> {
    if !crate::dvbt::params::CABLE_QAMS.contains(&qam) {
        bail!("DVB-C QAM must be 16, 64, 128 or 256");
    }
    if !(1000..=7200).contains(&symbol_rate_ksym) {
        bail!("DVB-C symbol rate must be 1000-7200 ksym/s (6952 fills an 8 MHz channel)");
    }
    let (l, m) = if oversample == 2 { (5, 2) } else { (2, 1) };
    Ok(crate::dvbt::params::Cable { qam, symbol_rate: symbol_rate_ksym as f64 * 1000.0, l, m })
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
    /// how channel numbers are signalled in the NIT: "eacem" (default: most European TVs,
    /// Ireland), "uk" (Freeview / DTG), "nordig" (Nordic countries) or "none"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lcn_style: Option<String>,
}

pub const LCN_STYLES: [(&str, &str); 4] = [
    ("eacem", "EACEM / EICTA (most European TVs)"),
    ("uk", "UK Freeview (DTG)"),
    ("nordig", "NorDig"),
    ("none", "None (receiver numbers channels itself)"),
];

impl Network {
    /// private_data_specifier for the LCN descriptor, None = no LCNs
    pub fn lcn_pds(&self) -> Option<u32> {
        match self.lcn_style.as_deref() {
            Some("uk") => Some(0x0000_233a),
            Some("nordig") => Some(0x0000_0029),
            Some("none") => None,
            _ => Some(0x0000_0028),
        }
    }
}
fn d_nid() -> u16 { 0xff01 }
fn d_tsid() -> u16 { 1 }
fn d_nname() -> String { "Home DVB-T".into() }
fn d_prov() -> String { "dvbt-tx".into() }
impl Default for Network {
    fn default() -> Self {
        Network {
            network_id: d_nid(),
            original_network_id: d_nid(),
            transport_stream_id: d_tsid(),
            network_name: d_nname(),
            provider: d_prov(),
            lcn_style: None,
        }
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
    /// provider name shown by receivers (default: the network's provider)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// folder of .tti teletext pages (wxTED / edit.tf / VBIT format) sent with this channel
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teletext: Option<String>,
    /// MHEG-5 interactive pages (red button / radio slideshow)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mheg: Option<super::mheg::MhegApp>,
    /// name in the teletext header row (default: the channel name; 11 characters fit)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teletext_name: Option<String>,
    /// hide from the receiver's channel list (still tunable by number on most TVs)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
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
    /// "auto" (H.264 if ffmpeg has libx264, else MPEG-2), "h264", "mpeg2", or "copy"
    /// (pass the source's video through untouched: almost no CPU, for DVB sources such as TVHeadend)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_codec: Option<String>,
    /// WIDTHxHEIGHT, e.g. "720x576", "1280x720", "1920x1080" (default: by kind)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
    /// frames per second: 25 (default) or 50
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<u32>,
    /// display aspect "16:9" (default) or "4:3"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect: Option<String>,
    /// "mp2" (default), "aac", "ac3" or "copy" (pass the source's audio through)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_codec: Option<String>,
    /// x264 speed preset: ultrafast, superfast, veryfast (default), faster, fast, medium
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x264_preset: Option<String>,
    /// keyframe interval in frames (default: 2 s for H.264, 12 for MPEG-2)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gop: Option<u32>,
    /// pass the source's programme guide (EIT) through. Default: on for live transport
    /// streams over HTTP (e.g. TVHeadend) with the video passed through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epg: Option<bool>,
    /// pass the source's DVB subtitles (and teletext) through. Default as for `epg`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitles: Option<bool>,
    /// send every audio track of the source (other languages, audio description), not just
    /// `audio_track`
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_audio: bool,
}

pub const RESOLUTIONS: [&str; 6] = ["720x576", "544x576", "1024x576", "1280x720", "1440x1080", "1920x1080"];
pub const AUDIO_CODECS: [&str; 4] = ["mp2", "aac", "ac3", "copy"];
pub const X264_PRESETS: [&str; 6] = ["ultrafast", "superfast", "veryfast", "faster", "fast", "medium"];

impl Service {
    /// (width, height) of the encoded picture.
    pub fn picture_size(&self) -> Result<(u32, u32)> {
        match self.resolution.as_deref() {
            None | Some("") | Some("auto") => Ok(if self.kind == Kind::Hd { (1920, 1080) } else { (720, 576) }),
            Some(r) => {
                let (w, h) = r.split_once(['x', 'X']).with_context(|| format!("{}: resolution must look like 1280x720", self.name))?;
                let (w, h): (u32, u32) = (w.trim().parse()?, h.trim().parse()?);
                if w < 64 || h < 64 || w > 4096 || h > 2304 || w % 2 == 1 || h % 2 == 1 {
                    bail!("{}: unsupported resolution {r}", self.name);
                }
                Ok((w, h))
            }
        }
    }
    pub fn audio_codec_name(&self) -> &str {
        match self.audio_codec.as_deref() {
            Some("aac") => "aac",
            Some("ac3") => "ac3",
            Some("copy") => "copy",
            _ => "mp2",
        }
    }
    /// The source is a live transport stream over HTTP (not HLS), such as a TVHeadend link.
    pub fn live_ts_source(&self) -> bool {
        self.slides.is_none() && is_live_ts_url(&self.source)
    }
    /// The guide is passed through (needs a live TS source over HTTP).
    pub fn epg_on(&self) -> bool {
        self.live_ts_source() && self.epg.unwrap_or(self.video_copy())
    }
    /// Subtitles are passed through.
    pub fn subtitles_on(&self) -> bool {
        self.source != "test" && self.slides.is_none() && self.subtitles.unwrap_or(self.video_copy() && self.live_ts_source())
    }
    /// Bitrate (kbit/s) set aside for extra audio tracks and subtitles.
    pub fn extra_kbps(&self) -> u32 {
        (if self.all_audio { self.audio_kbps.max(128) } else { 0 }) + if self.subtitles_on() { 40 } else { 0 }
    }
    /// Video is passed through without re-encoding.
    pub fn video_copy(&self) -> bool {
        self.video_codec.as_deref() == Some("copy") && self.slides.is_none() && self.source != "test"
    }
}
fn d_kind() -> Kind { Kind::Tv }
fn d_slide_secs() -> u32 { 8 }
fn d_akbps() -> u32 { 192 }

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let s = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut c: Config = toml::from_str(&s).context("parsing config")?;
        let second = c.second.iter_mut().flat_map(|m| m.services.iter_mut());
        for s in c.services.iter_mut().chain(second) {
            if let Some(m) = s.mheg.as_mut() {
                m.upgrade();
            }
        }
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

    /// The first multiplex on its own (without the second).
    pub fn first(&self) -> Config {
        Config { second: None, ..self.clone() }
    }

    /// The second multiplex as a config of its own: shared transmitter and network settings,
    /// its own frequency, transport stream id and channels.
    pub fn second_config(&self) -> Option<Config> {
        let m = self.second.as_ref()?;
        if self.transmitter.is_cable() {
            return None;
        }
        let mut c = self.first();
        c.transmitter.frequency_mhz = m.frequency_mhz;
        if let Some(n) = &m.network {
            c.network = n.clone();
        }
        c.network.transport_stream_id = m.transport_stream_id;
        c.services = m.services.clone();
        Some(c)
    }

    /// For two multiplexes: (HackRF centre frequency in Hz, true if the first is the lower).
    pub fn dual(&self) -> Result<Option<(u64, bool)>> {
        let Some(m) = &self.second else { return Ok(None) };
        if self.transmitter.is_cable() {
            // two multiplexes are DVB-T only: with DVB-C the second is kept but not sent
            return Ok(None);
        }
        let (f1, f2, bw) = (self.transmitter.frequency_mhz, m.frequency_mhz, self.transmitter.bandwidth_mhz as f64);
        if ((f2 - f1).abs() - bw).abs() > 0.001 {
            bail!("the second multiplex must be on the channel right next to the first ({:.3} or {:.3} MHz)", f1 - bw, f1 + bw);
        }
        let onid2 = m.network.as_ref().map(|n| n.original_network_id).unwrap_or(self.network.original_network_id);
        if m.transport_stream_id == self.network.transport_stream_id && onid2 == self.network.original_network_id {
            bail!("the two multiplexes need different transport stream ids (or different original network ids)");
        }
        if m.services.is_empty() {
            bail!("the second multiplex has no channels");
        }
        for s in &m.services {
            if let Some(o) = self.services.iter().find(|o| o.lcn == s.lcn) {
                bail!("{} and {} have the same channel number {} (they must differ across both multiplexes)", o.name, s.name, s.lcn);
            }
        }
        Ok(Some((((f1 + f2) / 2.0 * 1e6).round() as u64, f1 < f2)))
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
            cable: if t.is_cable() { Some(cable_params(t.qam.unwrap_or(256), t.symbol_rate_ksym.unwrap_or(6952), t.oversample)?) } else { None },
        })
    }
}

/// Video encoder used for the channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    /// H.264 via libx264 (best quality per bit)
    H264,
    /// MPEG-2 (built into every ffmpeg; every DVB-T tuner decodes it)
    Mpeg2,
    /// HEVC / H.265 via libx265 (DVB-T2-era tuners only; several times the CPU of H.264)
    Hevc,
}

/// Which software video encoders the ffmpeg in use has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Encoders {
    pub x264: bool,
    pub x265: bool,
}

impl Encoders {
    pub const ALL: Encoders = Encoders { x264: true, x265: true };
    /// codec for channels left on "auto"
    pub fn default_codec(&self) -> VideoCodec {
        if self.x264 { VideoCodec::H264 } else { VideoCodec::Mpeg2 }
    }
}

/// A fully planned service: ids, pids, bitrates, ffmpeg arguments.
#[derive(Debug, Clone)]
pub struct Planned {
    pub name: String,
    pub lcn: u16,
    pub provider: Option<String>,
    pub visible: bool,
    pub service_id: u16,
    pub pmt_pid: u16,
    pub es_pid: u16,
    pub service_type: u8,
    pub video_kbps: u32,
    pub audio_kbps: u32,
    pub mux_bps: u32,
    pub ffmpeg_args: Vec<String>,
    /// video passed through: the remux reads the real codec from the encoder's PMT
    pub copy: bool,
    /// teletext folder (resolved) and its PID
    pub teletext: Option<(std::path::PathBuf, u16, String)>,
    pub hd: bool,
    /// HLS source: segments arrive in bursts
    pub bursty: bool,
    /// MHEG-5 app and the folder its picture paths are relative to
    pub mheg: Option<(super::mheg::MhegApp, Option<std::path::PathBuf>)>,
    /// guide pass-through: dvbt-tx fetches this URL itself, reads its EIT and feeds ffmpeg
    pub epg_url: Option<String>,
}

/// A live MPEG-TS stream over http(s): a link without a file extension (TVHeadend's
/// `/stream/channel/...`, most IPTV panels) or ending in .ts. Not HLS/DASH manifests or files.
pub fn is_live_ts_url(u: &str) -> bool {
    let s = u.trim().to_ascii_lowercase();
    if !(s.starts_with("http://") || s.starts_with("https://")) {
        return false;
    }
    let path = s.split(['?', '#']).next().unwrap_or("");
    let path = path.splitn(4, '/').nth(3).unwrap_or(""); // after scheme://host/
    if path.contains("hls") || path.contains("dash") || path.contains("manifest") {
        return false;
    }
    let last = path.rsplit('/').next().unwrap_or("");
    match last.rsplit_once('.') {
        Some((_, ext)) => matches!(ext, "ts" | "m2ts" | "mts" | "trp"),
        None => true,
    }
}

/// HLS or DASH: segments arrive in bursts.
pub fn is_segmented_url(u: &str) -> bool {
    let u = u.to_ascii_lowercase();
    u.contains(".m3u8") || u.contains("/hls") || u.contains(".mpd") || u.contains("/dash")
}

fn is_local(src: &str) -> bool {
    !src.contains("://")
}

/// Bitrate plan only (no side effects): used by the GUI on every frame.
pub fn plan_rates(cfg: &Config, payload_bps: f64) -> Result<Vec<Planned>> {
    plan_inner(cfg, payload_bps, None, false, Encoders::ALL)
}

/// Full plan including ffmpeg arguments. Relative paths in sources/slides are
/// resolved against `base_dir` (the folder of the config file).
pub fn plan(cfg: &Config, payload_bps: f64, base_dir: Option<&Path>, enc: Encoders) -> Result<Vec<Planned>> {
    plan_inner(cfg, payload_bps, base_dir, true, enc)
}

fn resolve(base: Option<&Path>, p: &str) -> String {
    match base {
        Some(b) if is_local(p) && p != "test" && Path::new(p).is_relative() => b.join(p).to_string_lossy().to_string(),
        _ => p.to_string(),
    }
}

fn plan_inner(cfg: &Config, payload_bps: f64, base_dir: Option<&Path>, build_args: bool, enc: Encoders) -> Result<Vec<Planned>> {
    // budget: payload minus SI allowance, minus 2% safety
    let budget = payload_bps * 0.98 - 60_000.0;
    let fixed: f64 = cfg
        .services
        .iter()
        .map(|s| s.video_kbps.unwrap_or(0) as f64 + (s.audio_kbps + s.extra_kbps()) as f64 + if has_teletext(s) { TELETEXT_KBPS / 1.10 } else { 0.0 }
                + if s.epg_on() { super::epg::EPG_KBPS / 1.10 } else { 0.0 }
                + s.mheg.as_ref().map(|m| m.kbps() / 1.10).unwrap_or(0.0))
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
    // each channel's mux rate is rounded up to a whole kbit/s below: keep 1 kbit/s per channel for that
    let spare = budget / overhead - fixed - n * (per_service_fixed + 1000.0) / overhead;
    let auto_each = if auto_video.is_empty() { 0.0 } else { (spare / auto_video.len() as f64 / 1000.0).floor() };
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
        let ak = s.audio_kbps + s.extra_kbps();
        let mux_bps = (((vk + ak) as f64 * 1000.0 * overhead + per_service_fixed) / 1000.0).ceil() as u32 * 1000;
        total += mux_bps as f64
            + if has_teletext(s) { TELETEXT_KBPS * 1000.0 } else { 0.0 }
            + if s.epg_on() { super::epg::EPG_KBPS * 1000.0 } else { 0.0 }
            + s.mheg.as_ref().map(|m| m.kbps() * 1000.0).unwrap_or(0.0);
        let service_id = service_id_for(s, i);
        // PIDs follow the service id, so adding/removing/reordering channels never moves a running one
        let slot = service_id as usize % 224;
        let pmt_pid = 0x1000 + slot as u16;
        let es_pid = 0x100 + 0x10 * slot as u16;
        if let Some(o) = out.iter().find(|o: &&Planned| o.service_id == service_id) {
            bail!("{} and {} have the same service id 0x{service_id:04x} (channel numbers must differ)", o.name, s.name);
        }
        if let Some(o) = out.iter().find(|o: &&Planned| o.pmt_pid == pmt_pid) {
            bail!("{} and {} would share PIDs; give one of them a different service id", o.name, s.name);
        }
        let vcodec = match s.video_codec.as_deref() {
            Some("h264") if !enc.x264 => {
                bail!("{}: H.264 needs an ffmpeg with libx264 (use the ffmpeg.exe bundled with dvbt-tx), or pick MPEG-2", s.name)
            }
            Some("hevc") if !enc.x265 => {
                bail!("{}: HEVC needs an ffmpeg with libx265 (use the ffmpeg.exe bundled with dvbt-tx), or pick H.264", s.name)
            }
            Some("h264") => VideoCodec::H264,
            Some("mpeg2") => VideoCodec::Mpeg2,
            Some("hevc") => VideoCodec::Hevc,
            _ => enc.default_codec(),
        };
        let copy = has_video && s.video_copy();
        let (w, h) = s.picture_size()?;
        // for passed-through video the size is the source's; the TV (HD) type marks it HD
        let hd = if copy { s.kind == Kind::Hd } else { h > 576 };
        let service_type = match (has_video, vcodec, hd) {
            (false, _, _) => if matches!(s.audio_codec_name(), "mp2" | "copy") { 0x02 } else { 0x0a },
            (true, VideoCodec::H264, true) => 0x19,
            (true, VideoCodec::H264, false) => 0x16,
            (true, VideoCodec::Mpeg2, true) => 0x11,
            (true, VideoCodec::Mpeg2, false) => 0x01,
            (true, VideoCodec::Hevc, _) => 0x1f,
        };

        let mut a: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "warning".into(), "-nostdin".into()];
        let s = &{
            let mut s = s.clone();
            s.source = resolve(base_dir, &s.source);
            s.audio_source = s.audio_source.as_deref().map(|x| resolve(base_dir, x));
            s.slides = s.slides.as_deref().map(|x| resolve(base_dir, x));
            s.teletext = s.teletext.as_deref().map(|x| resolve(base_dir, x));
            s
        };
        let push = |a: &mut Vec<String>, xs: &[&str]| a.extend(xs.iter().map(|x| x.to_string()));
        let fps = match s.fps {
            Some(50) => 50,
            _ => 25,
        };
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
            push(&mut a, &["-re", "-f", "lavfi", "-i", &format!("testsrc2=size={w}x{h}:rate={fps}")]);
            push(&mut a, &["-re", "-f", "lavfi", "-i", &sine]);
            audio_input = 1;
        } else if s.epg_on() {
            // dvbt-tx fetches the stream and reads its guide on the way to ffmpeg
            a.extend(s.input_args.iter().cloned());
            push(&mut a, &["-fflags", "+genpts+discardcorrupt", "-f", "mpegts", "-i", "pipe:0"]);
            if let Some(asrc) = &s.audio_source {
                add_input(&mut a, s, asrc);
                audio_input = 1;
            }
        } else {
            add_input(&mut a, s, &s.source);
            if let Some(asrc) = &s.audio_source {
                add_input(&mut a, s, asrc);
                audio_input = 1;
            }
        }
        if copy {
            push(&mut a, &["-map", "0:v:0", "-c:v", "copy"]);
        } else if has_video {
            push(&mut a, &["-map", "0:v:0"]);
            let (aw, ah) = if s.aspect.as_deref() == Some("4:3") { (4u32, 3u32) } else { (16, 9) };
            let (sn, sd) = {
                let (n, d) = (aw * h, ah * w);
                let g = gcd(n, d);
                (n / g, d / g)
            };
            // One resize pass: fit the source's display shape (dar, which includes its pixel
            // aspect) into the WxH raster of the chosen display aspect, then pad. Deinterlace only
            // frames flagged interlaced, and only into the frames we keep (send_frame at 25 fps),
            // and drop surplus frames before resizing so no work is wasted on them.
            let deint = if fps == 50 { "send_field" } else { "send_frame" };
            let vf = format!(
                "bwdif=mode={deint}:deint=interlaced,fps={fps},\
                 scale=w='2*trunc({w}*min(1\\,dar/({aw}/{ah}))/2)':h='2*trunc({h}*min(1\\,({aw}/{ah})/dar)/2)',\
                 pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar={sn}/{sd},format=yuv420p"
            );
            let vb = format!("{vk}k");
            push(&mut a, &["-vf", &vf]);
            match vcodec {
                VideoCodec::H264 => {
                    let level = if h > 720 || fps > 25 && h > 576 { "4.0" } else if h > 576 || fps > 25 { "3.2" } else { "3.0" };
                    let preset = s.x264_preset.as_deref().filter(|p| X264_PRESETS.contains(p)).unwrap_or("veryfast");
                    let gop = s.gop.unwrap_or(2 * fps).to_string();
                    push(&mut a, &["-c:v", "libx264", "-preset", preset, "-profile:v", "high", "-level:v", level]);
                    push(&mut a, &["-b:v", &vb, "-minrate", &vb, "-maxrate", &vb, "-bufsize", &format!("{}k", vk)]);
                    // rc-lookahead 20 (instead of 30-60) keeps memory and latency down at no visible cost
                    push(&mut a, &["-x264-params", "nal-hrd=cbr:force-cfr=1:rc-lookahead=20", "-g", &gop, "-bf", "2"]);
                }
                VideoCodec::Hevc => {
                    let level = if h > 720 || fps > 25 && h > 576 { "4.1" } else { "3.1" };
                    let preset = s.x264_preset.as_deref().filter(|p| X264_PRESETS.contains(p)).unwrap_or("veryfast");
                    let gop = s.gop.unwrap_or(2 * fps);
                    push(&mut a, &["-c:v", "libx265", "-preset", preset, "-profile:v", "main", "-b:v", &vb]);
                    // CBR with HRD, headers on every keyframe so receivers can join mid-stream
                    let params = format!(
                        "vbv-maxrate={vk}:vbv-bufsize={vk}:strict-cbr=1:hrd=1:repeat-headers=1:aud=1:level-idc={level}:\
                         keyint={gop}:min-keyint={gop}:no-scenecut=1:no-open-gop=1:bframes=3:rc-lookahead=20:log-level=error"
                    );
                    push(&mut a, &["-x265-params", &params]);
                }
                VideoCodec::Mpeg2 => {
                    // VBV limits: MP@ML 1835008 bit, MP@HL 9781248 bit
                    let vbv = vk.min(if hd { 9552 } else { 1792 });
                    let gop = s.gop.unwrap_or(12).to_string();
                    push(&mut a, &["-c:v", "mpeg2video", "-b:v", &vb, "-minrate", &vb, "-maxrate", &vb, "-bufsize", &format!("{vbv}k")]);
                    push(&mut a, &["-g", &gop, "-bf", "2", "-qmin", "2", "-mpv_flags", "+strict_gop"]);
                }
            }
            push(&mut a, &["-aspect", if aw == 4 { "4:3" } else { "16:9" }]);
        }
        if s.all_audio {
            push(&mut a, &["-map", &format!("{audio_input}:a")]);
        } else {
            push(&mut a, &["-map", &format!("{audio_input}:a:{}", s.audio_track)]);
        }
        if s.subtitles_on() {
            // DVB subtitles and teletext, with their languages (ffmpeg writes the descriptors)
            push(&mut a, &["-map", "0:s?", "-c:s", "copy"]);
        }
        if s.audio_codec_name() == "copy" {
            push(&mut a, &["-c:a", "copy"]);
        } else {
            // the encoder gets the channel's audio rate only (`ak` also holds room for extra tracks/subtitles)
            push(&mut a, &["-c:a", s.audio_codec_name(), "-b:a", &format!("{}k", encoder_audio_kbps(s.audio_codec_name(), s.audio_kbps)), "-ar", "48000", "-ac", "2"]);
        }
        push(&mut a, &["-f", "mpegts", "-muxrate", &mux_bps.to_string()]);
        push(&mut a, &["-mpegts_service_id", &service_id.to_string()]);
        push(&mut a, &["-mpegts_pmt_start_pid", &pmt_pid.to_string(), "-mpegts_start_pid", &es_pid.to_string()]);
        push(&mut a, &["-mpegts_transport_stream_id", &cfg.network.transport_stream_id.to_string()]);
        push(&mut a, &["-mpegts_original_network_id", &cfg.network.original_network_id.to_string()]);
        push(&mut a, &["-pcr_period", "30", "-max_muxing_queue_size", "4096", "pipe:1"]);

        out.push(Planned {
            name: s.name.clone(),
            lcn: s.lcn,
            provider: s.provider.clone().filter(|p| !p.trim().is_empty()),
            visible: !s.hidden,
            service_id,
            pmt_pid,
            es_pid,
            service_type,
            video_kbps: vk,
            audio_kbps: ak,
            mux_bps,
            ffmpeg_args: if build_args { a } else { Vec::new() },
            copy,
            hd,
            epg_url: s.epg_on().then(|| s.source.trim().to_string()),
            mheg: s.mheg.clone().filter(|m| !m.pages.is_empty()).map(|m| (m, base_dir.map(|b| b.to_path_buf()))),
            bursty: [Some(s.source.as_str()), s.audio_source.as_deref()].iter().flatten().any(|u| is_segmented_url(u)),
            teletext: s.teletext.as_ref().filter(|_| has_teletext(s)).map(|d| {
                let label = s.teletext_name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| s.name.clone());
                (std::path::PathBuf::from(d), es_pid + 0x0e, label)
            }),
        });
    }
    if total > budget {
        bail!(
            "services need {:.3} Mbit/s but the multiplex has {:.3} Mbit/s for them; lower video bitrates or change modulation",
            total / 1e6,
            budget / 1e6
        );
    }
    Ok(out)
}

/// MP2 only takes fixed bitrates: snap to the nearest one.
fn encoder_audio_kbps(codec: &str, kbps: u32) -> u32 {
    if codec != "mp2" {
        return kbps;
    }
    const MP2: [u32; 14] = [32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384];
    *MP2.iter().min_by_key(|r| r.abs_diff(kbps)).unwrap()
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

/// Teletext bitrate (TS level) for a channel with a teletext folder.
pub const TELETEXT_KBPS: f64 = 76.0;

fn has_teletext(s: &Service) -> bool {
    s.teletext.as_deref().map(|t| !t.trim().is_empty()).unwrap_or(false)
}

fn service_id_for(s: &Service, _i: usize) -> u16 {
    // default follows the channel number, so it stays put when channels are added or reordered
    s.service_id.unwrap_or(0x100 + s.lcn)
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_ts_links() {
        for u in ["http://tvh:9981/stream/channel/abc123?profile=pass", "http://h:8080/live/u/p/123.ts", "https://h/play/42"] {
            assert!(is_live_ts_url(u), "{u}");
        }
        for u in ["http://129.151.86.129:4500/bbcone.mpd", "https://h/x/index.m3u8", "http://h/hls/ch1", "http://h/dash/ch1", "http://h/film.mp4", "rtmp://h/live", "test", "C:/x.ts"] {
            assert!(!is_live_ts_url(u), "{u}");
        }
        assert!(is_segmented_url("http://129.151.86.129:4500/bbcone.mpd"));
    }

    #[test]
    fn mp2_rate_is_always_valid() {
        assert_eq!(encoder_audio_kbps("mp2", 232), 224);
        assert_eq!(encoder_audio_kbps("mp2", 192), 192);
        assert_eq!(encoder_audio_kbps("mp2", 500), 384);
        assert_eq!(encoder_audio_kbps("aac", 232), 232);
    }

    #[test]
    fn second_mux_own_network() {
        let mut c = Config::starter();
        let mut s = c.services[0].clone();
        s.lcn = 50;
        let mut n = c.network.clone();
        n.network_id = 0x3002;
        n.original_network_id = 0x233a;
        n.network_name = "Second".into();
        n.provider = "Other".into();
        n.transport_stream_id = 99;
        c.second = Some(SecondMux { frequency_mhz: c.transmitter.frequency_mhz + 8.0, transport_stream_id: c.network.transport_stream_id, network: Some(n), services: vec![s] });
        // same tsid is fine on another original network
        assert!(c.dual().is_ok(), "{:?}", c.dual());
        let c2 = c.second_config().unwrap();
        assert_eq!((c2.network.network_id, c2.network.original_network_id, c2.network.network_name.as_str(), c2.network.provider.as_str()), (0x3002, 0x233a, "Second", "Other"));
        assert_eq!(c2.network.transport_stream_id, c.network.transport_stream_id);
        let text = toml::to_string(&c).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.second.unwrap().network.unwrap().network_name, "Second");
    }
}
