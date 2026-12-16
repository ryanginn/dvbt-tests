//! Runs mux + modulator + output on a background thread. Shared by the CLI and the GUI.

use crate::dvbt::modulator::{to_cs8, Interp2, Modulator};
use crate::dvbt::params::Params;
use crate::hackrf::{HackRf, TxConfig};
use crate::logln;
use crate::mux::{self, config::Config};
use anyhow::{bail, Result};
use num_complex::Complex32;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub enum Target {
    /// transmit with the HackRF (optional serial number)
    Hackrf(Option<String>),
    /// write int8 IQ (HackRF format) to a file, or "-" for stdout
    IqFile(String),
    /// write the multiplex itself (.ts) - for checking channels in VLC
    TsFile(String),
}

#[derive(Clone, Debug, Default)]
pub struct ChannelState {
    pub name: String,
    pub state: String,
    pub buffered_s: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub running: bool,
    pub seconds: f64,
    pub clipped_pct: f64,
    pub underruns: u64,
    pub channels: Vec<ChannelState>,
    pub error: Option<String>,
    pub what: String,
}

pub struct Engine {
    pub stop: Arc<AtomicBool>,
    pub status: Arc<Mutex<Status>>,
    updates: Mutex<std::sync::mpsc::Sender<Config>>,
    thread: Option<JoinHandle<()>>,
}

pub struct RunOptions {
    pub seconds: Option<f64>,
    /// folder that relative paths in the config are relative to
    pub base_dir: Option<PathBuf>,
}

impl Engine {
    pub fn start(cfg: Config, target: Target, opts: RunOptions) -> Engine {
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(Status { running: true, ..Default::default() }));
        let (s2, st2) = (stop.clone(), status.clone());
        let (utx, urx) = std::sync::mpsc::channel::<Config>();
        let thread = std::thread::spawn(move || {
            let mut cfg = cfg;
            loop {
                match run(&cfg, &target, &opts, &s2, &st2, &urx) {
                    Ok(Some(next)) => {
                        logln!("[run] transmission settings changed: restarting");
                        cfg = next;
                        continue;
                    }
                    Ok(None) => {}
                    Err(e) => {
                        logln!("[error] {e:#}");
                        st2.lock().unwrap().error = Some(format!("{e:#}"));
                    }
                }
                break;
            }
            s2.store(true, Ordering::Relaxed);
            st2.lock().unwrap().running = false;
        });
        Engine { stop, status, updates: Mutex::new(utx), thread: Some(thread) }
    }

    /// Apply a changed line-up / settings while running. Channel changes restart only the
    /// affected encoders; frequency and gain retune live; modulation changes restart briefly.
    pub fn update(&self, cfg: Config) {
        let _ = self.updates.lock().unwrap().send(cfg);
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn is_running(&self) -> bool {
        self.status.lock().unwrap().running
    }

    pub fn wait(mut self) -> Option<String> {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.status.lock().unwrap().error.clone()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Paces a producer against the wall clock.
struct Pacer {
    start: Instant,
}
impl Pacer {
    fn wait_until(&self, t: f64) {
        let el = self.start.elapsed().as_secs_f64();
        if t > el + 0.05 {
            std::thread::sleep(Duration::from_secs_f64(t - el));
        }
    }
}

pub fn open_out(path: &str) -> Result<Box<dyn Write + Send>> {
    use anyhow::Context;
    Ok(if path == "-" {
        Box::new(std::io::BufWriter::with_capacity(1 << 20, std::io::stdout()))
    } else {
        Box::new(std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(path).with_context(|| format!("creating {path}"))?))
    })
}

pub struct Rf {
    pub freq_hz: u64,
    pub tx_gain_db: u32,
    pub amp: bool,
    pub iq_rms: f32,
    pub oversample: u32,
}

impl Rf {
    pub fn from_config(cfg: &Config) -> Rf {
        let t = &cfg.transmitter;
        Rf { freq_hz: (t.frequency_mhz * 1e6).round() as u64, tx_gain_db: t.tx_gain_db, amp: t.amp, iq_rms: t.iq_rms, oversample: t.oversample }
    }
}

enum Sink {
    File(Box<dyn Write + Send>, Pacer, bool),
    /// device, config, sender once streaming, chunks queued before streaming starts
    Hackrf(HackRf, TxConfig, Option<std::sync::mpsc::SyncSender<Vec<u8>>>, Vec<Vec<u8>>),
}

/// Turns TS packets into IQ and delivers them to the HackRF or a file.
pub struct Transmit {
    modu: Modulator,
    interp: Option<Interp2>,
    gain: f32,
    sym: Vec<Complex32>,
    os: Vec<Complex32>,
    bytes: Vec<u8>,
    clipped: u64,
    samples: u64,
    sink: Sink,
    cf32: bool,
    pub sample_rate: f64,
}

impl Transmit {
    pub fn new(p: &Params, rf: &Rf, iq_out: Option<String>, cf32: bool, serial: Option<String>, pace: bool) -> Result<Self> {
        if rf.oversample != 1 && rf.oversample != 2 {
            bail!("oversample must be 1 or 2");
        }
        let sr = p.sample_rate() * rf.oversample as f64;
        let sink = match iq_out {
            Some(path) => Sink::File(open_out(&path)?, Pacer { start: Instant::now() }, pace),
            None => {
                let h = HackRf::open(serial.as_deref())?;
                let bb = match p.bandwidth.mhz() {
                    8 => 8_000_000,
                    7 => 7_000_000,
                    _ => 6_000_000,
                };
                let desc = h.describe();
                let txc = TxConfig { freq_hz: rf.freq_hz, sample_rate: sr, txvga_db: rf.tx_gain_db, amp: rf.amp, baseband_filter_hz: bb };
                logln!(
                    "[tx] {desc}: {:.3} MHz, {:.6} Msps, TX VGA {} dB, amp {}",
                    rf.freq_hz as f64 / 1e6,
                    sr / 1e6,
                    rf.tx_gain_db,
                    if rf.amp { "ON" } else { "off" }
                );
                Sink::Hackrf(h, txc, None, Vec::new())
            }
        };
        Ok(Transmit {
            modu: Modulator::new(p),
            interp: if rf.oversample == 2 { Some(Interp2::new()) } else { None },
            gain: rf.iq_rms * std::f32::consts::SQRT_2,
            sym: Vec::new(),
            os: Vec::new(),
            bytes: Vec::new(),
            clipped: 0,
            samples: 0,
            sink,
            cf32,
            sample_rate: sr,
        })
    }

    pub fn push(&mut self, pkt: &[u8; 188]) -> Result<()> {
        self.modu.push_packet(pkt, &mut self.sym);
        if self.sym.len() < 16384 {
            return Ok(());
        }
        let samples: &[Complex32] = if let Some(ip) = self.interp.as_mut() {
            self.os.clear();
            ip.process(&self.sym, &mut self.os);
            &self.os
        } else {
            &self.sym
        };
        self.samples += samples.len() as u64;
        if self.cf32 {
            for c in samples {
                self.bytes.extend_from_slice(&c.re.to_le_bytes());
                self.bytes.extend_from_slice(&c.im.to_le_bytes());
            }
        } else {
            to_cs8(samples, self.gain, &mut self.bytes, &mut self.clipped);
        }
        self.sym.clear();
        match &mut self.sink {
            Sink::File(w, pacer, pace) => {
                w.write_all(&self.bytes)?;
                if *pace {
                    pacer.wait_until(self.samples as f64 / self.sample_rate);
                }
                self.bytes.clear();
            }
            Sink::Hackrf(h, txc, tx, pending) => {
                let chunk = std::mem::take(&mut self.bytes);
                match tx {
                    None => {
                        // pre-fill ~0.5 s before streaming so the HackRF never starts starved
                        pending.push(chunk);
                        if self.samples as f64 / self.sample_rate >= 0.5 {
                            let s = h.start_tx(txc)?;
                            for c in pending.drain(..) {
                                s.send(c).map_err(|_| anyhow::anyhow!("HackRF gone"))?;
                            }
                            *tx = Some(s);
                        }
                    }
                    Some(s) => {
                        if !h.is_streaming() {
                            bail!("HackRF stopped streaming (unplugged?)");
                        }
                        s.send(chunk).map_err(|_| anyhow::anyhow!("HackRF gone"))?;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn seconds(&self) -> f64 {
        self.samples as f64 / self.sample_rate
    }
    pub fn clipped_pct(&self) -> f64 {
        self.clipped as f64 / (self.samples.max(1) * 2) as f64 * 100.0
    }
    pub fn retune(&self, rf: &Rf) -> Result<()> {
        if let Sink::Hackrf(h, txc, ..) = &self.sink {
            h.retune(rf.freq_hz, rf.tx_gain_db, rf.amp)?;
            let _ = txc;
            logln!("[tx] retuned: {:.3} MHz, TX VGA {} dB, amp {}", rf.freq_hz as f64 / 1e6, rf.tx_gain_db, if rf.amp { "ON" } else { "off" });
        }
        Ok(())
    }

    pub fn underruns(&self) -> u64 {
        match &self.sink {
            Sink::Hackrf(h, ..) => h.underruns(),
            _ => 0,
        }
    }
    pub fn finish(&mut self) -> Result<()> {
        if let Sink::File(w, _, _) = &mut self.sink {
            w.flush()?;
        }
        Ok(())
    }
}

/// Runs until stopped (Ok(None)) or until the transmission settings change (Ok(Some(new config))).
fn run(
    cfg: &Config,
    target: &Target,
    opts: &RunOptions,
    stop: &Arc<AtomicBool>,
    status: &Arc<Mutex<Status>>,
    updates: &std::sync::mpsc::Receiver<Config>,
) -> Result<Option<Config>> {
    let mut cfg = cfg.clone();
    let p = cfg.params()?;
    let ff = mux::probe_ffmpeg()?;
    logln!("[run] ffmpeg: {}", ff.summary());
    if !ff.has_x264 {
        logln!("[run] note: using MPEG-2 video. Use the ffmpeg.exe bundled with dvbt-tx for H.264 (better quality per bit).");
    }
    let planned = mux::config::plan(&cfg, p.ts_bitrate(), opts.base_dir.as_deref(), ff.encoders())?;
    let rate = p.ts_bitrate();

    // open the output before starting encoders, so a missing HackRF fails fast
    let mut tx = None;
    let mut ts_out = None;
    match target {
        Target::Hackrf(serial) => tx = Some(Transmit::new(&p, &Rf::from_config(&cfg), None, false, serial.clone(), false)?),
        Target::IqFile(path) => tx = Some(Transmit::new(&p, &Rf::from_config(&cfg), Some(path.clone()), false, None, path != "-")?),
        Target::TsFile(path) => ts_out = Some((open_out(path)?, Pacer { start: Instant::now() })),
    }
    status.lock().unwrap().what = match target {
        Target::Hackrf(_) => format!("Transmitting on {:.3} MHz", cfg.transmitter.frequency_mhz),
        Target::IqFile(f) => format!("Writing IQ to {f}"),
        Target::TsFile(f) => format!("Recording multiplex to {f}"),
    };
    let mut mux = mux::Mux::start(&cfg, &planned, &ff.path)?;
    logln!("[run] {} channels, {:.3} Mbit/s multiplex", planned.len(), rate / 1e6);

    let mut n: u64 = 0;
    let mut last_status = Instant::now();
    let mut last_log = Instant::now();
    let mut restart: Option<Config> = None;
    let res = (|| -> Result<()> {
        while !stop.load(Ordering::Relaxed) {
            let t = n as f64 * 1504.0 / rate;
            if opts.seconds.map(|s| t >= s).unwrap_or(false) {
                break;
            }
            let pk = mux.remux.next_packet();
            if let Some(tx) = tx.as_mut() {
                tx.push(&pk)?;
            } else if let Some((w, pacer)) = ts_out.as_mut() {
                if n % 1000 == 0 {
                    pacer.wait_until(t);
                }
                w.write_all(&pk)?;
            }
            n += 1;
            if last_status.elapsed() > Duration::from_millis(500) {
                last_status = Instant::now();
                // live updates (keep only the newest)
                if let Some(new) = updates.try_iter().last() {
                    let np = new.params();
                    let t_old = &cfg.transmitter;
                    let t_new = &new.transmitter;
                    if np.as_ref().ok() != Some(&p) || t_old.oversample != t_new.oversample || t_old.iq_rms != t_new.iq_rms {
                        if np.is_ok() {
                            restart = Some(new);
                            break;
                        }
                        logln!("[error] update ignored: {:#}", np.unwrap_err());
                    } else {
                        match mux::config::plan(&new, rate, opts.base_dir.as_deref(), ff.encoders()) {
                            Ok(planned) => {
                                if t_old.frequency_mhz != t_new.frequency_mhz || t_old.tx_gain_db != t_new.tx_gain_db || t_old.amp != t_new.amp {
                                    if let Some(tx) = tx.as_ref() {
                                        tx.retune(&Rf::from_config(&new))?;
                                    }
                                }
                                mux.apply(&new, &planned)?;
                                cfg = new;
                                let mut st = status.lock().unwrap();
                                st.what = match target {
                                    Target::Hackrf(_) => format!("Transmitting on {:.3} MHz", cfg.transmitter.frequency_mhz),
                                    _ => st.what.clone(),
                                };
                            }
                            Err(e) => logln!("[error] update not applied: {e:#}"),
                        }
                    }
                }
                let mut st = status.lock().unwrap();
                st.seconds = t;
                if let Some(tx) = tx.as_ref() {
                    st.clipped_pct = tx.clipped_pct();
                    st.underruns = tx.underruns();
                }
                st.channels = mux
                    .remux
                    .channel_status()
                    .into_iter()
                    .map(|(name, state, b)| ChannelState { name, state: state.to_string(), buffered_s: b })
                    .collect();
                if last_log.elapsed() > Duration::from_secs(30) {
                    last_log = Instant::now();
                    logln!("[run] {:.0}s, clipped {:.4}%, HackRF underruns {}", t, st.clipped_pct, st.underruns);
                }
            }
        }
        Ok(())
    })();
    if restart.is_none() {
        stop.store(true, Ordering::Relaxed);
    }
    mux.stop_all();
    if let Some(tx) = tx.as_mut() {
        tx.finish()?;
    }
    if let Some((w, _)) = ts_out.as_mut() {
        w.flush()?;
    }
    logln!("[run] stopped after {:.1}s", n as f64 * 1504.0 / rate);
    res.map(|_| restart)
}
