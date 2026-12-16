pub mod config;
pub mod remux;
pub mod teletext;
pub mod mheg;
pub mod carousel;
pub mod news;
pub mod dash;
pub mod epg;
pub mod si;

use anyhow::{Context, Result};
use config::{Config, Planned};
use remux::{InputQueue, Remux, SharedQueue};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};


/// Hide the console window ffmpeg would otherwise open on Windows.
pub fn no_window(c: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// Like [`no_window`], and the encoder runs at below-normal priority: the modulator must
/// never wait for the CPU (the HackRF would run dry), while an encoder that falls behind
/// only makes its own channel rebuffer.
pub fn encoder_process(c: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000 | 0x0000_4000); // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
    }
    c
}

/// ffmpeg to use: $DVBT_FFMPEG, else ffmpeg(.exe) next to dvbt-tx (the bundled one),
/// else ffmpeg/bin/ffmpeg(.exe) next to it, else whatever is on PATH.
pub fn ffmpeg_bin() -> String {
    if let Ok(p) = std::env::var("DVBT_FFMPEG") {
        if !p.is_empty() {
            return p;
        }
    }
    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())) {
        for c in [dir.join(exe), dir.join("ffmpeg").join("bin").join(exe)] {
            if c.is_file() {
                return c.to_string_lossy().to_string();
            }
        }
    }
    "ffmpeg".into()
}

#[derive(Clone, Debug)]
pub struct FfmpegInfo {
    pub path: String,
    pub version: String,
    pub has_x264: bool,
    pub has_x265: bool,
    pub has_mp2: bool,
    pub has_https: bool,
}

impl FfmpegInfo {
    pub fn encoders(&self) -> config::Encoders {
        config::Encoders { x264: self.has_x264, x265: self.has_x265 }
    }
    pub fn summary(&self) -> String {
        format!(
            "{} ({}): video {}{}{}",
            self.path,
            self.version,
            if self.has_x264 { "H.264 (x264)" } else { "MPEG-2 (this ffmpeg has no libx264)" },
            if self.has_x265 { ", HEVC (x265)" } else { "" },
            if self.has_https { "" } else { ", no https support" }
        )
    }
}

/// Finds ffmpeg and checks which encoders/protocols it has.
pub fn probe_ffmpeg() -> Result<FfmpegInfo> {
    let path = ffmpeg_bin();
    let run = |args: &[&str]| -> Result<String> {
        let o = no_window(&mut Command::new(&path))
            .args(args)
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("ffmpeg not found ({path}). Put ffmpeg.exe next to dvbt-tx.exe, on PATH, or set DVBT_FFMPEG"))?;
        Ok(String::from_utf8_lossy(&o.stdout).to_string())
    };
    let ver = run(&["-hide_banner", "-version"])?;
    let version = ver.lines().next().unwrap_or("").split_whitespace().nth(2).unwrap_or("?").to_string();
    let enc = run(&["-hide_banner", "-encoders"])?;
    let prot = run(&["-hide_banner", "-protocols"]).unwrap_or_default();
    let has = |list: &str, name: &str| list.lines().any(|l| l.split_whitespace().any(|w| w == name));
    let info = FfmpegInfo {
        has_x264: has(&enc, "libx264"),
        has_x265: has(&enc, "libx265"),
        has_mp2: has(&enc, "mp2"),
        has_https: has(&prot, "https"),
        path,
        version,
    };
    if !info.has_mp2 {
        anyhow::bail!("{} has no MP2 audio encoder; use the ffmpeg.exe bundled with dvbt-tx", info.path);
    }
    Ok(info)
}

/// Decoder complaints about a damaged or mid-stream-joined source. They are expected for a
/// moment after connecting to a live feed (the decoder waits for the next keyframe and
/// SPS/PPS), so they are counted and summarised rather than flooding the log.
fn is_source_glitch(line: &str) -> bool {
    const PATTERNS: [&str; 30] = [
        "non-existing SPS",
        "non-existing PPS",
        "no frame!",
        "decode_slice_header error",
        "error while decoding MB",
        "concealing",
        "co located POCs unavailable",
        "mmco: unref short failure",
        "Invalid NAL unit",
        "missing picture in access unit",
        "eference picture missing",
        "Missing reference picture",
        "illegal short term buffer state",
        "number of reference frames",
        "PES packet size mismatch",
        "Packet corrupt",
        "corrupt decoded frame",
        "top block unavailable",
        "left block unavailable",
        "cabac decode",
        "Error splitting the input into NAL units",
        "ac-tex damaged",
        "Warning MVs not available",
        "invalid cbp",
        "Invalid frame dimensions 0x0",
        "Increasing reorder buffer",
        "Header missing",
        "Last message repeated",
        "Continuity check failed",
        "decoding for stream 0 failed",
    ];
    PATTERNS.iter().any(|p| line.contains(p))
}

/// One supervised ffmpeg encoder feeding one remux input.
struct Runner {
    planned: Planned,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Runner {
    fn spawn(p: Planned, ffmpeg: String, q: SharedQueue, epg_store: epg::EpgStore) -> Runner {
        let stop = Arc::new(AtomicBool::new(false));
        let child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let (stop2, child2, p2) = (stop.clone(), child.clone(), p.clone());
        std::thread::spawn(move || {
            let p = p2;
            // DASH inputs go through our helper (ffmpeg's own DASH reader trips on real manifests)
            let args = dash::localize_args(&p.ffmpeg_args, &p.name);
            let mut generation = 0u32;
            while !stop2.load(Ordering::Relaxed) {
                let spawned = encoder_process(&mut Command::new(&ffmpeg))
                    .args(&args)
                    .stdin(if p.epg_url.is_some() { Stdio::piped() } else { Stdio::null() })
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn();
                match spawned {
                    Ok(mut c) => {
                        let out = c.stdout.take().unwrap();
                        // guide pass-through: we fetch the source and feed ffmpeg's stdin
                        if let (Some(url), Some(stdin)) = (p.epg_url.clone(), c.stdin.take()) {
                            let (name, sid, store, stop) = (p.name.clone(), p.service_id, epg_store.clone(), stop2.clone());
                            std::thread::spawn(move || {
                                let mut reader = epg::EitReader::new(&name, sid, store);
                                if let Err(e) = epg::tee(&url, stdin, &mut reader, &stop) {
                                    if !stop.load(Ordering::Relaxed) {
                                        crate::logln!("[mux] {name}: source: {e:#}");
                                    }
                                }
                            });
                        }
                        if let Some(err) = c.stderr.take() {
                            let name = p.name.clone();
                            std::thread::spawn(move || {
                                use std::io::BufRead;
                                let mut glitches = 0u32;
                                let mut since = std::time::Instant::now();
                                let report = |n: &mut u32, since: &mut std::time::Instant| {
                                    if *n > 0 {
                                        crate::logln!(
                                            "[ffmpeg {name}] source: {n} damaged/incomplete frames skipped in {:.0}s{}",
                                            since.elapsed().as_secs_f64(),
                                            " (normal for a moment after joining a live stream; if it keeps repeating, the source or network is dropping data)"
                                        );
                                    }
                                    *n = 0;
                                    *since = std::time::Instant::now();
                                };
                                for line in std::io::BufReader::new(err).lines().map_while(|l| l.ok()) {
                                    if line.contains("deprecated pixel format") || line.trim().is_empty() {
                                        continue;
                                    }
                                    if is_source_glitch(&line) {
                                        glitches += 1;
                                        if since.elapsed().as_secs() >= 10 {
                                            report(&mut glitches, &mut since);
                                        }
                                        continue;
                                    }
                                    crate::logln!("[ffmpeg {name}] {line}");
                                }
                                report(&mut glitches, &mut since);
                            });
                        }
                        *child2.lock().unwrap() = Some(c);
                        if stop2.load(Ordering::Relaxed) {
                            // stopped while starting
                            if let Some(mut c) = child2.lock().unwrap().take() {
                                let _ = c.kill();
                                let _ = c.wait();
                            }
                            break;
                        }
                        crate::logln!("[mux] {}: encoder started", p.name);
                        remux::read_ts_into(out, &q, generation);
                        if let Some(mut c) = child2.lock().unwrap().take() {
                            let _ = c.kill();
                            let _ = c.wait();
                        }
                        q.lock().unwrap().eof = false;
                        if !stop2.load(Ordering::Relaxed) {
                            crate::logln!("[mux] {}: encoder exited, restarting in 3s", p.name);
                        }
                    }
                    Err(e) => crate::logln!("[mux] {}: cannot start ffmpeg: {e}", p.name),
                }
                generation += 1;
                for _ in 0..30 {
                    if stop2.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        });
        Runner { planned: p, stop, child }
    }

    fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(c) = self.child.lock().unwrap().as_mut() {
            let _ = c.kill();
        }
    }
}

/// How a multiplex appears in the other multiplex's NIT.
pub fn ts_summary(cfg: &Config, planned: &[Planned]) -> si::OtherTs {
    si::OtherTs {
        tsid: cfg.network.transport_stream_id,
        onid: cfg.network.original_network_id,
        network_id: cfg.network.network_id,
        frequency_hz: (cfg.transmitter.frequency_mhz * 1e6).round() as u64,
        services: planned.iter().map(|p| (p.service_id, p.service_type, p.lcn, p.visible)).collect(),
    }
}

fn mux_info(cfg: &Config, planned: &[Planned], version: u8, others: &[si::OtherTs]) -> Result<si::MuxInfo> {
    Ok(si::MuxInfo {
        tsid: cfg.network.transport_stream_id,
        onid: cfg.network.original_network_id,
        network_id: cfg.network.network_id,
        network_name: cfg.network.network_name.clone(),
        frequency_hz: (cfg.transmitter.frequency_mhz * 1e6).round() as u64,
        services: planned
            .iter()
            .map(|p| si::ServiceInfo {
                service_id: p.service_id,
                pmt_pid: p.pmt_pid,
                service_type: p.service_type,
                name: p.name.clone(),
                provider: p.provider.clone().unwrap_or_else(|| cfg.network.provider.clone()),
                lcn: p.lcn,
                visible: p.visible,
                eit: p.epg_url.is_some(),
            })
            .collect(),
        params: cfg.params()?,
        lcn_pds: cfg.network.lcn_pds(),
        version,
        others: others.to_vec(),
    })
}

/// The running multiplex: remux + one encoder per channel. Channels can be
/// added, removed and changed while it runs.
pub struct Mux {
    pub remux: Remux,
    runners: Vec<Runner>,
    ffmpeg: String,
    oc_versions: std::collections::HashMap<u16, u8>,
    /// per channel: tells its carousel worker to stop
    oc_workers: std::collections::HashMap<u16, Arc<AtomicBool>>,
    /// guides read from the channels' sources
    epg: epg::EpgStore,
}

impl Mux {
    pub fn start(cfg: &Config, planned: &[Planned], ffmpeg: &str, others: &[si::OtherTs]) -> Result<Mux> {
        let params = cfg.params()?;
        let mut remux = Remux::new(mux_info(cfg, planned, 0, others)?, params.ts_bitrate());
        let epg = epg::EpgStore::default();
        remux.set_epg(epg.clone());
        let mut m = Mux { remux, runners: Vec::new(), ffmpeg: ffmpeg.to_string(), oc_versions: Default::default(), oc_workers: Default::default(), epg };
        for p in planned {
            m.add(p.clone());
        }
        Ok(m)
    }

    fn add(&mut self, p: Planned) {
        let q: SharedQueue = Arc::new(Mutex::new(InputQueue::default()));
        let opts = remux::InputOpts { pmt_pid: p.pmt_pid, snoop_type: p.copy.then_some(p.hd), teletext: p.teletext.clone(), bursty: p.bursty, epg: p.epg_url.is_some() };
        self.remux.add_input(p.service_id, &p.name, q.clone(), p.mux_bps as f64, opts);
        self.update_carousel(&p);
        if p.epg_url.is_none() {
            self.epg.lock().unwrap().remove(&p.service_id);
        }
        self.runners.push(Runner::spawn(p, self.ffmpeg.clone(), q, self.epg.clone()));
    }

    /// (Re)builds a channel's MHEG carousel in the background (fetching pictures can take a
    /// while); the remux keeps sending the old one until the new one is ready. A new version
    /// makes receivers reload the files.
    fn update_carousel(&mut self, p: &Planned) {
        self.stop_carousel(p.service_id);
        let Some((app, base)) = p.mheg.clone() else {
            self.remux.set_carousel(p.service_id, None);
            return;
        };
        let slot: remux::CarouselSlot = Arc::new(Mutex::new(None));
        let pid = p.es_pid + 0x0d;
        self.remux.set_carousel(p.service_id, Some((pid, 1, slot.clone(), app.kbps() * 1000.0)));
        let v = self.oc_versions.entry(p.service_id).or_insert(0);
        *v = (*v + 1) % 32;
        let stop = Arc::new(AtomicBool::new(false));
        self.oc_workers.insert(p.service_id, stop.clone());
        let job = CarouselJob { app, base, ffmpeg: self.ffmpeg.clone(), video: !matches!(p.service_type, 0x02 | 0x0a), name: p.name.clone(), version: *v, pid, slot, stop };
        std::thread::spawn(move || job.run());
    }

    fn stop_carousel(&mut self, sid: u16) {
        if let Some(stop) = self.oc_workers.remove(&sid) {
            stop.store(true, Ordering::Relaxed);
        }
    }

    /// Apply a new line-up: only channels whose encoding changed are restarted.
    /// (Transmission parameters must be unchanged; the caller restarts for those.)
    pub fn apply(&mut self, cfg: &Config, planned: &[Planned], others: &[si::OtherTs]) -> Result<()> {
        let mut changed = 0;
        // stop removed or changed encoders
        let mut keep = Vec::new();
        for r in std::mem::take(&mut self.runners) {
            let same = planned.iter().any(|p| {
                p.service_id == r.planned.service_id
                    && p.ffmpeg_args == r.planned.ffmpeg_args
                    && p.mux_bps == r.planned.mux_bps
                    && p.teletext == r.planned.teletext
            });
            if same {
                keep.push(r);
            } else {
                crate::logln!("[mux] {}: stopping encoder", r.planned.name);
                r.stop();
                self.remux.remove_input(r.planned.service_id);
                self.stop_carousel(r.planned.service_id);
                changed += 1;
            }
        }
        self.runners = keep;
        for p in planned {
            if !self.runners.iter().any(|r| r.planned.service_id == p.service_id) {
                self.add(p.clone());
                changed += 1;
            } else if let Some(i) = self.runners.iter().position(|r| r.planned.service_id == p.service_id) {
                let mheg_changed = self.runners[i].planned.mheg != p.mheg;
                self.runners[i].planned = p.clone(); // name/LCN-only changes
                if mheg_changed {
                    self.update_carousel(p);
                }
            }
        }
        self.remux.set_info(mux_info(cfg, planned, 0, others)?);
        crate::logln!("[mux] line-up updated: {} channel(s), {} encoder change(s), tables version {}", planned.len(), changed, self.remux.version());
        Ok(())
    }

    pub fn stop_all(&mut self) {
        for r in &self.runners {
            r.stop();
        }
        for stop in self.oc_workers.values() {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

impl Drop for Mux {
    fn drop(&mut self) {
        self.stop_all();
    }
}

/// Builds a channel's MHEG app into a carousel, then keeps fetching its live pictures and
/// sends a new build (only the changed modules get a new version) when one changes.
struct CarouselJob {
    app: mheg::MhegApp,
    base: Option<std::path::PathBuf>,
    ffmpeg: String,
    video: bool,
    name: String,
    version: u8,
    pid: u16,
    slot: remux::CarouselSlot,
    stop: Arc<AtomicBool>,
}

impl CarouselJob {
    fn fetch_feed(&self, url: &str, news: &mut mheg::NewsData, failing: &mut std::collections::HashSet<String>) -> bool {
        match news::fetch(url) {
            Ok(items) => {
                if failing.remove(url) {
                    crate::logln!("[mheg] {}: {url} works again", self.name);
                }
                if items.is_empty() {
                    crate::logln!("[mheg] {}: {url} has no stories", self.name);
                }
                let changed = news.get(url) != Some(&items);
                news.insert(url.to_string(), items);
                changed
            }
            Err(e) => {
                if failing.insert(url.to_string()) {
                    crate::logln!("[mheg] {}: could not fetch {url}: {e:#} (keeping the last stories)", self.name);
                }
                false
            }
        }
    }

    fn run(self) {
        use std::time::{Duration, Instant};
        let rate = self.app.kbps() * 1000.0;
        let mut pics = mheg::PictureCache::new(&self.ffmpeg);
        let mut news = mheg::NewsData::new();
        let mut failing = std::collections::HashSet::new();
        let feeds = mheg::feeds(&self.app);
        for (url, _) in &feeds {
            if self.stop.load(Ordering::Relaxed) {
                return;
            }
            self.fetch_feed(url, &mut news, &mut failing);
        }
        let built = match mheg::build(&self.app, self.base.as_deref(), self.video, &mut pics, &news) {
            Ok(b) => b,
            Err(e) => {
                crate::logln!("[mheg] {}: {e:#}", self.name);
                return;
            }
        };
        for w in &built.warnings {
            crate::logln!("[mheg] {}: {w}", self.name);
        }
        let car = carousel::Carousel::build(&built.files, 1, self.version, None, self.pid, rate);
        let stories: usize = news.values().map(|v| v.len()).sum();
        crate::logln!(
            "[mheg] {}: {} page(s), {} files, {:.0} kB carousel (one cycle every {:.1}s){}{}",
            self.name,
            self.app.pages.len(),
            built.files.len(),
            car.bytes as f64 / 1000.0,
            car.packets.len() as f64 * 1504.0 / rate,
            if built.live.is_empty() { String::new() } else { format!(", {} live picture(s)", built.live.len()) },
            if feeds.is_empty() { String::new() } else { format!(", {} feed(s) with {stories} stories", feeds.len()) }
        );
        if self.stop.load(Ordering::Relaxed) {
            return;
        }
        *self.slot.lock().unwrap() = Some(car.clone());
        let mut prev = car;
        let mut files = built.files;
        let mut live = built.live;
        if live.is_empty() && feeds.is_empty() {
            return;
        }
        let start = Instant::now();
        let mut feed_due: Vec<Instant> = feeds.iter().map(|f| start + Duration::from_secs(f.1 as u64 * 60)).collect();
        let mut live_due: Vec<Instant> = live.iter().map(|l| start + Duration::from_secs(l.refresh.max(5) as u64)).collect();
        while !self.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(500));
            let now = Instant::now();
            let mut changed = Vec::new();
            for (k, (url, mins)) in feeds.iter().enumerate() {
                if now < feed_due[k] || self.stop.load(Ordering::Relaxed) {
                    continue;
                }
                feed_due[k] = now + Duration::from_secs(*mins as u64 * 60);
                if self.fetch_feed(url, &mut news, &mut failing) {
                    changed.push(url.clone());
                }
            }
            for (k, l) in live.iter().enumerate() {
                if now < live_due[k] || self.stop.load(Ordering::Relaxed) {
                    continue;
                }
                live_due[k] = now + Duration::from_secs(l.refresh.max(5) as u64);
                match pics.refresh(&l.source, l.w, l.h) {
                    Ok(true) => {
                        failing.remove(&l.source);
                        changed.push(l.file.clone());
                    }
                    Ok(false) => {
                        if failing.remove(&l.source) {
                            crate::logln!("[mheg] {}: {} works again", self.name, l.source);
                        }
                    }
                    Err(e) => {
                        if failing.insert(l.source.clone()) {
                            crate::logln!("[mheg] {}: could not fetch {}: {e:#} (keeping the last picture)", self.name, l.source);
                        }
                    }
                }
            }
            if changed.is_empty() || self.stop.load(Ordering::Relaxed) {
                continue;
            }
            // Pictures come from the cache, so a rebuild only costs the encoding.
            match mheg::build(&self.app, self.base.as_deref(), self.video, &mut pics, &news) {
                Ok(b) => {
                    if b.files == files {
                        continue;
                    }
                    let car = carousel::Carousel::build(&b.files, 1, self.version, Some(&prev), self.pid, rate);
                    *self.slot.lock().unwrap() = Some(car.clone());
                    prev = car;
                    files = b.files;
                    if b.live.len() != live.len() {
                        live_due = b.live.iter().map(|l| now + Duration::from_secs(l.refresh.max(5) as u64)).collect();
                    }
                    live = b.live;
                    crate::logln!("[mheg] {}: updated {} on air", self.name, changed.join(", "));
                }
                Err(e) => crate::logln!("[mheg] {}: {e:#}", self.name),
            }
        }
    }
}
