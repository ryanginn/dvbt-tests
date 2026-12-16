//! MPEG-TS / DVB SI helpers: CRC32, section packetising, PAT, SDT, NIT, TDT/TOT.

use crate::dvbt::params::Params;

pub const PID_PAT: u16 = 0x0000;
pub const PID_NIT: u16 = 0x0010;
pub const PID_SDT: u16 = 0x0011;
pub const PID_EIT: u16 = 0x0012;
pub const PID_TDT: u16 = 0x0014;
pub const PID_NULL: u16 = 0x1fff;

pub fn crc32_mpeg(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &b in data {
        crc ^= (b as u32) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 { (crc << 1) ^ 0x04c1_1db7 } else { crc << 1 };
        }
    }
    crc
}

pub fn null_packet() -> [u8; 188] {
    let mut p = [0xffu8; 188];
    p[0] = 0x47;
    p[1] = 0x1f;
    p[2] = 0xff;
    p[3] = 0x10;
    p
}

pub fn pid_of(p: &[u8; 188]) -> u16 {
    (((p[1] & 0x1f) as u16) << 8) | p[2] as u16
}

/// Splits a section into TS packets for `pid`, advancing the continuity counter.
pub fn packetize(pid: u16, section: &[u8], cc: &mut u8) -> Vec<[u8; 188]> {
    let mut out = Vec::new();
    let mut data = Vec::with_capacity(section.len() + 1);
    data.push(0u8); // pointer_field
    data.extend_from_slice(section);
    let mut first = true;
    for chunk in data.chunks(184) {
        let mut p = [0xffu8; 188];
        p[0] = 0x47;
        p[1] = ((pid >> 8) as u8 & 0x1f) | if first { 0x40 } else { 0 };
        p[2] = pid as u8;
        p[3] = 0x10 | (*cc & 0x0f);
        *cc = (*cc + 1) & 0x0f;
        p[4..4 + chunk.len()].copy_from_slice(chunk);
        out.push(p);
        first = false;
    }
    out
}

/// Wraps a long-form section body (bytes after section_length) with header + CRC.
/// `dvb` sets the bit after section_syntax_indicator (reserved_future_use = 1 in DVB SI;
/// '0' in MPEG PSI such as the PAT). The CRC is computed over the final header.
fn long_section(table_id: u8, ext: u16, version: u8, body: &[u8], dvb: bool) -> Vec<u8> {
    let len = 5 + body.len() + 4;
    let mut s = vec![
        table_id,
        if dvb { 0xf0 } else { 0xb0 } | ((len >> 8) as u8 & 0x0f),
        len as u8,
        (ext >> 8) as u8,
        ext as u8,
        0xc1 | ((version & 0x1f) << 1),
        0,
        0,
    ];
    s.extend_from_slice(body);
    let crc = crc32_mpeg(&s);
    s.extend_from_slice(&crc.to_be_bytes());
    s
}

fn descriptor(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut d = vec![tag, body.len() as u8];
    d.extend_from_slice(body);
    d
}

/// DVB text: plain ASCII/Latin (prefix 0x15 = UTF-8 if non-ASCII present).
fn dvb_text(s: &str) -> Vec<u8> {
    if s.is_ascii() {
        s.as_bytes().to_vec()
    } else {
        let mut v = vec![0x15];
        v.extend_from_slice(s.as_bytes());
        v
    }
}

#[derive(Clone, Debug)]
pub struct ServiceInfo {
    pub service_id: u16,
    pub pmt_pid: u16,
    pub service_type: u8,
    pub name: String,
    pub provider: String,
    pub lcn: u16,
    pub visible: bool,
    /// guide (EIT schedule and present/following) is sent for this service
    pub eit: bool,
}

#[derive(Clone)]
pub struct MuxInfo {
    pub tsid: u16,
    pub onid: u16,
    pub network_id: u16,
    pub network_name: String,
    pub frequency_hz: u64,
    pub services: Vec<ServiceInfo>,
    pub params: Params,
    /// private_data_specifier for the LCN descriptor (None: no LCN descriptor)
    pub lcn_pds: Option<u32>,
    /// version_number of PAT/SDT/NIT, bumped whenever the line-up changes
    pub version: u8,
    /// the network's other multiplexes (listed in the NIT)
    pub others: Vec<OtherTs>,
}

/// Another transport stream of the network, for the NIT.
#[derive(Clone, Debug, PartialEq)]
pub struct OtherTs {
    pub tsid: u16,
    pub onid: u16,
    /// only multiplexes of the same network are listed in the NIT
    pub network_id: u16,
    pub frequency_hz: u64,
    /// (service_id, service_type, lcn, visible)
    pub services: Vec<(u16, u8, u16, bool)>,
}

pub fn pat(m: &MuxInfo) -> Vec<u8> {
    let mut b = vec![0, 0, 0xe0 | (PID_NIT >> 8) as u8, PID_NIT as u8];
    for s in &m.services {
        b.extend_from_slice(&s.service_id.to_be_bytes());
        b.push(0xe0 | (s.pmt_pid >> 8) as u8);
        b.push(s.pmt_pid as u8);
    }
    long_section(0x00, m.tsid, m.version, &b, false)
}

pub fn sdt(m: &MuxInfo) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&m.onid.to_be_bytes());
    b.push(0xff);
    for s in &m.services {
        let mut sd = vec![s.service_type];
        let prov = dvb_text(&s.provider);
        let name = dvb_text(&s.name);
        sd.push(prov.len() as u8);
        sd.extend_from_slice(&prov);
        sd.push(name.len() as u8);
        sd.extend_from_slice(&name);
        let desc = descriptor(0x48, &sd);
        b.extend_from_slice(&s.service_id.to_be_bytes());
        b.push(if s.eit { 0xff } else { 0xfc }); // EIT_schedule_flag, EIT_present_following_flag
        let running_free_ca = (4u16 << 13) | (desc.len() as u16 & 0x0fff);
        b.extend_from_slice(&running_free_ca.to_be_bytes());
        b.extend_from_slice(&desc);
    }
    long_section(0x42, m.tsid, m.version, &b, true)
}

pub fn nit(m: &MuxInfo) -> Vec<u8> {
    let mut b = Vec::new();
    let nd = descriptor(0x40, &dvb_text(&m.network_name));
    b.extend_from_slice(&(0xf000u16 | nd.len() as u16).to_be_bytes());
    b.extend_from_slice(&nd);
    // transport stream loop: this multiplex, then the network's others
    let own = OtherTs {
        tsid: m.tsid,
        onid: m.onid,
        network_id: m.network_id,
        frequency_hz: m.frequency_hz,
        services: m.services.iter().map(|s| (s.service_id, s.service_type, s.lcn, s.visible)).collect(),
    };
    let mut ts = Vec::new();
    for o in std::iter::once(&own).chain(m.others.iter().filter(|o| o.network_id == m.network_id)) {
        let td = nit_ts_descriptors(m, o);
        ts.extend_from_slice(&o.tsid.to_be_bytes());
        ts.extend_from_slice(&o.onid.to_be_bytes());
        ts.extend_from_slice(&(0xf000u16 | td.len() as u16).to_be_bytes());
        ts.extend_from_slice(&td);
    }
    b.extend_from_slice(&(0xf000u16 | ts.len() as u16).to_be_bytes());
    b.extend_from_slice(&ts);
    long_section(0x40, m.network_id, m.version, &b, true)
}

/// Service list, terrestrial delivery and channel number descriptors of one multiplex.
fn nit_ts_descriptors(m: &MuxInfo, o: &OtherTs) -> Vec<u8> {
    let p = &m.params;
    let mut td = Vec::new();
    // service_list_descriptor
    let mut sl = Vec::new();
    for (sid, st, _, _) in &o.services {
        sl.extend_from_slice(&sid.to_be_bytes());
        sl.push(*st);
    }
    td.extend(descriptor(0x41, &sl));
    if let Some(c) = &p.cable {
        // cable_delivery_system_descriptor: frequency (BCD, 100 Hz units), FEC outer = RS,
        // modulation, symbol rate (BCD, 100 sym/s units), no inner FEC
        let mut d = Vec::new();
        d.extend_from_slice(&(bcd_n(o.frequency_hz / 100, 8) as u32).to_be_bytes());
        d.extend_from_slice(&[0xff, 0xf2]);
        d.push(match c.qam {
            16 => 1,
            32 => 2,
            64 => 3,
            128 => 4,
            _ => 5,
        });
        let sr = bcd_n((c.symbol_rate / 100.0).round() as u64, 7) as u32;
        d.extend_from_slice(&((sr << 4) | 0xf).to_be_bytes());
        td.extend(descriptor(0x44, &d));
    } else {
        // terrestrial_delivery_system_descriptor
        let mut t = Vec::new();
        t.extend_from_slice(&((o.frequency_hz / 10) as u32).to_be_bytes());
        let bw = match p.bandwidth.mhz() {
            8 => 0,
            7 => 1,
            _ => 2,
        };
        t.push((bw << 5) | 0b1_1_1_11); // priority HP, no time slicing, no MPE-FEC, reserved
        t.push((p.constellation.tps() << 6) | (0 << 3) | p.code_rate.tps());
        let tm = if p.mode == crate::dvbt::params::Mode::K8 { 1 } else { 0 };
        t.push((0 << 5) | (p.guard.tps() << 3) | (tm << 1));
        t.extend_from_slice(&[0xff; 4]);
        td.extend(descriptor(0x5a, &t));
    }
    // private_data_specifier + logical_channel_descriptor (0x83; same layout for EACEM, DTG, NorDig v1)
    if let Some(pds) = m.lcn_pds {
        td.extend(descriptor(0x5f, &pds.to_be_bytes()));
        let mut lcn = Vec::new();
        for (sid, _, n, visible) in &o.services {
            lcn.extend_from_slice(&sid.to_be_bytes());
            let visible = if *visible { 0x8000 } else { 0 };
            lcn.extend_from_slice(&(visible | 0x7c00u16 | (n & 0x03ff)).to_be_bytes());
        }
        td.extend(descriptor(0x83, &lcn));
    }
    td
}

/// `n` decimal digits of `x` as BCD (most significant first).
fn bcd_n(x: u64, n: u32) -> u64 {
    (0..n).rev().fold(0u64, |v, i| (v << 4) | (x / 10u64.pow(i)) % 10)
}

fn bcd(x: u32) -> u8 {
    (((x / 10) << 4) | (x % 10)) as u8
}

/// MJD + BCD UTC time (5 bytes).
pub fn dvb_time(unix: u64) -> [u8; 5] {
    let days = unix / 86400;
    let secs = unix % 86400;
    let mjd = (40587 + days) as u16;
    let [a, b] = mjd.to_be_bytes();
    [a, b, bcd((secs / 3600) as u32), bcd(((secs / 60) % 60) as u32), bcd((secs % 60) as u32)]
}

pub fn tdt(unix: u64) -> Vec<u8> {
    let mut s = vec![0x70, 0x70, 0x05];
    s.extend_from_slice(&dvb_time(unix));
    s
}

/// Unix time of 01:00 UTC on the last Sunday of `month` (EU summer time changes).
fn last_sunday_1am(year: i64, month: u32) -> u64 {
    // days since 1970-01-01 of the last day of the month (Howard Hinnant's days_from_civil)
    let days_from_civil = |y: i64, m: u32, d: u32| -> i64 {
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let mp = (m as i64 + 9) % 12;
        let doy = (153 * mp + 2) / 5 + d as i64 - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146097 + doe - 719468
    };
    let last = days_from_civil(year, month, 31); // March and October have 31 days
    let weekday = (last + 4).rem_euclid(7); // 0 = Sunday
    ((last - weekday) * 86400 + 3600) as u64
}

/// Country for the local time of a network, from its original_network_id (Ireland, UK).
/// Both use GMT in winter and GMT+1 in summer.
pub fn tot_country(onid: u16) -> Option<&'static [u8; 3]> {
    match onid {
        0x2174 => Some(b"IRL"),
        0x233a => Some(b"GBR"),
        _ => None,
    }
}

/// Time Offset Table: UTC now plus the local time offset (GMT/IST/BST) and the next change.
pub fn tot(unix: u64, country: &[u8; 3]) -> Vec<u8> {
    let year = 1970 + (unix as f64 / 31_556_952.0) as i64;
    let mut changes: Vec<u64> = (year - 1..=year + 1).flat_map(|y| [last_sunday_1am(y, 3), last_sunday_1am(y, 10)]).collect();
    changes.sort();
    let next = *changes.iter().find(|&&c| c > unix).unwrap_or(&unix);
    let summer = |t: u64| {
        let y = 1970 + (t as f64 / 31_556_952.0) as i64;
        // check the year from the change dates around t
        (y - 1..=y + 1).any(|y| t >= last_sunday_1am(y, 3) && t < last_sunday_1am(y, 10))
    };
    let off = |s: bool| if s { [0x01, 0x00] } else { [0x00, 0x00] };
    let mut d = country.to_vec();
    d.push(0x02); // region 0, reserved, polarity + (east of Greenwich)
    d.extend_from_slice(&off(summer(unix)));
    d.extend_from_slice(&dvb_time(next));
    d.extend_from_slice(&off(summer(next)));
    let desc = descriptor(0x58, &d);
    let mut s = vec![0x73, 0x70, 0];
    s.extend_from_slice(&dvb_time(unix));
    s.extend_from_slice(&(0xf000u16 | desc.len() as u16).to_be_bytes());
    s.extend_from_slice(&desc);
    let len = s.len() - 3 + 4;
    s[1] = 0x70 | (len >> 8) as u8;
    s[2] = len as u8;
    let crc = crc32_mpeg(&s);
    s.extend_from_slice(&crc.to_be_bytes());
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crc_known() {
        // CRC of a section including its CRC is 0
        let s = long_section(0x00, 1, 0, &[0, 1, 0xe1, 0x00], false);
        assert_eq!(crc32_mpeg(&s), 0);
    }

    #[test]
    fn all_tables_have_valid_crc_and_dvb_header_bits() {
        let m = MuxInfo {
            tsid: 1,
            onid: 0xff01,
            network_id: 0xff01,
            network_name: "Net".into(),
            frequency_hz: 506_000_000,
            services: vec![ServiceInfo { service_id: 0x101, pmt_pid: 0x1000, service_type: 0x16, name: "Café TV".into(), provider: "P".into(), lcn: 1, visible: true, eit: true }],
            lcn_pds: Some(0x28),
            params: Params::default(),
            version: 3,
            others: vec![OtherTs { tsid: 2, onid: 0x2174, network_id: 0xff01, frequency_hz: 514_000_000, services: vec![(0x105, 0x19, 5, true)] }],
        };
        for (sec, b1) in [(pat(&m), 0xb0), (sdt(&m), 0xf0), (nit(&m), 0xf0)] {
            assert_eq!(crc32_mpeg(&sec), 0, "table 0x{:02x}", sec[0]);
            assert_eq!(sec[1] & 0xf0, b1, "table 0x{:02x}", sec[0]);
            assert_eq!((sec[5] >> 1) & 0x1f, 3, "version");
            assert_eq!(((sec[1] as usize & 0x0f) << 8) + sec[2] as usize + 3, sec.len());
        }
        // the NIT lists both multiplexes, each with its frequency and channel numbers
        let n = nit(&m);
        let has = |pat: &[u8]| n.windows(pat.len()).any(|w| w == pat);
        assert!(has(&(506_000_000u32 / 10).to_be_bytes()) && has(&(514_000_000u32 / 10).to_be_bytes()));
        assert!(has(&[0x01, 0x05, 0xfc, 0x05])); // service 0x105 -> LCN 5, visible
        // a multiplex of another network is not listed
        let mut m2 = m.clone();
        m2.others[0].network_id = 0x3002;
        let n2 = nit(&m2);
        assert!(!n2.windows(4).any(|w| w == (514_000_000u32 / 10).to_be_bytes()));
        assert_eq!(crc32_mpeg(&n2), 0);
        // DVB-C: cable delivery descriptor instead of the terrestrial one
        let mut mc = m.clone();
        mc.params.cable = Some(crate::dvbt::params::Cable { qam: 256, symbol_rate: 6_952_000.0, l: 2, m: 1 });
        let nc = nit(&mc);
        assert_eq!(crc32_mpeg(&nc), 0);
        let want = [0x44, 11, 0x05, 0x06, 0x00, 0x00, 0xff, 0xf2, 0x05, 0x00, 0x69, 0x52, 0x0f];
        assert!(nc.windows(13).any(|w| w == want), "{nc:02x?}");
        assert!(!nc.windows(1).any(|w| w[0] == 0x5a) || !nc.windows(2).any(|w| w == [0x5a, 11]));
    }
    #[test]
    fn mjd() {
        // 1993-10-13 12:45:00 -> MJD 0xC079, 0x124500 (EN 300 468 example)
        let t = dvb_time(750_516_300);
        assert_eq!(t, [0xc0, 0x79, 0x12, 0x45, 0x00]);
    }

    #[test]
    fn tot_summer_time() {
        // 2026-03-29 01:00 UTC: clocks go forward; 2026-10-25 01:00 UTC: back
        assert_eq!(last_sunday_1am(2026, 3), 1774746000);
        assert_eq!(last_sunday_1am(2026, 10), 1792890000);
        let winter = tot(1765900000, b"IRL"); // Dec 2025
        assert_eq!(crc32_mpeg(&winter), 0);
        assert_eq!(&winter[12..15], b"IRL");
        assert_eq!(&winter[16..18], &[0, 0]); // GMT now
        assert_eq!(&winter[23..25], &[1, 0]); // IST after the change
        let summer = tot(1780000000, b"IRL"); // May 2026
        assert_eq!(&summer[16..18], &[1, 0]);
        assert_eq!(&summer[18..23], &dvb_time(1792890000));
    }
}
