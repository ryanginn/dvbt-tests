use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use dvbt_tx::dvbt::modulator::{to_cs8, Interp2, Modulator};
use dvbt_tx::dvbt::params::*;
use dvbt_tx::hackrf::{HackRf, TxConfig};
use dvbt_tx::mux::{self, config::Config};
use num_complex::Complex32;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Parser)]
#[command(name = "dvbt-tx", version, about = "DVB-T multiplexer + modulator for HackRF")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Show the bitrate plan and the ffmpeg command for every service.
    Plan { config: PathBuf },
    /// Build the multiplex from the feeds and write the transport stream
    /// (open the file in VLC to check channels before going on air).
    Mux {
        config: PathBuf,
        /// output .ts file, or - for stdout
        #[arg(short, long, default_value = "mux.ts")]
        out: String,
        /// stop after N seconds
        #[arg(long)]
        seconds: Option<f64>,
    },
    /// Build the multiplex and transmit it (HackRF by default).
    Run {
        config: PathBuf,
        /// write int8 IQ to a file (or - for stdout) instead of the HackRF
        #[arg(long)]
        iq_out: Option<String>,
        /// stop after N seconds
        #[arg(long)]
        seconds: Option<f64>,
        /// HackRF serial number (if more than one is attached)
        #[arg(long)]
        serial: Option<String>,
    },
    /// Modulate an existing CBR transport stream (must already be at the exact
    /// DVB-T payload rate, e.g. from `tsp ... -P regulate`).
    Modulate {
        /// input .ts or - for stdin
        input: String,
        #[arg(long, default_value = "8k")]
        mode: String,
        #[arg(long, default_value = "64qam")]
        constellation: String,
        #[arg(long, default_value = "2/3")]
        code_rate: String,
        #[arg(long, default_value = "1/32")]
        guard: String,
        #[arg(long, default_value_t = 8)]
        bandwidth_mhz: u32,
        /// loop the input file forever
        #[arg(long)]
        r#loop: bool,
        /// write int8 IQ here instead of transmitting
        #[arg(long)]
        iq_out: Option<String>,
        /// output format for --iq-out: cs8 (HackRF) or cf32
        #[arg(long, default_value = "cs8")]
        format: String,
        #[arg(long, default_value_t = 506.0)]
        frequency_mhz: f64,
        #[arg(long, default_value_t = 20)]
        tx_gain_db: u32,
        #[arg(long)]
        amp: bool,
        #[arg(long, default_value_t = 22.0)]
        iq_rms: f32,
        #[arg(long, default_value_t = 1)]
        oversample: u32,
    },
    /// Print payload bitrates for all DVB-T parameter combinations.
    Rates {
        #[arg(long, default_value_t = 8)]
        bandwidth_mhz: u32,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let stop = Arc::new(AtomicBool::new(false));
    {
        let stop = stop.clone();
        ctrlc::set_handler(move || {
            if stop.swap(true, Ordering::SeqCst) {
                std::process::exit(130);
            }
            eprintln!("\nstopping...");
        })
        .ok();
    }
    match cli.cmd {
        Cmd::Plan { config } => cmd_plan(&config),
        Cmd::Mux { config, out, seconds } => cmd_mux(&config, &out, seconds, stop),
        Cmd::Run { config, iq_out, seconds, serial } => cmd_run(&config, iq_out, seconds, serial, stop),
        Cmd::Modulate {
            input, mode, constellation, code_rate, guard, bandwidth_mhz, r#loop, iq_out, format,
            frequency_mhz, tx_gain_db, amp, iq_rms, oversample,
        } => {
            let p = Params {
                mode: Mode::parse(&mode)?,
                constellation: Constellation::parse(&constellation)?,
                code_rate: CodeRate::parse(&code_rate)?,
                guard: Guard::parse(&guard)?,
                bandwidth: Bandwidth::parse_mhz(bandwidth_mhz)?,
                cell_id: None,
            };
            let rf = Rf { freq_hz: (frequency_mhz * 1e6) as u64, tx_gain_db, amp, iq_rms, oversample };
            cmd_modulate(&p, &input, r#loop, iq_out, &format, &rf, stop)
        }
        Cmd::Rates { bandwidth_mhz } => {
            let bw = Bandwidth::parse_mhz(bandwidth_mhz)?;
            println!("{:<6} {:<6} {:>10} {:>10} {:>10} {:>10}", "const", "rate", "GI 1/32", "GI 1/16", "GI 1/8", "GI 1/4");
            for c in ["qpsk", "16qam", "64qam"] {
                for r in ["1/2", "2/3", "3/4", "5/6", "7/8"] {
                    print!("{c:<6} {r:<6}");
                    for g in ["1/32", "1/16", "1/8", "1/4"] {
                        let p = Params {
                            constellation: Constellation::parse(c)?,
                            code_rate: CodeRate::parse(r)?,
                            guard: Guard::parse(g)?,
                            bandwidth: bw,
                            ..Default::default()
                        };
                        print!(" {:>10.3}", p.ts_bitrate() / 1e6);
                    }
                    println!();
                }
            }
            Ok(())
        }
    }
}

fn load(config: &PathBuf) -> Result<(Config, Params, Vec<mux::config::Planned>)> {
    let cfg = Config::load(config)?;
    let p = cfg.params()?;
    let planned = mux::config::plan(&cfg, p.ts_bitrate())?;
    Ok((cfg, p, planned))
}

fn cmd_plan(config: &PathBuf) -> Result<()> {
    let (cfg, p, planned) = load(config)?;
    println!(
        "Multiplex: {} {} {} GI {} on {:.3} MHz ({} MHz) -> {:.3} Mbit/s payload",
        match p.mode { Mode::K2 => "2k", Mode::K8 => "8k" },
        cfg.transmitter.constellation,
        cfg.transmitter.code_rate,
        cfg.transmitter.guard,
        cfg.transmitter.frequency_mhz,
        cfg.transmitter.bandwidth_mhz,
        p.ts_bitrate() / 1e6
    );
    let mut total = 0;
    for s in &planned {
        total += s.mux_bps;
        println!(
            "  LCN {:>3}  sid 0x{:04x}  type 0x{:02x}  video {:>5} kb/s  audio {:>3} kb/s  mux {:>6.3} Mb/s  {}",
            s.lcn, s.service_id, s.service_type, s.video_kbps, s.audio_kbps, s.mux_bps as f64 / 1e6, s.name
        );
    }
    println!("  total {:.3} Mb/s of {:.3} ({:.0}% used)", total as f64 / 1e6, p.ts_bitrate() / 1e6, total as f64 / p.ts_bitrate() * 100.0);
    for s in &planned {
        println!("\n# {}\n{} {}", s.name, mux::ffmpeg_bin(), s.ffmpeg_args.iter().map(|a| shell_quote(a)).collect::<Vec<_>>().join(" "));
    }
    Ok(())
}

fn shell_quote(a: &str) -> String {
    if a.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=+,".contains(c)) {
        a.to_string()
    } else {
        format!("\"{}\"", a.replace('"', "\\\""))
    }
}

fn open_out(path: &str) -> Result<Box<dyn Write>> {
    Ok(if path == "-" {
        Box::new(std::io::BufWriter::with_capacity(1 << 20, std::io::stdout().lock()))
    } else {
        Box::new(std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(path).with_context(|| format!("creating {path}"))?))
    })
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

fn cmd_mux(config: &PathBuf, out: &str, seconds: Option<f64>, stop: Arc<AtomicBool>) -> Result<()> {
    let (cfg, p, planned) = load(config)?;
    let (mut m, children) = mux::start(&cfg, &planned, stop.clone())?;
    let mut w = open_out(out)?;
    let rate = p.ts_bitrate();
    let pacer = Pacer { start: Instant::now() };
    let mut n: u64 = 0;
    eprintln!("[mux] writing {:.3} Mbit/s CBR transport stream to {out}", rate / 1e6);
    while !stop.load(Ordering::Relaxed) {
        let t = n as f64 * 1504.0 / rate;
        if seconds.map(|s| t >= s).unwrap_or(false) {
            break;
        }
        if n % 1000 == 0 {
            pacer.wait_until(t);
        }
        w.write_all(&m.next_packet())?;
        n += 1;
    }
    w.flush()?;
    stop.store(true, Ordering::Relaxed);
    mux::kill_all(&children);
    Ok(())
}

struct Rf {
    freq_hz: u64,
    tx_gain_db: u32,
    amp: bool,
    iq_rms: f32,
    oversample: u32,
}

/// Turns TS packets into IQ and delivers them to the HackRF or a file.
struct Transmit {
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
}

enum Sink {
    File(Box<dyn Write>, Pacer),
    Hackrf(HackRf, std::sync::mpsc::SyncSender<Vec<u8>>),
}

impl Transmit {
    fn new(p: &Params, rf: &Rf, iq_out: Option<String>, cf32: bool, serial: Option<String>, pace: bool) -> Result<Self> {
        if rf.oversample != 1 && rf.oversample != 2 {
            bail!("oversample must be 1 or 2");
        }
        let sr = p.sample_rate() * rf.oversample as f64;
        let sink = match iq_out {
            Some(path) => {
                let _ = pace;
                Sink::File(open_out(&path)?, Pacer { start: Instant::now() })
            }
            None => {
                let mut h = HackRf::open(serial.as_deref())?;
                let bb = if p.bandwidth.mhz() == 8 { 8_000_000 } else if p.bandwidth.mhz() == 7 { 7_000_000 } else { 6_000_000 };
                let tx = h.start_tx(&TxConfig { freq_hz: rf.freq_hz, sample_rate: sr, txvga_db: rf.tx_gain_db, amp: rf.amp, baseband_filter_hz: bb })?;
                eprintln!(
                    "[tx] HackRF on {:.3} MHz, {:.6} Msps, TX VGA {} dB, amp {}",
                    rf.freq_hz as f64 / 1e6, sr / 1e6, rf.tx_gain_db, if rf.amp { "ON" } else { "off" }
                );
                Sink::Hackrf(h, tx)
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
        })
    }

    fn push(&mut self, pkt: &[u8; 188], pace_rate: Option<f64>) -> Result<()> {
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
            Sink::File(w, pacer) => {
                w.write_all(&self.bytes)?;
                if let Some(sr) = pace_rate {
                    pacer.wait_until(self.samples as f64 / sr);
                }
                self.bytes.clear();
            }
            Sink::Hackrf(h, tx) => {
                if !h.is_streaming() {
                    bail!("HackRF stopped streaming");
                }
                tx.send(std::mem::take(&mut self.bytes)).map_err(|_| anyhow::anyhow!("HackRF gone"))?;
            }
        }
        Ok(())
    }

    fn status(&self, sr: f64) -> String {
        let clip = self.clipped as f64 / (self.samples.max(1) * 2) as f64 * 100.0;
        let under = match &self.sink {
            Sink::Hackrf(h, _) => format!(", HackRF underruns {}", h.underruns()),
            _ => String::new(),
        };
        format!("{:.0}s on air, clipped {:.4}%{}", self.samples as f64 / sr, clip, under)
    }

    fn finish(&mut self) -> Result<()> {
        if let Sink::File(w, _) = &mut self.sink {
            w.flush()?;
        }
        Ok(())
    }
}

fn cmd_run(config: &PathBuf, iq_out: Option<String>, seconds: Option<f64>, serial: Option<String>, stop: Arc<AtomicBool>) -> Result<()> {
    let (cfg, p, planned) = load(config)?;
    let t = &cfg.transmitter;
    let rf = Rf { freq_hz: (t.frequency_mhz * 1e6).round() as u64, tx_gain_db: t.tx_gain_db, amp: t.amp, iq_rms: t.iq_rms, oversample: t.oversample };
    let sr = p.sample_rate() * rf.oversample as f64;
    let pace = iq_out.as_deref().map(|o| o != "-").unwrap_or(false);
    let mut tx = Transmit::new(&p, &rf, iq_out, false, serial, pace)?;
    let (mut m, children) = mux::start(&cfg, &planned, stop.clone())?;
    let rate = p.ts_bitrate();
    eprintln!("[run] {} services, {:.3} Mbit/s multiplex", planned.len(), rate / 1e6);
    let mut n: u64 = 0;
    let mut last = Instant::now();
    let res = (|| -> Result<()> {
        while !stop.load(Ordering::Relaxed) {
            if seconds.map(|s| n as f64 * 1504.0 / rate >= s).unwrap_or(false) {
                break;
            }
            let pk = m.next_packet();
            tx.push(&pk, if pace { Some(sr) } else { None })?;
            n += 1;
            if last.elapsed() > Duration::from_secs(10) {
                eprintln!("[run] {}", tx.status(sr));
                last = Instant::now();
            }
        }
        Ok(())
    })();
    stop.store(true, Ordering::Relaxed);
    mux::kill_all(&children);
    tx.finish()?;
    eprintln!("[run] {}", tx.status(sr));
    res
}

fn cmd_modulate(p: &Params, input: &str, looping: bool, iq_out: Option<String>, format: &str, rf: &Rf, stop: Arc<AtomicBool>) -> Result<()> {
    let cf32 = match format {
        "cs8" => false,
        "cf32" => true,
        _ => bail!("format must be cs8 or cf32"),
    };
    let mut tx = Transmit::new(p, rf, iq_out, cf32, None, false)?;
    let mut pk = [0u8; 188];
    loop {
        let mut r: Box<dyn Read> = if input == "-" {
            Box::new(std::io::stdin().lock())
        } else {
            Box::new(std::io::BufReader::new(std::fs::File::open(input).with_context(|| format!("opening {input}"))?))
        };
        loop {
            if stop.load(Ordering::Relaxed) {
                return tx.finish();
            }
            match r.read_exact(&mut pk) {
                Ok(()) => {}
                Err(_) => break,
            }
            if pk[0] != 0x47 {
                // resync byte by byte
                let mut b = [0u8; 1];
                while r.read_exact(&mut b).is_ok() && b[0] != 0x47 {}
                pk[0] = 0x47;
                if r.read_exact(&mut pk[1..]).is_err() {
                    break;
                }
            }
            tx.push(&pk, None)?;
        }
        if !looping || input == "-" {
            break;
        }
    }
    tx.finish()
}
