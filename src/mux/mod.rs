pub mod config;
pub mod remux;
pub mod si;

use anyhow::{Context, Result};
use config::{Config, Planned};
use remux::{InputQueue, Remux, SharedQueue};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub type Children = Arc<Mutex<Vec<Option<Child>>>>;

/// Hide the console window ffmpeg would otherwise open on Windows.
pub fn no_window(c: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

pub fn ffmpeg_bin() -> String {
    std::env::var("DVBT_FFMPEG").unwrap_or_else(|_| "ffmpeg".into())
}

/// Spawns one supervised ffmpeg per service and returns the remultiplexer.
pub fn start(cfg: &Config, planned: &[Planned], stop: Arc<AtomicBool>) -> Result<(Remux, Children)> {
    let params = cfg.params()?;
    let info = si::MuxInfo {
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
        params: params.clone(),
    };
    let mut mux = Remux::new(info, params.ts_bitrate());
    let children: Children = Arc::new(Mutex::new(planned.iter().map(|_| None).collect()));
    // check ffmpeg exists up front
    no_window(&mut Command::new(ffmpeg_bin()))
        .arg("-version")
        .stdout(Stdio::null())
        .status()
        .context("ffmpeg not found: install it or set DVBT_FFMPEG to its path")?;
    for (i, p) in planned.iter().enumerate() {
        let q: SharedQueue = Arc::new(Mutex::new(InputQueue::default()));
        mux.add_input(&p.name, q.clone(), p.mux_bps as f64);
        let p = p.clone();
        let children = children.clone();
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut generation = 0u32;
            while !stop.load(Ordering::Relaxed) {
                let child = no_window(&mut Command::new(ffmpeg_bin()))
                    .args(&p.ffmpeg_args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn();
                match child {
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
                        children.lock().unwrap()[i] = Some(c);
                        crate::logln!("[mux] {}: encoder started", p.name);
                        remux::read_ts_into(out, &q, generation);
                        if let Some(mut c) = children.lock().unwrap()[i].take() {
                            let _ = c.kill();
                            let _ = c.wait();
                        }
                        q.lock().unwrap().eof = false;
                        if !stop.load(Ordering::Relaxed) {
                            crate::logln!("[mux] {}: encoder exited, restarting in 3s", p.name);
                        }
                    }
                    Err(e) => crate::logln!("[mux] {}: cannot start ffmpeg: {e}", p.name),
                }
                generation += 1;
                std::thread::sleep(std::time::Duration::from_secs(3));
            }
        });
    }
    Ok((mux, children))
}

pub fn kill_all(children: &Children) {
    for c in children.lock().unwrap().iter_mut().flatten() {
        let _ = c.kill();
    }
}
