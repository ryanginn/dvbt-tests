//! Demodulate a cs8 IQ capture (time-aligned, as written by dvbt-tx) back to TS.
use dvbt_tx::dvbt::{params::*, rx};
use num_complex::Complex32;
use std::io::Write;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let raw = std::fs::read(&a[1]).unwrap();
    let iq: Vec<Complex32> = raw.chunks_exact(2).map(|c| Complex32::new(c[0] as i8 as f32, c[1] as i8 as f32)).collect();
    let p = Params::default();
    let r = rx::receive(&p, &iq).unwrap();
    eprintln!("symbols {} tps_ok_frames {} rs_failures {} conv_inconsistencies {} packets {}", r.symbols, r.tps_ok_frames, r.rs_failures, r.conv_inconsistencies, r.packets.len());
    let mut o = std::fs::File::create(&a[2]).unwrap();
    for p in &r.packets { o.write_all(p).unwrap(); }
}
