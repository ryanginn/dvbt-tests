//! Writes a deterministic test TS and our modulated output (cf32), for oracle comparison.
use dvbt_tx::dvbt::{modulator::Modulator, params::*};
use std::io::Write;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let p = Params {
        mode: Mode::parse(&a[1]).unwrap(),
        constellation: Constellation::parse(&a[2]).unwrap(),
        code_rate: CodeRate::parse(&a[3]).unwrap(),
        guard: Guard::parse(&a[4]).unwrap(),
        ..Default::default()
    };
    let npk: u32 = a[7].parse().unwrap();
    let mut ts = std::fs::File::create(&a[5]).unwrap();
    let mut m = Modulator::new(&p);
    let mut iq = Vec::new();
    for i in 0..npk {
        let mut pk = [0u8; 188];
        pk[0] = 0x47; pk[1] = 0x01; pk[3] = 0x10 | (i % 16) as u8;
        for (j, b) in pk[4..].iter_mut().enumerate() { *b = ((i as usize).wrapping_mul(131) ^ (j * 29)) as u8; }
        ts.write_all(&pk).unwrap();
        m.push_packet(&pk, &mut iq);
    }
    let mut o = std::fs::File::create(&a[6]).unwrap();
    for c in iq { o.write_all(&c.re.to_le_bytes()).unwrap(); o.write_all(&c.im.to_le_bytes()).unwrap(); }
}
