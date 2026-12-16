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
    opts: InputOpts,
    /// service type learned from the PMT
    learned_type: Option<u8>,
    /// teletext carousel, its continuity counter and next send time
    teletext: Option<(super::teletext::Carousel, u8, f64)>,
    /// MHEG object carousel being sent
    oc: Option<OcState>,
    /// last PCR sent for this channel: (output time, PCR in 27 MHz units)
    last_pcr: Option<(f64, u64)>,
}

/// Where a new build of a carousel is left for the remux, which switches to it at the end of
/// the cycle it is sending (so sections are never cut).
pub type CarouselSlot = Arc<Mutex<Option<super::carousel::Carousel>>>;

struct OcState {
    pid: u16,
    carousel_id: u32,
    car: Option<super::carousel::Carousel>,
    slot: CarouselSlot,
    /// bits per second
    rate: f64,
    pos: usize,
    cc: u8,
    next: f64,
}


/// How the remux treats one channel's stream.
#[derive(Clone, Debug, Default)]
pub struct InputOpts {
    pub pmt_pid: u16,
    /// video is passed through: learn the real codec from the encoder's PMT (HD flag for the type)
    pub snoop_type: Option<bool>,
    /// insert teletext from this folder of .tti files, on this PID
    /// (folder, PID, name shown in the header row)
    pub teletext: Option<(std::path::PathBuf, u16, String)>,
    /// source arrives in bursts (HLS segments): buffer more before starting and allow a deeper queue
    pub bursty: bool,
    /// the source's guide is passed through
    pub epg: bool,
}

/// Teletext packets per second per channel (3 lines each: 150 lines/s, ~75 kbit/s).
pub const TELETEXT_PPS: f64 = 50.0;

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
    /// guide pass-through
    eit: Option<super::epg::EitOut>,
}

impl Remux {
    pub fn new(info: MuxInfo, rate: f64) -> Self {
        let si = vec![
            SiItem { period: 0.1, next: 0.0, pid: si::PID_PAT, cc: 0, kind: 0 },
            SiItem { period: 0.5, next: 0.01, pid: si::PID_SDT, cc: 0, kind: 1 },
            SiItem { period: 0.5, next: 0.02, pid: si::PID_NIT, cc: 0, kind: 2 },
            // TDT and TOT share PID 0x14 (and so its continuity counter)
            SiItem { period: 5.0, next: 0.03, pid: si::PID_TDT, cc: 0, kind: 3 },
        ];
        Remux { info, inputs: Vec::new(), si, pending: VecDeque::new(), rate, n: 0, prebuffer: 0.8, stats_nulls: 0, log: true, eit: None }
    }

    /// Sends the guide from `store` for channels with pass-through EPG.
    pub fn set_epg(&mut self, store: super::epg::EpgStore) {
        self.eit = Some(super::epg::EitOut::new(store));
    }

    pub fn add_input(&mut self, sid: u16, name: &str, q: SharedQueue, rate_bps: f64, opts: InputOpts) {
        let teletext = opts.teletext.as_ref().map(|(dir, _, label)| (super::teletext::Carousel::new(dir, label), 0u8, 0.0));
        self.inputs.push(InputState {
            sid,
            q,
            rate: rate_bps,
            anchor: None,
            generation: u32::MAX,
            name: name.to_string(),
            opts,
            learned_type: None,
            teletext,
            oc: None,
            last_pcr: None,
        });
    }

    /// Starts, replaces or removes a channel's MHEG object carousel.
    /// The carousel itself arrives through `slot` (and later builds replace it the same way).
    pub fn set_carousel(&mut self, sid: u16, oc: Option<(u16, u32, CarouselSlot, f64)>) {
        if let Some(inp) = self.inputs.iter_mut().find(|i| i.sid == sid) {
            let cc = inp.oc.as_ref().map(|o| o.cc).unwrap_or(0);
            // keep sending the old build until the new one is ready
            let old = inp.oc.take().and_then(|o| o.car);
            inp.oc = oc.map(|(pid, carousel_id, slot, rate)| OcState { pid, carousel_id, car: old, slot, rate, pos: 0, cc, next: 0.0 });
        }
    }

    /// Version number of the current PAT/SDT/NIT.
    pub fn version(&self) -> u8 {
        self.info.version
    }

    pub fn remove_input(&mut self, sid: u16) {
        self.inputs.retain(|i| i.sid != sid);
    }

    /// Replace the line-up tables (PAT/SDT/NIT) with a new version and send them straight away.
    pub fn set_info(&mut self, mut info: MuxInfo) {
        for inp in self.inputs.iter_mut() {
            if let Some(s) = info.services.iter_mut().find(|s| s.service_id == inp.sid) {
                inp.name = s.name.clone();
                if let Some(t) = inp.learned_type {
                    s.service_type = t;
                }
            }
        }
        info.version = (self.info.version + 1) % 32;
        self.info = info;
        self.resend_tables();
    }

    fn resend_tables(&mut self) {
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
                let pid = self.si[i].pid;
                let pk = si::packetize(pid, &si::tdt(now), &mut self.si[i].cc);
                self.pending.extend(pk);
                // the local time offset, so guide times show in Irish/UK time
                if let Some(c) = si::tot_country(self.info.onid) {
                    let pk = si::packetize(pid, &si::tot(now, c), &mut self.si[i].cc);
                    self.pending.extend(pk);
                }
                return;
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
        // the guide of channels that pass it through
        if let Some(eit) = self.eit.as_mut() {
            let sids: Vec<u16> = self.inputs.iter().filter(|i| i.opts.epg && i.anchor.is_some()).map(|i| i.sid).collect();
            eit.rate = sids.len() as f64 * super::epg::EPG_KBPS * 1000.0 * 0.8;
            let pk = eit.due(t, &sids, self.info.tsid, self.info.onid);
            self.pending.extend(pk);
        }
        // teletext for channels that are on air, timed from the channel's own clock
        for inp in self.inputs.iter_mut() {
            let (Some((pcr_t, pcr)), Some(tt_pid)) = (inp.last_pcr, inp.opts.teletext.as_ref().map(|x| x.1)) else { continue };
            let Some((car, cc, next)) = inp.teletext.as_mut() else { continue };
            if *next > t || inp.anchor.is_none() {
                continue;
            }
            let from = if *next == 0.0 || t - *next > 1.0 { t } else { *next };
            *next = from + 1.0 / TELETEXT_PPS;
            let pts = (pcr as f64 / 300.0 + (t - pcr_t + 0.2) * 90_000.0) as u64;
            let pes = car.pes(pts);
            let mut pk = [0u8; 188];
            pk[0] = 0x47;
            pk[1] = 0x40 | (tt_pid >> 8) as u8;
            pk[2] = tt_pid as u8;
            pk[3] = 0x10 | *cc;
            *cc = (*cc + 1) & 0x0f;
            pk[4..].copy_from_slice(&pes);
            self.pending.push_back(pk);
        }
        // object carousels: a steady trickle per channel
        for inp in self.inputs.iter_mut() {
            if inp.anchor.is_none() {
                continue;
            }
            let Some(oc) = inp.oc.as_mut() else { continue };
            if oc.next > t {
                continue;
            }
            if oc.pos == 0 || oc.car.is_none() {
                if let Some(c) = oc.slot.lock().unwrap().take() {
                    oc.car = Some(c);
                    oc.pos = 0;
                }
            }
            let Some(car) = oc.car.as_ref().filter(|c| !c.packets.is_empty()) else { continue };
            let from = if oc.next == 0.0 || t - oc.next > 1.0 { t } else { oc.next };
            oc.next = from + 1504.0 / oc.rate;
            let mut pk = car.packets[oc.pos % car.packets.len()];
            oc.pos = (oc.pos + 1) % car.packets.len();
            pk[3] = (pk[3] & 0xf0) | oc.cc;
            oc.cc = (oc.cc + 1) & 0x0f;
            self.pending.push_back(pk);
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
            let (prebuffer, max_queue) = if inp.opts.bursty { (4.0, 20.0) } else { (self.prebuffer, 4.0) };
            match inp.anchor {
                None => {
                    if let Some(front) = g.q.front() {
                        let span = (g.last_idx - front.idx) as f64 * pkt_t;
                        if span >= prebuffer {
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
                        if buffered > max_queue {
                            if self.log {
                                crate::logln!("[mux] {}: input running fast ({buffered:.1}s queued), resyncing", inp.name);
                            }
                            while let Some(f) = g.q.front() {
                                if (g.last_idx - f.idx) as f64 * pkt_t > prebuffer {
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
            let inp = &mut self.inputs[i];
            let mut g = inp.q.lock().unwrap();
            let mut pk = g.q.pop_front().unwrap().data;
            drop(g);
            let is_pmt = si::pid_of(&pk) == inp.opts.pmt_pid && pk[1] & 0x40 != 0;
            if let Some(pcr) = restamp_pcr(&mut pk, t - due) {
                inp.last_pcr = Some((t, pcr));
            }
            if is_pmt {
                if let (Some((_, tt_pid, _)), Some((car, _, _))) = (&inp.opts.teletext, &inp.teletext) {
                    let (m, p) = car.first_page;
                    add_es_to_pmt(&mut pk, 0x06, *tt_pid, &super::teletext::descriptor(m, p));
                }
                if let Some(oc) = &inp.oc {
                    add_es_to_pmt(&mut pk, 0x0b, oc.pid, &super::carousel::pmt_descriptors(oc.carousel_id));
                }
                if let Some(hd) = inp.opts.snoop_type {
                    if let Some(st) = service_type_from_pmt(&pk, hd) {
                        self.learn_type(i, st);
                    }
                }
            }
            return pk;
        }
        self.stats_nulls += 1;
        si::null_packet()
    }
}

impl Remux {
    fn learn_type(&mut self, i: usize, t: u8) {
        let inp = &mut self.inputs[i];
        if inp.learned_type == Some(t) {
            return;
        }
        inp.learned_type = Some(t);
        let sid = inp.sid;
        let name = inp.name.clone();
        if let Some(s) = self.info.services.iter_mut().find(|s| s.service_id == sid) {
            if s.service_type != t {
                s.service_type = t;
                self.info.version = (self.info.version + 1) % 32;
                self.resend_tables();
            }
        }
        if self.log {
            crate::logln!("[mux] {name}: source video is {}", service_type_name(t));
        }
    }
}

pub fn service_type_name(t: u8) -> &'static str {
    match t {
        0x01 => "MPEG-2 SD",
        0x11 => "MPEG-2 HD",
        0x16 => "H.264 SD",
        0x19 => "H.264 HD",
        0x1f => "HEVC",
        0x02 => "audio only",
        _ => "other",
    }
}

/// DVB service type for the video codec found in a single-packet PMT.
fn service_type_from_pmt(p: &[u8; 188], hd: bool) -> Option<u8> {
    let mut off = 4;
    if p[3] & 0x20 != 0 {
        off += 1 + p[4] as usize;
    }
    off += 1 + *p.get(off)? as usize; // pointer field
    let sec = p.get(off..)?;
    if sec.len() < 12 || sec[0] != 0x02 {
        return None;
    }
    let len = (((sec[1] & 0x0f) as usize) << 8 | sec[2] as usize) + 3;
    let end = len.checked_sub(4)?.min(sec.len());
    let mut i = 12 + (((sec[10] & 0x0f) as usize) << 8 | sec[11] as usize);
    let mut audio = false;
    while i + 5 <= end {
        let st = sec[i];
        let es_len = ((sec[i + 3] & 0x0f) as usize) << 8 | sec[i + 4] as usize;
        match st {
            0x01 | 0x02 => return Some(if hd { 0x11 } else { 0x01 }),
            0x1b => return Some(if hd { 0x19 } else { 0x16 }),
            0x24 => return Some(0x1f),
            0x03 | 0x04 | 0x0f | 0x11 | 0x06 | 0x81 => audio = true,
            _ => {}
        }
        i += 5 + es_len;
    }
    audio.then_some(0x02)
}

/// Adds an elementary stream (with one descriptor) to a single-packet PMT and fixes its CRC.
fn add_es_to_pmt(p: &mut [u8; 188], stream_type: u8, pid: u16, desc: &[u8]) {
    let mut off = 4;
    if p[3] & 0x20 != 0 {
        off += 1 + p[4] as usize;
    }
    if off >= 188 {
        return;
    }
    off += 1 + p[off] as usize; // pointer field
    if off + 12 > 188 || p[off] != 0x02 {
        return;
    }
    let len = ((p[off + 1] & 0x0f) as usize) << 8 | p[off + 2] as usize;
    let end = off + 3 + len; // one past the CRC
    let add = 5 + desc.len();
    if end > 188 || end + add > 188 || len < 13 {
        return;
    }
    // already there?
    let mut i = off + 12 + ((((p[off + 10] & 0x0f) as usize) << 8) | p[off + 11] as usize);
    while i + 5 <= end - 4 {
        if ((p[i + 1] & 0x1f) as u16) << 8 | p[i + 2] as u16 == pid {
            return;
        }
        i += 5 + ((((p[i + 3] & 0x0f) as usize) << 8) | p[i + 4] as usize);
    }
    let ins = end - 4;
    let mut entry = vec![stream_type, 0xe0 | (pid >> 8) as u8, pid as u8, 0xf0, desc.len() as u8];
    entry.extend_from_slice(desc);
    let tail: Vec<u8> = p[ins..188 - add].to_vec();
    p[ins..ins + add].copy_from_slice(&entry);
    p[ins + add..].copy_from_slice(&tail);
    let new_len = len + add;
    p[off + 1] = (p[off + 1] & 0xf0) | (new_len >> 8) as u8;
    p[off + 2] = new_len as u8;
    let crc_at = off + 3 + new_len - 4;
    let crc = si::crc32_mpeg(&p[off..crc_at]);
    p[crc_at..crc_at + 4].copy_from_slice(&crc.to_be_bytes());
    // anything after the section is stuffing
    for b in p[crc_at + 4..].iter_mut() {
        *b = 0xff;
    }
}

/// Adds `delay` seconds to the PCR in the adaptation field, if present; returns the new PCR.
fn restamp_pcr(p: &mut [u8; 188], delay: f64) -> Option<u64> {
    let afc = (p[3] >> 4) & 3;
    if afc & 2 == 0 || p[4] < 7 || p[5] & 0x10 == 0 {
        return None;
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
    Some(pcr)
}
