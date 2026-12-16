//! DSM-CC object carousel (ISO/IEC 13818-6, ETSI TR 101 202, ES 202 184 clause 15) for a flat
//! set of files in the root directory (ServiceGateway). Produces the TS packets of one cycle;
//! the DSI and DII are repeated between data blocks so receivers can start quickly.

use super::si;

pub const ASSOC_TAG: u16 = 0x00b0;
const BLOCK_SIZE: usize = 4066;
const MAX_MODULE: usize = 65_536;

fn u16b(v: u16) -> [u8; 2] {
    v.to_be_bytes()
}
fn u32b(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}

struct Obj {
    key: u32,
    kind: &'static [u8; 4],
    name: String,
    module: u16,
    body: Vec<u8>, // full BIOP message
    size: u64,
}

fn biop_message(key: u32, kind: &[u8; 4], object_info: &[u8], body: &[u8]) -> Vec<u8> {
    let mut sub = Vec::new();
    sub.push(4);
    sub.extend(u32b(key));
    sub.extend(u32b(4));
    sub.extend(kind);
    sub.extend(u16b(object_info.len() as u16));
    sub.extend(object_info);
    sub.push(0); // serviceContextList_count
    sub.extend(u32b(body.len() as u32));
    sub.extend(body);
    let mut m = b"BIOP".to_vec();
    m.extend([1, 0, 0, 0]);
    m.extend(u32b(sub.len() as u32));
    m.extend(sub);
    m
}

fn ior(kind: &[u8; 4], carousel_id: u32, module: u16, key: u32, dii_tid: u32, timeout_us: u32) -> Vec<u8> {
    let mut loc = Vec::new();
    loc.extend(u32b(carousel_id));
    loc.extend(u16b(module));
    loc.extend([1, 0, 4]);
    loc.extend(u32b(key));
    let mut cb = vec![1u8]; // taps_count
    cb.extend(u16b(0)); // id
    cb.extend(u16b(0x0016)); // BIOP_DELIVERY_PARA_USE
    cb.extend(u16b(ASSOC_TAG));
    cb.push(10);
    cb.extend(u16b(1));
    cb.extend(u32b(dii_tid));
    cb.extend(u32b(timeout_us));
    let mut prof = vec![0u8, 2]; // byte order, lite_component_count
    prof.extend(u32b(0x4953_4f50));
    prof.push(loc.len() as u8);
    prof.extend(loc);
    prof.extend(u32b(0x4953_4f40));
    prof.push(cb.len() as u8);
    prof.extend(cb);
    let mut v = Vec::new();
    v.extend(u32b(4));
    v.extend(kind);
    v.extend(u32b(1));
    v.extend(u32b(0x4953_4f06));
    v.extend(u32b(prof.len() as u32));
    v.extend(prof);
    v
}

/// A DSM-CC section with CRC32.
fn section(table_id: u8, ext: u16, version: u8, sec_no: u8, last: u8, payload: &[u8]) -> Vec<u8> {
    let len = 5 + payload.len() + 4;
    let mut s = vec![table_id, 0xb0 | ((len >> 8) as u8 & 0x0f), len as u8];
    s.extend(u16b(ext));
    s.push(0xc1 | ((version & 0x1f) << 1));
    s.push(sec_no);
    s.push(last);
    s.extend(payload);
    let crc = si::crc32_mpeg(&s);
    s.extend(u32b(crc));
    s
}

fn msg_header(message_id: u16, id: u32, body: &[u8]) -> Vec<u8> {
    let mut h = vec![0x11, 0x03];
    h.extend(u16b(message_id));
    h.extend(u32b(id));
    h.push(0xff);
    h.push(0);
    h.extend(u16b(body.len() as u16));
    h.extend(body);
    h
}

/// The packets of one carousel cycle, ready to send on `pid` in order.
#[derive(Clone)]
pub struct Carousel {
    pub packets: Vec<[u8; 188]>,
    pub bytes: usize,
    /// module contents and versions (index = module id; 0 unused), to version the next build
    modules: Vec<Vec<u8>>,
    module_versions: Vec<u8>,
    dii_version: u16,
}

/// A file for the carousel's root directory.
#[derive(Clone, PartialEq, Debug)]
pub struct File {
    pub name: String,
    pub data: Vec<u8>,
    /// put it in a module of its own, so updating it does not touch the others
    /// (for pictures that change while the app runs)
    pub own_module: bool,
}

impl Carousel {
    /// `files` are placed in the root directory. Without `prev`, every module gets `version`;
    /// with the carousel this one replaces, only modules whose content changed get a new
    /// version, so receivers reload just those. `bitrate` is used for the timeout fields.
    pub fn build(files: &[File], carousel_id: u32, version: u8, prev: Option<&Carousel>, pid: u16, bitrate: f64) -> Carousel {
        let version = version & 0x1f;
        let dii_version: u16 = match prev {
            Some(p) => (p.dii_version + 1) & 0x3fff,
            None => version as u16,
        };
        let total: usize = files.iter().map(|f| f.data.len() + 64).sum::<usize>() + 256;
        // generous timeouts: several cycles at the carousel's rate
        let cycle_us = (total as f64 * 8.0 / bitrate * 1e6) as u64;
        let timeout = (cycle_us * 4 + 5_000_000).min(u32::MAX as u64) as u32;
        let dii_tid: u32 = 0x8000_0000 | ((dii_version as u32) << 16) | 0x0002;
        let dsi_tid: u32 = 0x8000_0000 | ((dii_version as u32) << 16);

        // assign objects to modules: module 1 holds the service gateway and small files
        let mut objs: Vec<Obj> = Vec::new();
        let mut module_fill: Vec<usize> = vec![0, 2048]; // index = module id; module 1 starts with the SRG
        // files with modules of their own go after the shared modules, so the numbering of
        // the shared ones does not depend on them
        let order: Vec<usize> = (0..files.len()).filter(|&i| !files[i].own_module).chain((0..files.len()).filter(|&i| files[i].own_module)).collect();
        for &i in &order {
            let (name, data) = (&files[i].name, &files[i].data);
            let size = data.len() + name.len() + 64;
            let module = if size > MAX_MODULE - 4096 || files[i].own_module {
                module_fill.push(size);
                (module_fill.len() - 1) as u16
            } else if let Some(m) = (1..module_fill.len()).find(|&m| module_fill[m] + size <= MAX_MODULE && module_fill[m] + size <= MAX_MODULE) {
                module_fill[m] += size;
                m as u16
            } else {
                module_fill.push(size);
                (module_fill.len() - 1) as u16
            };
            let mut body = u32b(data.len() as u32).to_vec();
            body.extend(data);
            let mut info = (data.len() as u64).to_be_bytes().to_vec();
            info.truncate(8);
            let key = (i + 2) as u32;
            objs.push(Obj { key, kind: b"fil\0", name: name.clone(), module, body: biop_message(key, b"fil\0", &info, &body), size: data.len() as u64 });
        }
        // service gateway (key 1) in module 1
        let mut sg = u16b(objs.len() as u16).to_vec();
        for o in &objs {
            sg.push(1); // nameComponents_count
            let id = format!("{}\0", o.name);
            sg.push(id.len() as u8);
            sg.extend(id.as_bytes());
            sg.push(4);
            sg.extend(o.kind);
            sg.push(0x01); // nobject
            sg.extend(ior(o.kind, carousel_id, o.module, o.key, dii_tid, timeout));
            sg.extend(u16b(8));
            sg.extend(o.size.to_be_bytes());
        }
        let srg_msg = biop_message(1, b"srg\0", &[], &sg);

        // modules
        let n_modules = module_fill.len() - 1;
        let mut modules: Vec<Vec<u8>> = vec![Vec::new(); n_modules + 1];
        modules[1].extend(&srg_msg);
        for o in &objs {
            modules[o.module as usize].extend(&o.body);
        }
        let module_versions: Vec<u8> = (0..modules.len())
            .map(|m| match prev {
                None => version,
                Some(p) => match (p.modules.get(m), p.module_versions.get(m)) {
                    (Some(old), Some(&v)) if *old == modules[m] => v,
                    (_, Some(&v)) => v.wrapping_add(1),
                    _ => version,
                },
            })
            .collect();

        // DSI
        let mut sgi = ior(b"srg\0", carousel_id, 1, 1, dii_tid, timeout);
        sgi.push(0); // downloadTaps_count
        sgi.push(0); // serviceContextList_count
        sgi.extend(u16b(0)); // userInfoLength
        let mut dsi = vec![0xffu8; 20];
        dsi.extend(u16b(0)); // compatibilityDescriptorLength
        dsi.extend(u16b(sgi.len() as u16));
        dsi.extend(sgi);
        let dsi_sec = section(0x3b, (dsi_tid & 0xffff) as u16, 0, 0, 0, &msg_header(0x1006, dsi_tid, &dsi));

        // DII
        let mut dii = Vec::new();
        dii.extend(u32b(carousel_id)); // downloadId
        dii.extend(u16b(BLOCK_SIZE as u16));
        dii.extend([0, 0]);
        dii.extend(u32b(0));
        dii.extend(u32b(0));
        dii.extend(u16b(0)); // compatibilityDescriptorLength
        dii.extend(u16b(n_modules as u16));
        for (m, data) in modules.iter().enumerate().skip(1) {
            dii.extend(u16b(m as u16));
            dii.extend(u32b(data.len() as u32));
            dii.push(module_versions[m]);
            let mut mi = Vec::new();
            mi.extend(u32b(timeout)); // moduleTimeOut
            mi.extend(u32b(timeout)); // blockTimeOut
            mi.extend(u32b(0)); // minBlockTime
            mi.push(1);
            mi.extend(u16b(0));
            mi.extend(u16b(0x0017)); // BIOP_OBJECT_USE
            mi.extend(u16b(ASSOC_TAG));
            mi.push(0);
            mi.push(0); // userInfoLength
            dii.push(mi.len() as u8);
            dii.extend(mi);
        }
        dii.extend(u16b(0)); // privateDataLength
        let dii_sec = section(0x3b, (dii_tid & 0xffff) as u16, 0, 0, 0, &msg_header(0x1002, dii_tid, &dii));

        // DDBs
        let mut ddbs = Vec::new();
        for (m, data) in modules.iter().enumerate().skip(1) {
            let blocks: Vec<&[u8]> = if data.is_empty() { vec![&[][..]] } else { data.chunks(BLOCK_SIZE).collect() };
            let last = (blocks.len() - 1) as u8;
            for (b, chunk) in blocks.iter().enumerate() {
                let mut p = Vec::new();
                p.extend(u16b(m as u16));
                p.push(module_versions[m]);
                p.push(0xff);
                p.extend(u16b(b as u16));
                p.extend(*chunk);
                ddbs.push(section(0x3c, m as u16, module_versions[m] & 0x1f, b as u8, last, &msg_header(0x1003, carousel_id, &p)));
            }
        }

        // cycle: DSI + DII, then every 4 data blocks DSI + DII again
        let mut secs: Vec<&Vec<u8>> = vec![&dsi_sec, &dii_sec];
        for (i, d) in ddbs.iter().enumerate() {
            secs.push(d);
            if i % 4 == 3 {
                secs.push(&dsi_sec);
                secs.push(&dii_sec);
            }
        }
        let mut packets = Vec::new();
        let mut cc = 0u8;
        let mut bytes = 0;
        for s in secs {
            bytes += s.len();
            packets.extend(si::packetize(pid, s, &mut cc));
        }
        Carousel { packets, bytes, modules, module_versions, dii_version }
    }
}

/// PMT descriptors for the carousel's elementary stream (stream_type 0x0B).
pub fn pmt_descriptors(carousel_id: u32) -> Vec<u8> {
    let mut d = vec![0x52, 1, ASSOC_TAG as u8]; // stream_identifier: component_tag = association tag
    d.extend([0x13, 5]);
    d.extend(u32b(carousel_id));
    d.push(0); // FormatID
    // data_broadcast_id 0x0106 (MHEG-5): UK profile launch (0x0101) and baseline 1.06 (0x0505)
    d.extend([0x66, 2 + 4 + 4, 0x01, 0x06, 0x01, 0x01, 1, 0, 0x05, 0x05, 2, 0]);
    d
}
