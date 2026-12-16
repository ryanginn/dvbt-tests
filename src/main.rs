mod gui;
mod mheg_gui;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use dvbt_tx::dvbt::params::*;
use dvbt_tx::engine::{Engine, Rf, RunOptions, Target, Transmit};
use dvbt_tx::mux::{self, config::Config};
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Parser)]
#[command(name = "dvbt-tx", version, about = "DVB-T multiplexer + modulator for HackRF. Run with no arguments for the GUI.")]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Open the graphical interface (default when run with no arguments).
    Gui,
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
        /// write IQ here instead of transmitting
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
        /// a second transport stream for the channel above (two multiplexes, frequency is
        /// then the middle between them); both files are read in step
        #[arg(long)]
        second: Option<String>,
        /// DVB-C instead of DVB-T, with this QAM order (16, 64, 128, 256); the DVB-T options are then ignored
        #[arg(long)]
        cable_qam: Option<u32>,
        /// DVB-C symbol rate in ksym/s
        #[arg(long, default_value_t = 6952)]
        symbol_rate: u32,
    },
    /// Print payload bitrates for all DVB-T parameter combinations (and DVB-C).
    Rates {
        #[arg(long, default_value_t = 8)]
        bandwidth_mhz: u32,
    },
}

/// When started by double-click, Windows gives us a console of our own: hide it.
/// When started from cmd/PowerShell, the console is shared and stays.
#[cfg(windows)]
fn detach_own_console() {
    unsafe extern "system" {
        fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
        fn FreeConsole() -> i32;
    }
    unsafe {
        let mut ids = [0u32; 4];
        if GetConsoleProcessList(ids.as_mut_ptr(), 4) <= 1 {
            FreeConsole();
        }
    }
}
#[cfg(not(windows))]
fn detach_own_console() {}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let cmd = match cli.cmd {
        None | Some(Cmd::Gui) => {
            detach_own_console();
            return gui::run();
        }
        Some(c) => c,
    };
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
    match cmd {
        Cmd::Gui => unreachable!(),
        Cmd::Plan { config } => cmd_plan(&config),
        Cmd::Mux { config, out, seconds } => run_engine(&config, Target::TsFile(out), seconds, stop),
        Cmd::Run { config, iq_out, seconds, serial } => {
            let target = match iq_out {
                Some(f) => Target::IqFile(f),
                None => Target::Hackrf(serial),
            };
            run_engine(&config, target, seconds, stop)
        }
        Cmd::Modulate {
            input, mode, constellation, code_rate, guard, bandwidth_mhz, r#loop, iq_out, format,
            frequency_mhz, tx_gain_db, amp, iq_rms, oversample, second, cable_qam, symbol_rate,
        } => {
            let p = Params {
                mode: Mode::parse(&mode)?,
                constellation: Constellation::parse(&constellation)?,
                code_rate: CodeRate::parse(&code_rate)?,
                guard: Guard::parse(&guard)?,
                bandwidth: Bandwidth::parse_mhz(bandwidth_mhz)?,
                cell_id: None,
                cable: cable_qam.map(|q| mux::config::cable_params(q, symbol_rate, oversample)).transpose()?,
            };
            if p.cable.is_some() && second.is_some() {
                anyhow::bail!("--second is for DVB-T only");
            }
            let rf = Rf { freq_hz: (frequency_mhz * 1e6) as u64, tx_gain_db, amp, iq_rms, oversample, dual: second.as_ref().map(|_| true) };
            match second {
                Some(second) => cmd_modulate_two(&p, &input, &second, iq_out, &format, &rf, stop),
                None => cmd_modulate(&p, &input, r#loop, iq_out, &format, &rf, stop),
            }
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
            println!();
            println!("DVB-C (roll-off 0.15)");
            println!("{:<8} {:>10} {:>10} {:>10}", "qam", "6900 ks/s", "6952 ks/s", "5217 ks/s");
            for q in dvbt_tx::dvbt::params::CABLE_QAMS {
                print!("{:<8}", format!("{q}-QAM"));
                for sr in [6900, 6952, 5217] {
                    let p = Params { cable: Some(mux::config::cable_params(q, sr, 1)?), ..Default::default() };
                    print!(" {:>10.3}", p.ts_bitrate() / 1e6);
                }
                println!();
            }
            Ok(())
        }
    }
}

fn base_dir(config: &PathBuf) -> Option<PathBuf> {
    std::fs::canonicalize(config).ok().and_then(|p| p.parent().map(|p| p.to_path_buf()))
}

fn run_engine(config: &PathBuf, target: Target, seconds: Option<f64>, stop: Arc<AtomicBool>) -> Result<()> {
    let cfg = Config::load(config)?;
    let e = Engine::start(cfg, target, RunOptions { seconds, base_dir: base_dir(config) });
    while e.is_running() {
        if stop.load(Ordering::Relaxed) {
            e.request_stop();
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    match e.wait() {
        Some(err) => bail!(err),
        None => Ok(()),
    }
}

fn cmd_plan(config: &PathBuf) -> Result<()> {
    let cfg = Config::load(config)?;
    let p = cfg.params()?;
    let ff = mux::probe_ffmpeg()?;
    println!("ffmpeg: {}", ff.summary());
    let planned = mux::config::plan(&cfg, p.ts_bitrate(), base_dir(config).as_deref(), ff.encoders())?;
    match &p.cable {
        Some(c) => println!(
            "Multiplex: DVB-C {}-QAM {:.0} ksym/s on {:.3} MHz ({:.2} MHz wide) -> {:.3} Mbit/s payload",
            c.qam,
            c.symbol_rate / 1e3,
            cfg.transmitter.frequency_mhz,
            c.bandwidth_hz() / 1e6,
            p.ts_bitrate() / 1e6
        ),
        None => println!(
            "Multiplex: DVB-T {} {} {} GI {} on {:.3} MHz ({} MHz) -> {:.3} Mbit/s payload",
            cfg.transmitter.mode,
            cfg.transmitter.constellation,
            cfg.transmitter.code_rate,
            cfg.transmitter.guard,
            cfg.transmitter.frequency_mhz,
            cfg.transmitter.bandwidth_mhz,
            p.ts_bitrate() / 1e6
        ),
    }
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
        println!("\n# {}\n{} {}", s.name, ff.path, s.ffmpeg_args.iter().map(|a| shell_quote(a)).collect::<Vec<_>>().join(" "));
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

/// Two files side by side (first below, second above); stops at the shorter one.
fn cmd_modulate_two(p: &Params, a: &str, b: &str, iq_out: Option<String>, format: &str, rf: &Rf, stop: Arc<AtomicBool>) -> Result<()> {
    let cf32 = format == "cf32";
    let mut tx = Transmit::new(p, rf, iq_out, cf32, None, false)?;
    let open = |f: &str| -> Result<std::io::BufReader<std::fs::File>> { Ok(std::io::BufReader::new(std::fs::File::open(f).with_context(|| format!("opening {f}"))?)) };
    let (mut ra, mut rb) = (open(a)?, open(b)?);
    let mut pk = [[0u8; 188]; 2];
    while !stop.load(Ordering::Relaxed) && ra.read_exact(&mut pk[0]).is_ok() && rb.read_exact(&mut pk[1]).is_ok() {
        tx.push_all(&pk)?;
    }
    tx.finish()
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
            if r.read_exact(&mut pk).is_err() {
                break;
            }
            if pk[0] != 0x47 {
                let mut b = [0u8; 1];
                while r.read_exact(&mut b).is_ok() && b[0] != 0x47 {}
                pk[0] = 0x47;
                if r.read_exact(&mut pk[1..]).is_err() {
                    break;
                }
            }
            tx.push(&pk)?;
        }
        if !looping || input == "-" {
            break;
        }
    }
    tx.finish()
}
