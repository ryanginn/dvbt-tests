//! DVB teletext (EN 300 472) from a folder of .tti page files.
//!
//! TTI is the plain-text page format of wxTED, edit.tf, MRG's VBIT and others:
//! `PN,10000` (page 100 subpage 00), `OL,<row>,<text>`, `FL,<red>,<green>,<yellow>,<cyan>,<index>,<link>`,
//! `CT,<secs>,T` (subpage cycle time). Control codes are written either as ESC (0x1b) followed by
//! code+0x40, or as bytes 0x80..0x9f.
//!
//! Pages are sent in serial magazine mode as a carousel; subpages rotate every cycle time.
//! The folder is re-read when its files change, so pages can be edited while on air.

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

/// Characters available for the channel name in the header row.
pub const HEADER_NAME_LEN: usize = 11;

#[derive(Clone, Debug)]
pub struct Page {
    /// magazine 1..8
    pub mag: u8,
    /// page number within the magazine, 0x00..0xff (BCD-ish, e.g. 0x00 = x00)
    pub page: u8,
    pub subcode: u16,
    /// rows 1..24, each 40 bytes of 7-bit teletext characters/control codes
    pub rows: Vec<(u8, [u8; 40])>,
    /// fastext links (red, green, yellow, cyan, index): (mag, page)
    pub links: Option<[(u8, u8); 6]>,
    pub cycle_secs: u32,
}

impl Page {
    pub fn number(&self) -> u16 {
        (self.mag as u16) << 8 | self.page as u16
    }
}

/// Parses one .tti file (a file can hold several pages / subpages).
pub fn parse_tti(data: &[u8]) -> Vec<Page> {
    let mut pages = Vec::new();
    let mut cur: Option<Page> = None;
    let mut cycle = 8;
    for raw in data.split(|&b| b == b'\n') {
        let line = raw.strip_suffix(b"\r").unwrap_or(raw);
        if line.len() < 3 || line[2] != b',' {
            continue;
        }
        let cmd = &line[..2];
        let arg = &line[3..];
        let text = || String::from_utf8_lossy(arg).trim().to_string();
        match cmd {
            b"PN" => {
                if let Some(p) = cur.take() {
                    pages.push(p);
                }
                // PN,mppss  (hex page number then 2-digit subpage)
                let t = text();
                let (pn, sub) = if t.len() >= 5 { (&t[..3], &t[3..]) } else { (t.as_str(), "00") };
                let num = u16::from_str_radix(pn, 16).unwrap_or(0x100);
                let mag = ((num >> 8) & 0x0f) as u8;
                cur = Some(Page {
                    mag: if (1..=8).contains(&mag) { mag } else { 1 },
                    page: (num & 0xff) as u8,
                    subcode: u16::from_str_radix(sub, 16).unwrap_or(0),
                    rows: Vec::new(),
                    links: None,
                    cycle_secs: cycle,
                });
            }
            b"SC" => {
                if let Some(p) = cur.as_mut() {
                    p.subcode = u16::from_str_radix(&text(), 16).unwrap_or(p.subcode);
                }
            }
            b"CT" => {
                if let Some(n) = text().split(',').next().and_then(|n| n.trim().parse().ok()) {
                    cycle = n;
                    if let Some(p) = cur.as_mut() {
                        p.cycle_secs = n;
                    }
                }
            }
            b"OL" => {
                let Some(p) = cur.as_mut() else { continue };
                let Some(comma) = arg.iter().position(|&b| b == b',') else { continue };
                let Ok(row) = String::from_utf8_lossy(&arg[..comma]).trim().parse::<u8>() else { continue };
                if !(1..=24).contains(&row) {
                    continue; // row 0 is our header; 25+ are not displayable rows
                }
                p.rows.retain(|(r, _)| *r != row);
                p.rows.push((row, decode_row(&arg[comma + 1..])));
            }
            b"FL" => {
                let Some(p) = cur.as_mut() else { continue };
                let mut l = [(0xffu8, 0xffu8); 6];
                for (i, f) in text().split(',').take(6).enumerate() {
                    if let Ok(n) = u16::from_str_radix(f.trim(), 16) {
                        let m = ((n >> 8) & 0x0f) as u8;
                        if (1..=8).contains(&m) {
                            l[i] = (m, (n & 0xff) as u8);
                        }
                    }
                }
                p.links = Some(l);
            }
            _ => {}
        }
    }
    if let Some(p) = cur.take() {
        pages.push(p);
    }
    for p in pages.iter_mut() {
        p.rows.sort_by_key(|(r, _)| *r);
    }
    pages
}

fn decode_row(s: &[u8]) -> [u8; 40] {
    let mut out = [b' '; 40];
    let mut i = 0;
    let mut n = 0;
    // TTI files from Windows tools are usually Latin-1, but may have been saved as UTF-8
    let utf8 = std::str::from_utf8(s).ok().filter(|t| t.chars().any(|c| c as u32 >= 0x80));
    let bytes: Vec<u8> = match utf8 {
        Some(t) => t.chars().map(|c| if (c as u32) < 0x100 { c as u32 as u8 } else { b'?' }).collect(),
        None => s.to_vec(),
    };
    while i < bytes.len() && n < 40 {
        let b = bytes[i];
        let c = if b == 0x1b && i + 1 < bytes.len() {
            i += 1;
            bytes[i].wrapping_sub(0x40) & 0x7f
        } else if (0x80..0xa0).contains(&b) {
            b - 0x80
        } else {
            latin1_to_teletext(b)
        };
        out[n] = c & 0x7f;
        n += 1;
        i += 1;
    }
    out
}

/// English national option set for the few characters that differ from ASCII.
fn latin1_to_teletext(b: u8) -> u8 {
    match b {
        0xa3 => 0x23, // £
        b'#' => 0x5f, // # lives at 0x5f in the English set
        0xbd => 0x5c, // ½
        0xbc => 0x7b, // ¼
        0xbe => 0x7d, // ¾
        0xf7 => 0x7e, // ÷
        b'_' => 0x60, // the English set has no underscore; '─' is closest
        b if b < 0x80 => b,
        _ => b'?',
    }
}

const HAMMING84: [u8; 16] = [0x15, 0x02, 0x49, 0x5e, 0x64, 0x73, 0x38, 0x2f, 0xd0, 0xc7, 0x8c, 0x9b, 0xa1, 0xb6, 0xfd, 0xea];

fn ham(n: u8) -> u8 {
    HAMMING84[(n & 0x0f) as usize]
}

fn parity(c: u8) -> u8 {
    let c = c & 0x7f;
    if c.count_ones() % 2 == 0 { c | 0x80 } else { c }
}

/// One 42-byte teletext packet (MRAG + 40 bytes), transmission bit order not yet applied.
type Line = [u8; 42];

fn mrag(mag: u8, row: u8) -> [u8; 2] {
    [ham((mag & 7) | ((row & 1) << 3)), ham(row >> 1)]
}

fn header_line(p: &Page, text: &[u8; 32], erase: bool) -> Line {
    let mut l = [0u8; 42];
    l[..2].copy_from_slice(&mrag(p.mag, 0));
    let s = p.subcode;
    let c4 = erase as u8;
    let c11 = 1u8; // serial magazine mode
    let bytes = [
        p.page & 0x0f,
        p.page >> 4,
        (s & 0x0f) as u8,
        ((s >> 4) & 0x07) as u8 | (c4 << 3),
        ((s >> 8) & 0x0f) as u8,
        ((s >> 12) & 0x03) as u8, // C5, C6 = 0
        0,                        // C7..C10 = 0
        c11,                      // C11 serial, C12..C14 = 0 (English)
    ];
    for (i, b) in bytes.iter().enumerate() {
        l[2 + i] = ham(*b);
    }
    for (i, c) in text.iter().enumerate() {
        l[10 + i] = parity(*c);
    }
    l
}

fn row_line(mag: u8, row: u8, data: &[u8; 40]) -> Line {
    let mut l = [0u8; 42];
    l[..2].copy_from_slice(&mrag(mag, row));
    for (i, c) in data.iter().enumerate() {
        l[2 + i] = parity(*c);
    }
    l
}

/// Packet X/27/0: fastext links.
fn fastext_line(p: &Page, links: &[(u8, u8); 6]) -> Line {
    let mut l = [0u8; 42];
    l[..2].copy_from_slice(&mrag(p.mag, 27));
    l[2] = ham(0); // designation code 0
    for (i, (m, pg)) in links.iter().enumerate() {
        let rel = (m ^ p.mag) & 7; // magazine is sent relative to the current one
        let sub = 0x3f7fu16; // "any subpage"
        let b = [
            pg & 0x0f,
            pg >> 4,
            (sub & 0x0f) as u8,
            ((sub >> 4) & 0x07) as u8 | ((rel & 1) << 3),
            ((sub >> 8) & 0x0f) as u8,
            ((sub >> 12) & 0x03) as u8 | (((rel >> 1) & 3) << 2),
        ];
        for (j, x) in b.iter().enumerate() {
            l[3 + i * 6 + j] = ham(*x);
        }
    }
    l[39] = ham(0x0f); // link control: show row 24
    l[40] = 0; // page CRC: not used by receivers for display
    l[41] = 0;
    l
}

/// Lines (teletext packets) are emitted from a carousel of pages.
pub struct Carousel {
    dir: PathBuf,
    pages: Vec<Vec<Page>>, // grouped by page number, each group = subpages
    sub_idx: Vec<usize>,
    sub_since: Vec<Instant>,
    /// page must be erased before its rows (new content: first send, reload, subpage change)
    fresh: Vec<bool>,
    queue: std::collections::VecDeque<Line>,
    next_page: usize,
    stamp: u64,
    last_check: Instant,
    label: String,
    pub first_page: (u8, u8),
}

impl Carousel {
    pub fn new(dir: &Path, label: &str) -> Carousel {
        let mut c = Carousel {
            dir: dir.to_path_buf(),
            pages: Vec::new(),
            sub_idx: Vec::new(),
            sub_since: Vec::new(),
            fresh: Vec::new(),
            queue: Default::default(),
            next_page: 0,
            stamp: 0,
            last_check: Instant::now(),
            label: label.chars().take(HEADER_NAME_LEN).collect(),
            first_page: (1, 0),
        };
        c.reload(true);
        c
    }

    fn dir_stamp(&self) -> u64 {
        let mut h = 0u64;
        if let Ok(rd) = std::fs::read_dir(&self.dir) {
            for e in rd.flatten() {
                if let Ok(m) = e.metadata() {
                    let t = m.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64);
                    h = h.wrapping_mul(31).wrapping_add(t.unwrap_or(0) ^ m.len());
                }
            }
        }
        h
    }

    fn reload(&mut self, first: bool) {
        let stamp = self.dir_stamp();
        if !first && stamp == self.stamp {
            return;
        }
        self.stamp = stamp;
        let mut all: Vec<Page> = Vec::new();
        let mut files: Vec<PathBuf> = std::fs::read_dir(&self.dir)
            .map(|rd| rd.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        files.sort();
        for f in files {
            let ext = f.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
            if matches!(ext.as_deref(), Some("tti" | "ttix")) {
                if let Ok(d) = std::fs::read(&f) {
                    all.extend(parse_tti(&d));
                }
            }
        }
        all.sort_by_key(|p| (p.number(), p.subcode));
        let mut groups: Vec<Vec<Page>> = Vec::new();
        for p in all {
            match groups.last_mut() {
                Some(g) if g[0].number() == p.number() => g.push(p),
                _ => groups.push(vec![p]),
            }
        }
        crate::logln!(
            "[teletext] {}: {} page(s), {} with subpages",
            self.dir.display(),
            groups.len(),
            groups.iter().filter(|g| g.len() > 1).count()
        );
        if let Some(g) = groups.first() {
            self.first_page = (g[0].mag, g[0].page);
        }
        self.sub_idx = vec![0; groups.len()];
        self.sub_since = vec![Instant::now(); groups.len()];
        self.fresh = vec![true; groups.len()];
        self.pages = groups;
        self.next_page = 0;
    }

    /// Header row after the page number the TV draws itself:
    /// green channel name, white date, yellow clock.
    fn header_text(&self, _p: &Page) -> [u8; 32] {
        let now = chrono::Local::now();
        let mut t = [b' '; 32];
        let mut n = 0;
        let mut put = |c: u8| {
            if n < 32 {
                t[n] = c;
                n += 1;
            }
        };
        put(0x02); // alpha green
        let name: Vec<u8> = self.label.chars().map(|c| latin1_to_teletext(if (c as u32) < 0x100 { c as u32 as u8 } else { b'?' })).collect();
        for i in 0..HEADER_NAME_LEN {
            put(*name.get(i).unwrap_or(&b' '));
        }
        put(0x07); // alpha white
        for c in now.format("%a %d %b").to_string().bytes() {
            put(c);
        }
        put(0x03); // alpha yellow
        for c in now.format("%H:%M/%S").to_string().bytes() {
            put(c);
        }
        t
    }

    fn queue_next_page(&mut self) {
        if self.last_check.elapsed().as_secs() >= 5 {
            self.last_check = Instant::now();
            self.reload(false);
        }
        if self.pages.is_empty() {
            return;
        }
        let i = self.next_page % self.pages.len();
        self.next_page = i + 1;
        let group = &self.pages[i];
        // rotate subpages
        let cur = self.sub_idx[i] % group.len();
        if group.len() > 1 && self.sub_since[i].elapsed().as_secs() >= group[cur].cycle_secs.max(1) as u64 {
            self.sub_idx[i] = (cur + 1) % group.len();
            self.sub_since[i] = Instant::now();
            self.fresh[i] = true;
        }
        let erase = std::mem::replace(&mut self.fresh[i], false);
        let p = group[self.sub_idx[i] % group.len()].clone();
        let header = self.header_text(&p);
        self.queue.push_back(header_line(&p, &header, erase));
        for (r, data) in &p.rows {
            self.queue.push_back(row_line(p.mag, *r, data));
        }
        if let Some(l) = &p.links {
            self.queue.push_back(fastext_line(&p, l));
        }
    }

    /// Next teletext line, or a time-filling header (keeps the clock running) when there are no pages.
    fn next_line(&mut self) -> Option<Line> {
        if self.queue.is_empty() {
            self.queue_next_page();
        }
        self.queue.pop_front()
    }

    /// One 184-byte PES packet (fits a single TS packet) carrying 3 teletext lines.
    pub fn pes(&mut self, pts_90k: u64) -> [u8; 184] {
        let mut b = [0xffu8; 184];
        b[..6].copy_from_slice(&[0, 0, 1, 0xbd, 0, 178]);
        b[6] = 0x84; // '10', data_alignment_indicator
        b[7] = 0x80; // PTS only
        b[8] = 0x24; // header length: 36 -> payload starts at byte 45
        let pts = pts_90k & ((1 << 33) - 1);
        b[9] = 0x21 | (((pts >> 30) as u8 & 7) << 1);
        b[10] = (pts >> 22) as u8;
        b[11] = (((pts >> 15) as u8) << 1) | 1;
        b[12] = (pts >> 7) as u8;
        b[13] = ((pts as u8) << 1) | 1;
        // bytes 14..45 stay 0xff (stuffing)
        b[45] = 0x10; // data_identifier: EBU data, EN 300 472
        for u in 0..3 {
            let o = 46 + u * 46;
            match self.next_line() {
                Some(line) => {
                    b[o] = 0x02; // EBU teletext non-subtitle data
                    b[o + 1] = 0x2c;
                    b[o + 2] = 0xc0 | 0x20 | (7 + u as u8); // reserved '11', field_parity 1, line_offset
                    b[o + 3] = 0xe4; // framing code (bit-reversed 0x27)
                    for (j, x) in line.iter().enumerate() {
                        b[o + 4 + j] = x.reverse_bits();
                    }
                }
                None => {
                    b[o] = 0xff; // stuffing data unit
                    b[o + 1] = 0x2c;
                }
            }
        }
        b
    }
}

/// teletext_descriptor (0x56) for the PMT: initial page.
pub fn descriptor(mag: u8, page: u8) -> [u8; 7] {
    [0x56, 5, b'e', b'n', b'g', (1 << 3) | (mag & 7), page]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_tti() {
        let f = b"DE,test\r\nPN,10000\r\nSC,0000\r\nPS,8000\r\nCT,8,T\r\nOL,1,\x1bAHello \x83World\r\nFL,101,102,103,104,8ff,100\r\nPN,10001\r\nOL,2,second\r\n";
        let p = parse_tti(f);
        assert_eq!(p.len(), 2);
        assert_eq!((p[0].mag, p[0].page, p[0].subcode), (1, 0x00, 0));
        assert_eq!(&p[0].rows[0].1[..13], b"\x01Hello \x03World");
        assert_eq!(p[0].links.unwrap()[0], (1, 0x01));
        assert_eq!(p[1].subcode, 1);
    }
    #[test]
    fn hamming_table_decodes() {
        // every codeword has the data bits at positions 1,3,5,7 (D1..D4)
        for n in 0..16u8 {
            let c = ham(n);
            let d = ((c >> 1) & 1) | (((c >> 3) & 1) << 1) | (((c >> 5) & 1) << 2) | (((c >> 7) & 1) << 3);
            assert_eq!(d, n);
        }
    }
}
