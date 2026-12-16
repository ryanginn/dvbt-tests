//! Programme guide (EIT) pass-through.
//!
//! For a channel whose source is a live transport stream over HTTP (e.g. TVHeadend), dvbt-tx
//! fetches the stream itself and hands the bytes to ffmpeg on its stdin. On the way through it
//! reads the source's EIT (PID 0x12): the present/following and schedule sections of the
//! source's service are kept in an [`EpgStore`], and the remux sends them on, with the service,
//! transport stream and network ids changed to ours. ffmpeg drops EIT, so this is the only way
//! the guide survives.

use super::si;
use anyhow::{Context, Result};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// EIT sections of one of our channels, as they came from its source.
#[derive(Default)]
pub struct ServiceEpg {
    /// (table_id, section_number) -> section (ids still the source's)
    pub sections: BTreeMap<(u8, u8), Vec<u8>>,
    /// changes when sections are added or replaced
    pub serial: u64,
}

/// Guide data per channel (our service id).
pub type EpgStore = Arc<Mutex<HashMap<u16, ServiceEpg>>>;

/// Gathers the sections of one PID from TS packets.
#[derive(Default)]
struct SectionReader {
    buf: Vec<u8>,
    active: bool,
    cc: Option<u8>,
}

impl SectionReader {
    /// Complete sections that end in this packet.
    fn push(&mut self, p: &[u8; 188]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let afc = (p[3] >> 4) & 3;
        if afc & 1 == 0 {
            return out;
        }
        let cc = p[3] & 0x0f;
        if let Some(prev) = self.cc {
            if cc == prev {
                return out; // duplicate
            }
            if cc != (prev + 1) & 0x0f {
                self.buf.clear();
                self.active = false;
            }
        }
        self.cc = Some(cc);
        let mut off = 4;
        if afc & 2 != 0 {
            off += 1 + p[4] as usize;
        }
        if off >= 188 {
            return out;
        }
        let pusi = p[1] & 0x40 != 0;
        let payload = &p[off..];
        if pusi {
            let ptr = payload[0] as usize;
            if self.active && 1 + ptr <= payload.len() {
                self.buf.extend_from_slice(&payload[1..1 + ptr]);
                self.drain(&mut out);
            }
            self.buf.clear();
            self.active = true;
            if 1 + ptr < payload.len() {
                self.buf.extend_from_slice(&payload[1 + ptr..]);
            }
        } else if self.active {
            self.buf.extend_from_slice(payload);
        }
        self.drain(&mut out);
        out
    }

    fn drain(&mut self, out: &mut Vec<Vec<u8>>) {
        loop {
            if self.buf.len() < 3 || self.buf[0] == 0xff {
                if self.buf.first() == Some(&0xff) {
                    self.buf.clear();
                    self.active = false;
                }
                return;
            }
            let len = (((self.buf[1] & 0x0f) as usize) << 8 | self.buf[2] as usize) + 3;
            if self.buf.len() < len {
                return;
            }
            let sec: Vec<u8> = self.buf.drain(..len).collect();
            if len >= 16 && si::crc32_mpeg(&sec) == 0 {
                out.push(sec);
            }
        }
    }
}

/// Reads a source's PAT and EIT and keeps the guide of its (first) service.
pub struct EitReader {
    name: String,
    sid: u16,
    store: EpgStore,
    pat: SectionReader,
    eit: SectionReader,
    source_sid: Option<u16>,
    /// (table_id) -> version, to drop a table's old sections when it changes
    versions: HashMap<u8, u8>,
    told: bool,
}

impl EitReader {
    pub fn new(name: &str, sid: u16, store: EpgStore) -> Self {
        EitReader { name: name.to_string(), sid, store, pat: Default::default(), eit: Default::default(), source_sid: None, versions: HashMap::new(), told: false }
    }

    pub fn packet(&mut self, p: &[u8; 188]) {
        match si::pid_of(p) {
            0x0000 => {
                for sec in self.pat.push(p) {
                    if sec[0] != 0x00 {
                        continue;
                    }
                    // first programme that isn't the NIT
                    let end = sec.len() - 4;
                    let sid = sec[8..end].chunks(4).map(|c| u16::from_be_bytes([c[0], c[1]])).find(|&n| n != 0);
                    if sid.is_some() && sid != self.source_sid {
                        self.source_sid = sid;
                        self.versions.clear();
                    }
                }
            }
            si::PID_EIT => {
                let Some(src) = self.source_sid else { return };
                for sec in self.eit.push(p) {
                    let tid = sec[0];
                    // this transport stream's own tables: present/following and schedule
                    if !(tid == 0x4e || (0x50..=0x5f).contains(&tid)) {
                        continue;
                    }
                    if u16::from_be_bytes([sec[3], sec[4]]) != src {
                        continue;
                    }
                    let version = (sec[5] >> 1) & 0x1f;
                    let num = sec[6];
                    let mut st = self.store.lock().unwrap();
                    let e = st.entry(self.sid).or_default();
                    if self.versions.get(&tid) != Some(&version) {
                        self.versions.insert(tid, version);
                        e.sections.retain(|k, _| k.0 != tid);
                    }
                    if e.sections.get(&(tid, num)) != Some(&sec) {
                        e.sections.insert((tid, num), sec);
                        e.serial += 1;
                    }
                    if !self.told && e.sections.keys().any(|k| k.0 >= 0x50) {
                        self.told = true;
                        let n = e.sections.len();
                        drop(st);
                        crate::logln!("[epg] {}: receiving the programme guide from the source ({n} sections so far)", self.name);
                    }
                }
            }
            _ => {}
        }
    }
}

/// A source's EIT section moved to our ids (service, transport stream, network), new CRC.
pub fn rewrite(sec: &[u8], sid: u16, tsid: u16, onid: u16) -> Vec<u8> {
    let mut s = sec.to_vec();
    s[3..5].copy_from_slice(&sid.to_be_bytes());
    s[8..10].copy_from_slice(&tsid.to_be_bytes());
    s[10..12].copy_from_slice(&onid.to_be_bytes());
    let n = s.len() - 4;
    let crc = si::crc32_mpeg(&s[..n]);
    s[n..].copy_from_slice(&crc.to_be_bytes());
    s
}

/// Fetches `url` and copies it into `sink` (ffmpeg's stdin), reading the guide on the way.
/// Returns when the source ends or fails, ffmpeg stops reading, or `stop` is set.
pub fn tee(url: &str, mut sink: impl Write, reader: &mut EitReader, stop: &AtomicBool) -> Result<()> {
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout_read(Duration::from_secs(20)).user_agent("dvbt-tx").build();
    let resp = agent.get(url).call().with_context(|| format!("opening {url}"))?;
    let mut r = resp.into_reader();
    let mut buf = vec![0u8; 188 * 256];
    let mut have = 0usize;
    while !stop.load(Ordering::Relaxed) {
        let n = r.read(&mut buf[have..]).context("reading the source")?;
        if n == 0 {
            anyhow::bail!("the source ended");
        }
        sink.write_all(&buf[have..have + n]).context("ffmpeg stopped reading")?;
        have += n;
        let mut off = 0;
        while have - off >= 188 {
            if buf[off] != 0x47 {
                off += 1;
                continue;
            }
            let pk: &[u8; 188] = buf[off..off + 188].try_into().unwrap();
            reader.packet(pk);
            off += 188;
        }
        buf.copy_within(off..have, 0);
        have -= off;
    }
    Ok(())
}

/// Sends the guide: every channel's present/following tables every second, and the schedule
/// sections in turn at a steady rate.
pub struct EitOut {
    store: EpgStore,
    cc: u8,
    next_pf: f64,
    next_sched: f64,
    /// schedule sections still to send this round: (our sid, key)
    round: Vec<(u16, (u8, u8))>,
    /// schedule bits per second
    pub rate: f64,
}

/// Guide bitrate reserved per channel with pass-through EPG (kbit/s).
pub const EPG_KBPS: f64 = 30.0;

impl EitOut {
    pub fn new(store: EpgStore) -> Self {
        EitOut { store, cc: 0, next_pf: 0.0, next_sched: 0.0, round: Vec::new(), rate: 0.0 }
    }

    /// Packets due at output time `t` for the channels in `sids`.
    pub fn due(&mut self, t: f64, sids: &[u16], tsid: u16, onid: u16) -> Vec<[u8; 188]> {
        let mut out = Vec::new();
        if sids.is_empty() {
            return out;
        }
        let st = self.store.lock().unwrap();
        if t >= self.next_pf {
            self.next_pf = t + 1.0;
            for &sid in sids {
                let Some(e) = st.get(&sid) else { continue };
                for (_, sec) in e.sections.range((0x4e, 0)..=(0x4e, 0xff)) {
                    out.extend(si::packetize(si::PID_EIT, &rewrite(sec, sid, tsid, onid), &mut self.cc));
                }
            }
        }
        if t >= self.next_sched && self.rate > 0.0 {
            if self.round.is_empty() {
                for &sid in sids {
                    if let Some(e) = st.get(&sid) {
                        self.round.extend(e.sections.range((0x50, 0)..=(0x5f, 0xff)).map(|(k, _)| (sid, *k)));
                    }
                }
                self.round.reverse();
            }
            // the section may have gone (new version) since the round started: skip it
            while let Some((sid, k)) = self.round.pop() {
                if let Some(sec) = st.get(&sid).and_then(|e| e.sections.get(&k)) {
                    out.extend(si::packetize(si::PID_EIT, &rewrite(sec, sid, tsid, onid), &mut self.cc));
                    self.next_sched = t.max(self.next_sched) + (sec.len() as f64 + 8.0) * 8.0 / self.rate;
                    break;
                }
            }
            if self.round.is_empty() && self.next_sched < t {
                self.next_sched = t + 0.5;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eit_section(tid: u8, sid: u16, version: u8, num: u8) -> Vec<u8> {
        let body_len = 11 + 12; // header after length + one event without descriptors... + CRC
        let mut s = vec![tid, 0xf0, 0, 0, 0, 0xc1 | (version << 1), num, 1, 0, 5, 0, 7, 1, tid];
        s[3..5].copy_from_slice(&sid.to_be_bytes());
        // one event: id, start, duration, running/free_ca/desc len
        s.extend_from_slice(&[0, 1, 0xe0, 0x00, 0x12, 0x00, 0x00, 0x01, 0x00, 0x00, 0x80, 0x00]);
        let len = s.len() - 3 + 4;
        s[1] = 0xf0 | (len >> 8) as u8;
        s[2] = len as u8;
        let crc = si::crc32_mpeg(&s);
        s.extend_from_slice(&crc.to_be_bytes());
        let _ = body_len;
        s
    }

    fn feed(r: &mut EitReader, pid: u16, sec: &[u8], cc: &mut u8) {
        for p in si::packetize(pid, sec, cc) {
            r.packet(&p);
        }
    }

    #[test]
    fn reads_and_rewrites_the_guide() {
        let store = EpgStore::default();
        let mut r = EitReader::new("t", 0x101, store.clone());
        let (mut c0, mut c1) = (0, 0);
        // PAT: programme 0 (NIT) then 0x2a
        let mut pat = vec![0x00, 0xb0, 0, 0, 1, 0xc1, 0, 0, 0, 0, 0xe0, 0x10, 0, 0x2a, 0xe1, 0];
        let len = pat.len() - 3 + 4;
        pat[2] = len as u8;
        let crc = si::crc32_mpeg(&pat);
        pat.extend_from_slice(&crc.to_be_bytes());
        // EIT before the PAT is ignored (source service unknown)
        feed(&mut r, 0x12, &eit_section(0x4e, 0x2a, 1, 0), &mut c1);
        assert!(store.lock().unwrap().is_empty());
        feed(&mut r, 0, &pat, &mut c0);
        feed(&mut r, 0x12, &eit_section(0x4e, 0x2a, 1, 0), &mut c1);
        feed(&mut r, 0x12, &eit_section(0x4e, 0x2a, 1, 1), &mut c1);
        feed(&mut r, 0x12, &eit_section(0x50, 0x2a, 3, 0), &mut c1);
        feed(&mut r, 0x12, &eit_section(0x50, 0x99, 3, 8), &mut c1); // another service
        feed(&mut r, 0x12, &eit_section(0x4f, 0x2a, 3, 0), &mut c1); // other TS
        assert_eq!(store.lock().unwrap()[&0x101].sections.len(), 3);
        // new version of p/f replaces both old sections
        feed(&mut r, 0x12, &eit_section(0x4e, 0x2a, 2, 0), &mut c1);
        assert_eq!(store.lock().unwrap()[&0x101].sections.len(), 2);

        let mut out = EitOut::new(store.clone());
        out.rate = 20_000.0;
        let pk = out.due(0.0, &[0x101], 7, 0x2174);
        assert_eq!(pk.len(), 2); // p/f + first schedule section
        let mut rd = SectionReader::default();
        let secs: Vec<Vec<u8>> = pk.iter().flat_map(|p| rd.push(p)).collect();
        // the second section completes when the next packet starts: check the first
        let s = &secs[0];
        assert_eq!(s[0], 0x4e);
        assert_eq!(u16::from_be_bytes([s[3], s[4]]), 0x101);
        assert_eq!(u16::from_be_bytes([s[8], s[9]]), 7);
        assert_eq!(u16::from_be_bytes([s[10], s[11]]), 0x2174);
        assert_eq!(si::crc32_mpeg(s), 0);
    }
}
