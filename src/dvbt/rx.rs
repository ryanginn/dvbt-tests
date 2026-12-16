//! Ideal (noiseless, time-aligned) DVB-T receiver used to verify the
//! transmitter end to end: OFDM demod -> TPS decode -> deinterleave ->
//! demap -> punctured-code inversion -> outer deinterleave -> RS check ->
//! descramble -> TS packets.

use super::fec::{OuterInterleaver, ReedSolomon, Scrambler};
use super::ofdm::{bit_deinterleave, qam_norm, tps_bits, CarrierKind, FrameTables};
use super::params::{Constellation, Params};
use anyhow::{bail, Result};
use num_complex::Complex32;
use rustfft::FftPlanner;

pub struct RxReport {
    pub packets: Vec<[u8; 188]>,
    pub symbols: usize,
    pub rs_failures: usize,
    pub tps_ok_frames: usize,
    pub conv_inconsistencies: usize,
}

fn demap(c: Constellation, z: Complex32, out: &mut [u8]) {
    let n = qam_norm(c);
    let (re, im) = (z.re * n, z.im * n);
    let bits_axis = |x: f32| -> [u8; 3] {
        let s = (x < 0.0) as u8;
        let a = x.abs();
        match c {
            Constellation::Qpsk => [s, 0, 0],
            Constellation::Qam16 => [s, (a < 2.0) as u8, 0],
            Constellation::Qam64 => {
                let b2 = (a < 4.0) as u8;
                let inner = (a - 4.0).abs(); // 1 or 3
                let b4 = (inner < 2.0) as u8;
                [s, b2, b4]
            }
        }
    };
    let r = bits_axis(re);
    let i = bits_axis(im);
    match c {
        Constellation::Qpsk => {
            out[0] = r[0];
            out[1] = i[0];
        }
        Constellation::Qam16 => {
            out[0] = r[0];
            out[1] = i[0];
            out[2] = r[1];
            out[3] = i[1];
        }
        Constellation::Qam64 => {
            out[0] = r[0];
            out[1] = i[0];
            out[2] = r[1];
            out[3] = i[1];
            out[4] = r[2];
            out[5] = i[2];
        }
    }
}

pub fn receive(p: &Params, samples: &[Complex32]) -> Result<RxReport> {
    let n = p.fft_len();
    let g = p.guard_len();
    let kmax = p.kmax();
    let centre = kmax / 2;
    let t = FrameTables::new(p);
    let c = p.constellation;
    let v = c.bits();
    let nd = p.data_carriers();
    let fft = FftPlanner::new().plan_fft_forward(n);
    let nsym = samples.len() / (n + g);

    let mut coded_bits: Vec<u8> = Vec::new();
    let mut tps_ok_frames = 0;
    let mut tps_prev = vec![0f32; t.tps_idx.len()];
    let mut tps_rx = [0u8; 68];
    let mut words = vec![0u8; nd * v];
    let mut ybits = Vec::new();

    for s in 0..nsym {
        let l = s % 68;
        let m = (s / 68) % 4;
        let mut buf: Vec<Complex32> = samples[s * (n + g) + g..s * (n + g) + g + n].to_vec();
        fft.process(&mut buf);
        let car: Vec<Complex32> = (0..=kmax)
            .map(|k| {
                let kp = k as isize - centre as isize;
                buf[((kp + n as isize) % n as isize) as usize]
            })
            .collect();
        // amplitude reference from first continual pilot (k = 0, |c| = 4/3)
        let gain = car[0].re / (4.0 / 3.0 * 2.0 * (0.5 - t.wk[0] as f32));
        let car: Vec<Complex32> = car.iter().map(|x| x / gain).collect();
        // TPS (differential)
        let mut votes = 0i32;
        for (i, &k) in t.tps_idx.iter().enumerate() {
            if l > 0 {
                votes += if car[k].re * tps_prev[i] < 0.0 { 1 } else { -1 };
            }
            tps_prev[i] = car[k].re;
        }
        tps_rx[l] = (votes > 0) as u8;
        if l == 67 {
            let exp = tps_bits(p, m);
            if exp[1..] == tps_rx[1..] {
                tps_ok_frames += 1;
            }
        }
        // data cells
        let ph = l % 4;
        let mut q = 0;
        let mut yperm = vec![0u8; nd * v];
        for k in 0..=kmax {
            if t.kinds[ph][k] == CarrierKind::Data {
                demap(c, car[k], &mut yperm[q * v..q * v + v]);
                q += 1;
            }
        }
        for qq in 0..nd {
            let (dst, src) = if l % 2 == 0 { (t.h[qq], qq) } else { (qq, t.h[qq]) };
            // inverse: words[src] = yperm[dst]
            words[src * v..src * v + v].copy_from_slice(&yperm[dst * v..dst * v + v]);
        }
        bit_deinterleave(c, &words, nd, &mut ybits);
        coded_bits.extend_from_slice(&ybits);
    }

    // invert punctured convolutional code exactly (noiseless channel)
    let (px, py) = p.code_rate.puncture();
    let mut state: u8 = 0;
    let mut phase = 0;
    let mut pos = 0;
    let mut info_bits = Vec::with_capacity(coded_bits.len());
    let mut conv_inconsistencies = 0;
    while pos + 2 <= coded_bits.len() {
        let hx = px[phase] == 1;
        let hy = py[phase] == 1;
        let x = if hx { let b = coded_bits[pos]; pos += 1; Some(b) } else { None };
        let y = if hy { let b = coded_bits[pos]; pos += 1; Some(b) } else { None };
        let ux = x.map(|x| x ^ ((state & (0o171 & 0x3f)).count_ones() & 1) as u8);
        let uy = y.map(|y| y ^ ((state & (0o133 & 0x3f)).count_ones() & 1) as u8);
        let u = match (ux, uy) {
            (Some(a), Some(b)) => {
                if a != b {
                    conv_inconsistencies += 1;
                }
                a
            }
            (Some(a), None) | (None, Some(a)) => a,
            _ => bail!("bad puncture pattern"),
        };
        info_bits.push(u);
        state = ((u << 6) | state) >> 1;
        phase = (phase + 1) % px.len();
    }

    let mut bytes = Vec::with_capacity(info_bits.len() / 8);
    let mut dil = OuterInterleaver::new(true);
    for ch in info_bits.chunks_exact(8) {
        let b = ch.iter().fold(0u8, |a, &x| (a << 1) | x);
        bytes.push(dil.push(b));
    }
    // skip interleaver latency (11 packets), then align to inverted sync
    let rs = ReedSolomon::new();
    let delay = 11 * 17 * 12;
    let mut rs_failures = 0;
    let mut packets = Vec::new();
    let mut scr = Scrambler::new();
    let mut started = false;
    for cw in bytes[delay.min(bytes.len())..].chunks_exact(204) {
        let cw: &[u8; 204] = cw.try_into().unwrap();
        if !rs.check(cw) {
            rs_failures += 1;
        }
        if !started {
            if cw[0] != 0xb8 {
                continue;
            }
            started = true;
        }
        let mut pk: [u8; 188] = cw[..188].try_into().unwrap();
        scr.process(&mut pk);
        packets.push(pk);
    }
    Ok(RxReport { packets, symbols: nsym, rs_failures, tps_ok_frames, conv_inconsistencies })
}
