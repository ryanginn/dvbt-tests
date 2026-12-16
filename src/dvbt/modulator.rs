//! Full DVB-T modulator: 188-byte TS packets in, complex baseband out.

use super::fec::{ConvEncoder, OuterInterleaver, ReedSolomon, Scrambler};
use super::ofdm::SymbolBuilder;
use super::params::Params;
use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

pub struct Modulator {
    pub p: Params,
    scrambler: Scrambler,
    rs: ReedSolomon,
    il: OuterInterleaver,
    conv: ConvEncoder,
    bits: Vec<u8>,
    sym: SymbolBuilder,
    fft: Arc<dyn Fft<f32>>,
    carriers: Vec<Complex32>,
    buf: Vec<Complex32>,
    scratch: Vec<Complex32>,
    /// Scale applied to time samples so the RMS of the OFDM signal is ~1.0.
    scale: f32,
}

impl Modulator {
    pub fn new(p: &Params) -> Self {
        let n = p.fft_len();
        let fft = FftPlanner::new().plan_fft_inverse(n);
        let scratch = vec![Complex32::new(0.0, 0.0); fft.get_inplace_scratch_len()];
        // mean carrier power: data ~1, pilots 16/9; normalise with total used carriers
        let used = (p.kmax() + 1) as f32;
        let scale = 1.0 / (used * 1.05).sqrt();
        Modulator {
            p: p.clone(),
            scrambler: Scrambler::new(),
            rs: ReedSolomon::new(),
            il: OuterInterleaver::new(false),
            conv: ConvEncoder::new(p.code_rate),
            bits: Vec::with_capacity(p.bits_per_symbol() * 2),
            sym: SymbolBuilder::new(p),
            fft,
            carriers: vec![Complex32::new(0.0, 0.0); p.kmax() + 1],
            buf: vec![Complex32::new(0.0, 0.0); n],
            scratch,
            scale,
        }
    }

    /// Feed one TS packet; any completed OFDM symbols are appended to `out`.
    pub fn push_packet(&mut self, pkt: &[u8; 188], out: &mut Vec<Complex32>) {
        let mut p = *pkt;
        if p[0] != 0x47 {
            p[0] = 0x47;
        }
        self.scrambler.process(&mut p);
        let mut cw = [0u8; 204];
        self.rs.encode(&p, &mut cw);
        for &b in cw.iter() {
            let ib = self.il.push(b);
            self.conv.push_byte(ib, &mut self.bits);
        }
        let bps = self.p.bits_per_symbol();
        while self.bits.len() >= bps {
            self.emit_symbol(out);
            self.bits.drain(..bps);
        }
    }

    /// Current symbol index within frame and frame index within superframe.
    pub fn position(&self) -> (usize, usize) {
        (self.sym.l, self.sym.m)
    }

    fn emit_symbol(&mut self, out: &mut Vec<Complex32>) {
        let bps = self.p.bits_per_symbol();
        self.sym.build(&self.bits[..bps], &mut self.carriers);
        let n = self.p.fft_len();
        let kmax = self.p.kmax();
        let centre = kmax / 2;
        for v in self.buf.iter_mut() {
            *v = Complex32::new(0.0, 0.0);
        }
        for k in 0..=kmax {
            let kp = k as isize - centre as isize;
            let bin = ((kp + n as isize) % n as isize) as usize;
            self.buf[bin] = self.carriers[k];
        }
        self.fft.process_with_scratch(&mut self.buf, &mut self.scratch);
        let g = self.p.guard_len();
        let s = self.scale;
        out.extend(self.buf[n - g..].iter().map(|c| c * s));
        out.extend(self.buf.iter().map(|c| c * s));
    }
}

/// 2x polyphase interpolator (Kaiser-windowed sinc) to push DAC images away.
pub struct Interp2 {
    taps_even: Vec<f32>,
    taps_odd: Vec<f32>,
    hist: Vec<Complex32>,
}

impl Interp2 {
    pub fn new() -> Self {
        let n = 95usize;
        let mid = (n - 1) as f64 / 2.0;
        let fc = 0.25f64; // cutoff relative to output rate (= input Nyquist)
        let beta = 7.0f64;
        let i0 = |x: f64| {
            let mut s = 1.0;
            let mut t = 1.0;
            for k in 1..30 {
                t *= (x / 2.0) / k as f64;
                s += t * t;
            }
            s
        };
        let mut taps = Vec::with_capacity(n);
        for i in 0..n {
            let x = i as f64 - mid;
            let sinc = if x == 0.0 {
                2.0 * fc
            } else {
                (2.0 * std::f64::consts::PI * fc * x).sin() / (std::f64::consts::PI * x)
            };
            let r = x / mid;
            let w = i0(beta * (1.0 - r * r).max(0.0).sqrt()) / i0(beta);
            taps.push(sinc * w * 2.0); // gain 2 compensates zero stuffing
        }
        let taps_even: Vec<f32> = taps.iter().step_by(2).map(|&x| x as f32).collect();
        let taps_odd: Vec<f32> = taps.iter().skip(1).step_by(2).map(|&x| x as f32).collect();
        Interp2 { hist: vec![Complex32::new(0.0, 0.0); taps_even.len()], taps_even, taps_odd }
    }

    pub fn process(&mut self, input: &[Complex32], out: &mut Vec<Complex32>) {
        // history kept as a sliding window in a growable buffer (newest last)
        let l = self.taps_even.len();
        self.hist.extend_from_slice(input);
        out.reserve(input.len() * 2);
        for i in 0..input.len() {
            let w = &self.hist[i + 1..i + 1 + l];
            let mut a = Complex32::new(0.0, 0.0);
            let mut b = Complex32::new(0.0, 0.0);
            for j in 0..l {
                let h = w[l - 1 - j];
                a += h * self.taps_even[j];
                b += h * self.taps_odd.get(j).copied().unwrap_or(0.0);
            }
            out.push(a);
            out.push(b);
        }
        let keep = self.hist.len() - l;
        self.hist.drain(..keep);
    }
}

impl Default for Interp2 {
    fn default() -> Self {
        Self::new()
    }
}

/// Convert to interleaved signed 8-bit IQ (HackRF native format).
pub fn to_cs8(samples: &[Complex32], gain: f32, out: &mut Vec<u8>, clipped: &mut u64) {
    for c in samples {
        for v in [c.re, c.im] {
            let x = (v * gain).round();
            let y = if x > 127.0 {
                *clipped += 1;
                127.0
            } else if x < -127.0 {
                *clipped += 1;
                -127.0
            } else {
                x
            };
            out.push(y as i8 as u8);
        }
    }
}
