//! Constant-bitrate remultiplexer.
//!
//! Each input is a single-programme CBR transport stream (ffmpeg `-muxrate`).
//! A packet's position in its input defines its ideal timing; we place it in the
//! output at that time, restamp its PCR, drop the input's own nulls/SI, add our
//! own PAT/SDT/NIT/TDT and fill the rest with null packets so the output runs at
//! exactly the DVB-T payload rate.

use super::si::{self, MuxInfo};
use std::collections::VecDeque;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

pub struct InPkt {
    pub idx: u64,
    pub generation: u32,
    pub data: [u8; 188],
}

#[derive(Default)]
pub struct InputQueue {
    pub q: VecDeque<InPkt>,
    pub last_idx: u64,
    pub generation: u32,
    pub eof: bool,
}

pub type SharedQueue = Arc<Mutex<InputQueue>>;

/// Reads a TS byte stream into the queue. Returns at EOF.
pub fn read_ts_into<R: Read>(mut r: R, q: &SharedQueue, generation: u32) {
    let mut buf = vec![0u8; 188 * 512];
    let mut have = 0usize;
    let mut idx: u64 = 0;
    loop {
        let n = match r.read(&mut buf[have..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        have += n;
        let mut off = 0;
        let mut batch = Vec::new();
        while have - off >= 188 {
            if buf[off] != 0x47 {
                off += 1; // resync
                continue;
            }
            let pk: [u8; 188] = buf[off..off + 188].try_into().unwrap();
            off += 188;
            let pid = si::pid_of(&pk);
            let keep = !matches!(pid, si::PID_NULL | 0x0000 | 0x0010..=0x0014);
            if keep {
                batch.push(InPkt { idx, generation, data: pk });
            }
            idx += 1;
        }
        buf.copy_within(off..have, 0);
        have -= off;
        let mut g = q.lock().unwrap();
        g.generation = generation;
        g.last_idx = idx;
        g.q.extend(batch);
        // hard cap ~ 60 MB per input
        while g.q.len() > 300_000 {
            g.q.pop_front();
        }
    }
    q.lock().unwrap().eof = true;
}

struct InputState {
    sid: u16,
    q: SharedQueue,
    rate: f64,
    /// output time (s) at which input index 0 is due; None = (re)buffering
    anchor: Option<f64>,
    generation: u32,
    name: String,
}

struct SiItem {
    period: f64,
    next: f64,
    pid: u16,
    cc: u8,
    kind: u8,
}

pub struct Remux {
    info: MuxInfo,
    inputs: Vec<InputState>,
    si: Vec<SiItem>,
    pending: VecDeque<[u8; 188]>,
    rate: f64,
    n: u64,
    prebuffer: f64,
    pub stats_nulls: u64,
    pub log: bool,
}

impl Remux {
    pub fn new(info: MuxInfo, rate: f64) -> Self {
        let si = vec![
            SiItem { period: 0.1, next: 0.0, pid: si::PID_PAT, cc: 0, kind: 0 },
            SiItem { period: 0.5, next: 0.01, pid: si::PID_SDT, cc: 0, kind: 1 },
            SiItem { period: 0.5, next: 0.02, pid: si::PID_NIT, cc: 0, kind: 2 },
            SiItem { period: 5.0, next: 0.03, pid: si::PID_TDT, cc: 0, kind: 3 },
        ];
        Remux { info, inputs: Vec::new(), si, pending: VecDeque::new(), rate, n: 0, prebuffer: 0.8, stats_nulls: 0, log: true }
    }

    pub fn add_input(&mut self, sid: u16, name: &str, q: SharedQueue, rate_bps: f64) {
        self.inputs.push(InputState { sid, q, rate: rate_bps, anchor: None, generation: u32::MAX, name: name.to_string() });
    }

    pub fn remove_input(&mut self, sid: u16) {
        self.inputs.retain(|i| i.sid != sid);
    }

    /// Replace the line-up tables (PAT/SDT/NIT) and send them straight away.
    pub fn set_info(&mut self, info: MuxInfo) {
        for inp in self.inputs.iter_mut() {
            if let Some(s) = info.services.iter().find(|s| s.service_id == inp.sid) {
                inp.name = s.name.clone();
            }
        }
        self.info = info;
        let t = self.t_now();
        for s in self.si.iter_mut() {
            if s.kind < 3 {
                s.next = t;
            }
        }
    }

    /// (name, state, seconds buffered) for every input.
    pub fn channel_status(&self) -> Vec<(String, &'static str, f64)> {
        self.inputs
            .iter()
            .map(|inp| {
                let g = inp.q.lock().unwrap();
                let buffered = g.q.front().map(|f| (g.last_idx - f.idx) as f64 * 1504.0 / inp.rate).unwrap_or(0.0);
                let state = if inp.anchor.is_some() {
                    if g.q.is_empty() { "waiting for data" } else { "on air" }
                } else if g.last_idx == 0 && g.q.is_empty() {
                    "starting encoder"
                } else {
                    "buffering"
                };
                (inp.name.clone(), state, buffered)
            })
            .collect()
    }

    fn t_now(&self) -> f64 {
        self.n as f64 * 1504.0 / self.rate
    }

    fn make_si(&mut self, i: usize) {
        let kind = self.si[i].kind;
        let sec = match kind {
            0 => si::pat(&self.info),
            1 => si::sdt(&self.info),
            2 => si::nit(&self.info),
            _ => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                si::tdt(now)
            }
        };
        let pid = self.si[i].pid;
        let pk = si::packetize(pid, &sec, &mut self.si[i].cc);
        self.pending.extend(pk);
    }

    /// Produce the next output packet.
    pub fn next_packet(&mut self) -> [u8; 188] {
        let t = self.t_now();
        self.n += 1;
        // SI has priority
        for i in 0..self.si.len() {
            if self.si[i].next <= t {
                self.si[i].next = t + self.si[i].period;
                self.make_si(i);
            }
        }
        if let Some(p) = self.pending.pop_front() {
            return p;
        }
        // pick the most overdue input packet
        let mut best: Option<(usize, f64)> = None;
        for (i, inp) in self.inputs.iter_mut().enumerate() {
            let mut g = inp.q.lock().unwrap();
            if g.generation != inp.generation {
                inp.generation = g.generation;
                inp.anchor = None;
            }
            // drop packets from older generations (restarted encoder)
            while g.q.front().map(|p| p.generation != inp.generation).unwrap_or(false) {
                g.q.pop_front();
            }
            let pkt_t = 1504.0 / inp.rate;
            match inp.anchor {
                None => {
                    if let Some(front) = g.q.front() {
                        let span = (g.last_idx - front.idx) as f64 * pkt_t;
                        if span >= self.prebuffer {
                            inp.anchor = Some(t - front.idx as f64 * pkt_t);
                            if self.log {
                                crate::logln!("[mux] {}: started ({:.2}s buffered)", inp.name, span);
                            }
                        }
                    }
                }
                Some(a) => {
                    let due_last = a + g.last_idx as f64 * pkt_t;
                    if g.q.is_empty() && t > due_last + 0.3 && !g.eof {
                        if self.log {
                            crate::logln!("[mux] {}: underrun, rebuffering", inp.name);
                        }
                        inp.anchor = None;
                    } else if let Some(front) = g.q.front() {
                        let buffered = (g.last_idx - front.idx) as f64 * pkt_t;
                        if buffered > 4.0 {
                            if self.log {
                                crate::logln!("[mux] {}: input running fast ({buffered:.1}s queued), resyncing", inp.name);
                            }
                            while let Some(f) = g.q.front() {
                                if (g.last_idx - f.idx) as f64 * pkt_t > self.prebuffer {
                                    g.q.pop_front();
                                } else {
                                    break;
                                }
                            }
                            inp.anchor = g.q.front().map(|f| t - f.idx as f64 * pkt_t);
                        }
                        if let (Some(a), Some(front)) = (inp.anchor, g.q.front()) {
                            let due = a + front.idx as f64 * pkt_t;
                            if due <= t && best.map(|(_, d)| due < d).unwrap_or(true) {
                                best = Some((i, due));
                            }
                        }
                    }
                }
            }
        }
        if let Some((i, due)) = best {
            let inp = &self.inputs[i];
            let mut g = inp.q.lock().unwrap();
            let mut pk = g.q.pop_front().unwrap().data;
            drop(g);
            restamp_pcr(&mut pk, t - due);
            return pk;
        }
        self.stats_nulls += 1;
        si::null_packet()
    }
}

/// Adds `delay` seconds to the PCR in the adaptation field, if present.
fn restamp_pcr(p: &mut [u8; 188], delay: f64) {
    let afc = (p[3] >> 4) & 3;
    if afc & 2 == 0 || p[4] < 7 || p[5] & 0x10 == 0 {
        return;
    }
    let b = &p[6..12];
    let base = ((b[0] as u64) << 25) | ((b[1] as u64) << 17) | ((b[2] as u64) << 9) | ((b[3] as u64) << 1) | ((b[4] as u64) >> 7);
    let ext = (((b[4] & 1) as u64) << 8) | b[5] as u64;
    let modulus = (1u64 << 33) * 300;
    let pcr = (base * 300 + ext + (delay * 27e6).round() as u64) % modulus;
    let base = pcr / 300;
    let ext = pcr % 300;
    p[6] = (base >> 25) as u8;
    p[7] = (base >> 17) as u8;
    p[8] = (base >> 9) as u8;
    p[9] = (base >> 1) as u8;
    p[10] = (((base & 1) as u8) << 7) | 0x7e | ((ext >> 8) as u8 & 1);
    p[11] = ext as u8;
}
