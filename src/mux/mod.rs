pub mod config;
pub mod remux;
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
    pub has_mp2: bool,
    pub has_https: bool,
}

impl FfmpegInfo {
    pub fn codec(&self) -> config::VideoCodec {
        if self.has_x264 { config::VideoCodec::H264 } else { config::VideoCodec::Mpeg2 }
    }
    pub fn summary(&self) -> String {
        format!(
            "{} ({}): video {}{}",
            self.path,
            self.version,
            if self.has_x264 { "H.264 (x264)" } else { "MPEG-2 (this ffmpeg has no libx264)" },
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

/// One supervised ffmpeg encoder feeding one remux input.
struct Runner {
    planned: Planned,
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Runner {
    fn spawn(p: Planned, ffmpeg: String, q: SharedQueue) -> Runner {
        let stop = Arc::new(AtomicBool::new(false));
        let child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let (stop2, child2, p2) = (stop.clone(), child.clone(), p.clone());
        std::thread::spawn(move || {
            let p = p2;
            let mut generation = 0u32;
            while !stop2.load(Ordering::Relaxed) {
                let spawned = no_window(&mut Command::new(&ffmpeg))
                    .args(&p.ffmpeg_args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn();
                match spawned {
                    Ok(mut c) => {
                        let out = c.stdout.take().unwrap();
                        if let Some(err) = c.stderr.take() {
                            let name = p.name.clone();
                            std::thread::spawn(move || {
                                use std::io::BufRead;
                                for line in std::io::BufReader::new(err).lines().map_while(|l| l.ok()) {
                                    if !line.contains("deprecated pixel format") && !line.trim().is_empty() {
                                        crate::logln!("[ffmpeg {name}] {line}");
                                    }
                                }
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

fn mux_info(cfg: &Config, planned: &[Planned], version: u8) -> Result<si::MuxInfo> {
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
                provider: cfg.network.provider.clone(),
                lcn: p.lcn,
            })
            .collect(),
        params: cfg.params()?,
        version,
    })
}

/// The running multiplex: remux + one encoder per channel. Channels can be
/// added, removed and changed while it runs.
pub struct Mux {
    pub remux: Remux,
    runners: Vec<Runner>,
    ffmpeg: String,
    version: u8,
}

impl Mux {
    pub fn start(cfg: &Config, planned: &[Planned], ffmpeg: &str) -> Result<Mux> {
        let params = cfg.params()?;
        let remux = Remux::new(mux_info(cfg, planned, 0)?, params.ts_bitrate());
        let mut m = Mux { remux, runners: Vec::new(), ffmpeg: ffmpeg.to_string(), version: 0 };
        for p in planned {
            m.add(p.clone());
        }
        Ok(m)
    }

    fn add(&mut self, p: Planned) {
        let q: SharedQueue = Arc::new(Mutex::new(InputQueue::default()));
        self.remux.add_input(p.service_id, &p.name, q.clone(), p.mux_bps as f64);
        self.runners.push(Runner::spawn(p, self.ffmpeg.clone(), q));
    }

    /// Apply a new line-up: only channels whose encoding changed are restarted.
    /// (Transmission parameters must be unchanged; the caller restarts for those.)
    pub fn apply(&mut self, cfg: &Config, planned: &[Planned]) -> Result<()> {
        let mut changed = 0;
        // stop removed or changed encoders
        let mut keep = Vec::new();
        for r in std::mem::take(&mut self.runners) {
            let same = planned.iter().any(|p| {
                p.service_id == r.planned.service_id && p.ffmpeg_args == r.planned.ffmpeg_args && p.mux_bps == r.planned.mux_bps
            });
            if same {
                keep.push(r);
            } else {
                crate::logln!("[mux] {}: stopping encoder", r.planned.name);
                r.stop();
                self.remux.remove_input(r.planned.service_id);
                changed += 1;
            }
        }
        self.runners = keep;
        for p in planned {
            if !self.runners.iter().any(|r| r.planned.service_id == p.service_id) {
                self.add(p.clone());
                changed += 1;
            } else if let Some(r) = self.runners.iter_mut().find(|r| r.planned.service_id == p.service_id) {
                r.planned = p.clone(); // name/LCN-only changes
            }
        }
        self.version = (self.version + 1) % 32;
        self.remux.set_info(mux_info(cfg, planned, self.version)?);
        crate::logln!("[mux] line-up updated: {} channel(s), {} encoder change(s), tables version {}", planned.len(), changed, self.version);
        Ok(())
    }

    pub fn stop_all(&mut self) {
        for r in &self.runners {
            r.stop();
        }
    }
}

impl Drop for Mux {
    fn drop(&mut self) {
        self.stop_all();
    }
}
