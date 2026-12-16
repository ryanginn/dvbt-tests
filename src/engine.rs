//! Runs mux + modulator + output on a background thread. Shared by the CLI and the GUI.

use crate::dvbt::modulator::{to_cs8, Interp2, Modulator};
use std::sync::mpsc::{Receiver, SyncSender};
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
    /// HackRF frequency (for two multiplexes: the middle between them)
    pub freq_hz: u64,
    pub tx_gain_db: u32,
    pub amp: bool,
    pub iq_rms: f32,
    pub oversample: u32,
    /// two multiplexes side by side: Some(true) if the first is the lower one
    pub dual: Option<bool>,
}

impl Rf {
    pub fn from_config(cfg: &Config) -> Rf {
        let t = &cfg.transmitter;
        let dual = cfg.dual().ok().flatten();
        Rf {
            freq_hz: dual.map(|d| d.0).unwrap_or((t.frequency_mhz * 1e6).round() as u64),
            tx_gain_db: t.tx_gain_db,
            amp: t.amp,
            iq_rms: t.iq_rms,
            oversample: t.oversample,
            dual: dual.map(|d| d.1),
        }
    }
}

enum Sink {
    File(Box<dyn Write + Send>, Pacer, bool),
    /// device, config, sender once streaming, chunks queued before streaming starts
    Hackrf(HackRf, TxConfig, Option<std::sync::mpsc::SyncSender<Vec<u8>>>, Vec<Vec<u8>>),
}

/// TS packets per batch handed to a modulator thread (~16 ms at 24 Mbit/s).
const BATCH: usize = 256;
/// Batches in flight per modulator thread.
const IN_FLIGHT: usize = 4;

/// One multiplex's modulator (and 2x interpolator) on its own thread.
struct ModWorker {
    tx: SyncSender<Vec<[u8; 188]>>,
    rx: Receiver<Vec<Complex32>>,
}

impl ModWorker {
    fn spawn(p: &Params, interp: bool) -> ModWorker {
        let (tx, brx) = std::sync::mpsc::sync_channel::<Vec<[u8; 188]>>(IN_FLIGHT + 1);
        let (stx, rx) = std::sync::mpsc::sync_channel::<Vec<Complex32>>(IN_FLIGHT + 1);
        let p = p.clone();
        std::thread::spawn(move || {
            let mut modu = Modulator::new(&p);
            let mut ip = interp.then(Interp2::new);
            let mut sym = Vec::new();
            for batch in brx {
                for pk in &batch {
                    modu.push_packet(pk, &mut sym);
                }
                let out = match ip.as_mut() {
                    Some(ip) => {
                        let mut os = Vec::with_capacity(sym.len() * 2);
                        ip.process(&sym, &mut os);
                        sym.clear();
                        os
                    }
                    None => std::mem::take(&mut sym),
                };
                if stx.send(out).is_err() {
                    break;
                }
            }
        });
        ModWorker { tx, rx }
    }
}

/// Turns TS packets into IQ and delivers them to the HackRF or a file. With two multiplexes
/// each is modulated on its own thread at twice the rate, shifted half a channel down or up
/// (exactly 7/32 of the sample rate for any bandwidth) and the two are added.
pub struct Transmit {
    workers: Vec<ModWorker>,
    batches: Vec<Vec<[u8; 188]>>,
    in_flight: usize,
    /// samples from each worker not yet combined
    pending: Vec<Vec<Complex32>>,
    /// dual: first multiplex is the lower one; position of the frequency shift
    dual: Option<bool>,
    phase: usize,
    shift: [Complex32; 32],
    gain: f32,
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
        // DVB-C: the modulator already produces the final rate (oversample picks 2 or 2.5 samples per symbol)
        let os = if p.cable.is_some() { 1 } else if rf.dual.is_some() { 2 } else { rf.oversample };
        let sr = p.sample_rate() * os as f64;
        let sink = match iq_out {
            Some(path) => Sink::File(open_out(&path)?, Pacer { start: Instant::now() }, pace),
            None => {
                let h = HackRf::open(serial.as_deref())?;
                let bb = match (p.bandwidth.mhz(), rf.dual.is_some()) {
                    _ if p.cable.is_some() => {
                        // smallest MAX2837 filter setting that passes the whole cable channel
                        let need = p.cable.as_ref().unwrap().bandwidth_hz();
                        [1_750_000u32, 2_500_000, 3_500_000, 5_000_000, 5_500_000, 6_000_000, 7_000_000, 8_000_000, 9_000_000, 10_000_000, 12_000_000, 14_000_000]
                            .into_iter()
                            .find(|&f| f as f64 >= need * 0.999)
                            .unwrap_or(14_000_000)
                    }
                    (8, false) => 8_000_000,
                    (7, false) => 7_000_000,
                    (_, false) => 6_000_000,
                    (8, true) => 20_000_000,
                    (7, true) => 15_000_000,
                    (_, true) => 14_000_000,
                };
                let desc = h.describe();
                let txc = TxConfig { freq_hz: rf.freq_hz, sample_rate: sr, txvga_db: rf.tx_gain_db, amp: rf.amp, baseband_filter_hz: bb };
                logln!(
                    "[tx] {desc}: {:.3} MHz{}, {:.6} Msps, TX VGA {} dB, amp {}",
                    rf.freq_hz as f64 / 1e6,
                    if rf.dual.is_some() { " (between the two multiplexes)" } else { "" },
                    sr / 1e6,
                    rf.tx_gain_db,
                    if rf.amp { "ON" } else { "off" }
                );
                Sink::Hackrf(h, txc, None, Vec::new())
            }
        };
        let n = if rf.dual.is_some() { 2 } else { 1 };
        let shift = std::array::from_fn(|k| Complex32::from_polar(1.0, 2.0 * std::f32::consts::PI * 7.0 * k as f32 / 32.0));
        Ok(Transmit {
            workers: (0..n).map(|_| ModWorker::spawn(p, os == 2)).collect(),
            batches: vec![Vec::with_capacity(BATCH); n],
            in_flight: 0,
            pending: vec![Vec::new(); n],
            dual: rf.dual,
            phase: 0,
            shift,
            // two signals add up: each gets half the power so the total stays at iq_rms
            gain: rf.iq_rms * std::f32::consts::SQRT_2 / if n == 2 { std::f32::consts::SQRT_2 } else { 1.0 },
            bytes: Vec::new(),
            clipped: 0,
            samples: 0,
            sink,
            cf32,
            sample_rate: sr,
        })
    }

    /// One packet of the (first) multiplex.
    pub fn push(&mut self, pkt: &[u8; 188]) -> Result<()> {
        self.push_all(std::slice::from_ref(pkt))
    }

    /// One packet for each multiplex (in order).
    pub fn push_all(&mut self, pkts: &[[u8; 188]]) -> Result<()> {
        for (b, pk) in self.batches.iter_mut().zip(pkts) {
            b.push(*pk);
        }
        if self.batches[0].len() >= BATCH {
            self.dispatch()?;
            if self.in_flight >= IN_FLIGHT {
                self.collect()?;
            }
        }
        Ok(())
    }

    fn dispatch(&mut self) -> Result<()> {
        for (w, b) in self.workers.iter().zip(self.batches.iter_mut()) {
            w.tx.send(std::mem::replace(b, Vec::with_capacity(BATCH))).map_err(|_| anyhow::anyhow!("modulator stopped"))?;
        }
        self.in_flight += 1;
        Ok(())
    }

    /// Takes the oldest batch's samples from every modulator, combines and sends them.
    fn collect(&mut self) -> Result<()> {
        for (w, p) in self.workers.iter().zip(self.pending.iter_mut()) {
            let s = w.rx.recv().map_err(|_| anyhow::anyhow!("modulator stopped"))?;
            p.extend_from_slice(&s);
        }
        self.in_flight -= 1;
        let n = self.pending.iter().map(|p| p.len()).min().unwrap_or(0);
        let mixed: Vec<Complex32>;
        let samples: &[Complex32] = match self.dual {
            None => &self.pending[0][..n],
            Some(first_lower) => {
                let (lo, hi) = if first_lower { (&self.pending[0], &self.pending[1]) } else { (&self.pending[1], &self.pending[0]) };
                let mut ph = self.phase;
                mixed = (0..n)
                    .map(|k| {
                        let r = self.shift[ph];
                        ph = (ph + 1) & 31;
                        lo[k] * r.conj() + hi[k] * r
                    })
                    .collect();
                self.phase = ph;
                &mixed
            }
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
        for p in self.pending.iter_mut() {
            p.drain(..n);
        }
        self.output()
    }

    fn output(&mut self) -> Result<()> {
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
    /// Sends what is left (for files) and flushes.
    pub fn finish(&mut self) -> Result<()> {
        if let Sink::File(..) = &self.sink {
            if !self.batches[0].is_empty() {
                self.dispatch()?;
            }
            while self.in_flight > 0 {
                self.collect()?;
            }
            if let Sink::File(w, _, _) = &mut self.sink {
                w.flush()?;
            }
        }
        Ok(())
    }
}

/// "x.ts" -> "x-2.ts": the second multiplex's recording.
fn second_path(path: &str) -> String {
    match path.rsplit_once('.') {
        Some((a, b)) if !b.contains(['/', '\\']) => format!("{a}-2.{b}"),
        _ => format!("{path}-2"),
    }
}

fn what(cfg: &Config, target: &Target) -> String {
    match target {
        Target::Hackrf(_) => match &cfg.second {
            Some(m) => format!("Transmitting on {:.3} + {:.3} MHz", cfg.transmitter.frequency_mhz, m.frequency_mhz),
            None => format!("Transmitting on {:.3} MHz", cfg.transmitter.frequency_mhz),
        },
        Target::IqFile(f) => format!("Writing IQ to {f}"),
        Target::TsFile(f) => match &cfg.second {
            Some(_) => format!("Recording multiplexes to {f} and {}", second_path(f)),
            None => format!("Recording multiplex to {f}"),
        },
    }
}

/// One multiplex's encoders and remux.
struct Muxes {
    first: mux::Mux,
    second: Option<mux::Mux>,
}

/// Plans both multiplexes; each lists the other in its NIT.
#[allow(clippy::type_complexity)]
fn plan_both(cfg: &Config, rate: f64, base: Option<&std::path::Path>, enc: mux::config::Encoders) -> Result<(Config, Vec<mux::config::Planned>, Option<(Config, Vec<mux::config::Planned>)>)> {
    let c1 = cfg.first();
    let p1 = mux::config::plan(&c1, rate, base, enc).map_err(|e| if cfg.second.is_some() { e.context("first multiplex") } else { e })?;
    let second = match cfg.second_config() {
        Some(c2) => {
            let p2 = mux::config::plan(&c2, rate, base, enc).map_err(|e| e.context("second multiplex"))?;
            Some((c2, p2))
        }
        None => None,
    };
    Ok((c1, p1, second))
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
    let dual = cfg.dual()?;
    let ff = mux::probe_ffmpeg()?;
    logln!("[run] ffmpeg: {}", ff.summary());
    if !ff.has_x264 {
        logln!("[run] note: using MPEG-2 video. Use the ffmpeg.exe bundled with dvbt-tx for H.264 (better quality per bit).");
    }
    let rate = p.ts_bitrate();
    let (c1, p1, second) = plan_both(&cfg, rate, opts.base_dir.as_deref(), ff.encoders())?;

    // open the output before starting encoders, so a missing HackRF fails fast
    let mut tx = None;
    let mut ts_out = None;
    match target {
        Target::Hackrf(serial) => tx = Some(Transmit::new(&p, &Rf::from_config(&cfg), None, false, serial.clone(), false)?),
        Target::IqFile(path) => tx = Some(Transmit::new(&p, &Rf::from_config(&cfg), Some(path.clone()), false, None, path != "-")?),
        Target::TsFile(path) => {
            let second_out = if second.is_some() { Some(open_out(&second_path(path))?) } else { None };
            ts_out = Some((open_out(path)?, second_out, Pacer { start: Instant::now() }));
        }
    }
    status.lock().unwrap().what = what(&cfg, target);
    let summary2 = second.as_ref().map(|(c2, p2)| vec![mux::ts_summary(c2, p2)]).unwrap_or_default();
    let mut muxes = Muxes { first: mux::Mux::start(&c1, &p1, &ff.path, &summary2)?, second: None };
    if let Some((c2, p2)) = &second {
        muxes.second = Some(mux::Mux::start(c2, p2, &ff.path, &[mux::ts_summary(&c1, &p1)])?);
        logln!(
            "[run] two multiplexes, {:.3} Mbit/s each: {:.3} MHz ({} channels) and {:.3} MHz ({} channels)",
            rate / 1e6,
            c1.transmitter.frequency_mhz,
            p1.len(),
            c2.transmitter.frequency_mhz,
            p2.len()
        );
    } else {
        logln!("[run] {} channels, {:.3} Mbit/s multiplex", p1.len(), rate / 1e6);
    }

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
            let pk = muxes.first.remux.next_packet();
            let pk2 = muxes.second.as_mut().map(|m| m.remux.next_packet());
            if let Some(tx) = tx.as_mut() {
                match pk2 {
                    Some(pk2) => tx.push_all(&[pk, pk2])?,
                    None => tx.push(&pk)?,
                }
            } else if let Some((w, w2, pacer)) = ts_out.as_mut() {
                if n % 1000 == 0 {
                    pacer.wait_until(t);
                }
                w.write_all(&pk)?;
                if let (Some(w2), Some(pk2)) = (w2.as_mut(), pk2) {
                    w2.write_all(&pk2)?;
                }
            }
            n += 1;
            if last_status.elapsed() > Duration::from_millis(500) {
                last_status = Instant::now();
                // live updates (keep only the newest)
                if let Some(new) = updates.try_iter().last() {
                    let np = new.params();
                    let t_old = &cfg.transmitter;
                    let t_new = &new.transmitter;
                    let new_dual = new.dual();
                    if let Err(e) = &new_dual {
                        logln!("[error] update ignored: {e:#}");
                    } else if np.as_ref().ok() != Some(&p)
                        || t_old.oversample != t_new.oversample
                        || t_old.iq_rms != t_new.iq_rms
                        || new_dual.as_ref().ok().map(|d| d.map(|d| d.1)) != Some(dual.map(|d| d.1))
                    {
                        if np.is_ok() {
                            restart = Some(new);
                            break;
                        }
                        logln!("[error] update ignored: {:#}", np.unwrap_err());
                    } else {
                        match plan_both(&new, rate, opts.base_dir.as_deref(), ff.encoders()) {
                            Ok((c1, p1, second)) => {
                                let retune = Rf::from_config(&new).freq_hz != Rf::from_config(&cfg).freq_hz || t_old.tx_gain_db != t_new.tx_gain_db || t_old.amp != t_new.amp;
                                if retune {
                                    if let Some(tx) = tx.as_ref() {
                                        tx.retune(&Rf::from_config(&new))?;
                                    }
                                }
                                let summary2 = second.as_ref().map(|(c2, p2)| vec![mux::ts_summary(c2, p2)]).unwrap_or_default();
                                muxes.first.apply(&c1, &p1, &summary2)?;
                                if let (Some(m2), Some((c2, p2))) = (muxes.second.as_mut(), &second) {
                                    m2.apply(c2, p2, &[mux::ts_summary(&c1, &p1)])?;
                                }
                                cfg = new;
                                status.lock().unwrap().what = what(&cfg, target);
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
                st.channels = std::iter::once(&muxes.first)
                    .chain(muxes.second.as_ref())
                    .flat_map(|m| m.remux.channel_status())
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
    muxes.first.stop_all();
    if let Some(m) = muxes.second.as_mut() {
        m.stop_all();
    }
    if let Some(tx) = tx.as_mut() {
        tx.finish()?;
    }
    if let Some((w, w2, _)) = ts_out.as_mut() {
        w.flush()?;
        if let Some(w2) = w2.as_mut() {
            w2.flush()?;
        }
    }
    logln!("[run] stopped after {:.1}s", n as f64 * 1504.0 / rate);
    res.map(|_| restart)
}
