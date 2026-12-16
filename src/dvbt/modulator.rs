//! Full DVB-T modulator: 188-byte TS packets in, complex baseband out.

use super::fec::{ConvEncoder, OuterInterleaver, ReedSolomon, Scrambler};
use super::ofdm::SymbolBuilder;
use super::params::Params;
use num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

pub struct Modulator {
    pub p: Params,
    /// DVB-C: everything goes through this instead
    cable: Option<super::cable::CableMod>,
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
            cable: p.cable.as_ref().map(super::cable::CableMod::new),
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
        if let Some(c) = self.cable.as_mut() {
            return c.push_packet(pkt, out);
        }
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

/// 2x interpolator (Kaiser-windowed half-band sinc) to push DAC images away.
///
/// The cutoff is half the input rate, so it is a half-band filter: one polyphase branch is
/// a plain delay and only the other (48 taps) needs multiplying. History is kept as separate
/// real/imaginary arrays so the dot products vectorise.
pub struct Interp2 {
    /// taps of the computing branch, reversed (oldest sample first)
    taps: Vec<f32>,
    /// position (from the oldest sample in the window) of the delay branch's single tap
    delay: usize,
    delay_gain: f32,
    re: Vec<f32>,
    im: Vec<f32>,
}

/// Full 95-tap prototype (even taps = branch 0, odd taps = branch 1).
fn interp2_taps() -> Vec<f64> {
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
    (0..n)
        .map(|i| {
            let x = i as f64 - mid;
            let sinc = if x == 0.0 { 2.0 * fc } else { (2.0 * std::f64::consts::PI * fc * x).sin() / (std::f64::consts::PI * x) };
            let r = x / mid;
            let w = i0(beta * (1.0 - r * r).max(0.0).sqrt()) / i0(beta);
            sinc * w * 2.0 // gain 2 compensates zero stuffing
        })
        .collect()
}

#[inline]
pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut acc = [0f32; 8];
    let (ca, cb) = (a.chunks_exact(8), b.chunks_exact(8));
    let (ra, rb) = (ca.remainder(), cb.remainder());
    for (x, y) in ca.zip(cb) {
        for k in 0..8 {
            acc[k] += x[k] * y[k];
        }
    }
    let mut s: f32 = acc.iter().sum();
    for (x, y) in ra.iter().zip(rb) {
        s += x * y;
    }
    s
}

impl Interp2 {
    pub fn new() -> Self {
        let taps = interp2_taps();
        let even: Vec<f32> = taps.iter().step_by(2).map(|&x| x as f32).collect();
        let odd: Vec<f32> = taps.iter().skip(1).step_by(2).map(|&x| x as f32).collect();
        let l = even.len();
        // the odd branch is (all but) one tap of 1.0
        let (j, g) = odd.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).map(|(j, g)| (j, *g)).unwrap();
        Interp2 { taps: even.iter().rev().copied().collect(), delay: l - 1 - j, delay_gain: g, re: vec![0.0; l], im: vec![0.0; l] }
    }

    pub fn process(&mut self, input: &[Complex32], out: &mut Vec<Complex32>) {
        let l = self.taps.len();
        self.re.extend(input.iter().map(|c| c.re));
        self.im.extend(input.iter().map(|c| c.im));
        out.reserve(input.len() * 2);
        for i in 0..input.len() {
            let (wr, wi) = (&self.re[i + 1..i + 1 + l], &self.im[i + 1..i + 1 + l]);
            out.push(Complex32::new(dot(wr, &self.taps), dot(wi, &self.taps)));
            out.push(Complex32::new(wr[self.delay] * self.delay_gain, wi[self.delay] * self.delay_gain));
        }
        let keep = self.re.len() - l;
        self.re.drain(..keep);
        self.im.drain(..keep);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The full polyphase filter, computed the slow way.
    fn reference(input: &[Complex32]) -> Vec<Complex32> {
        let taps = interp2_taps();
        let even: Vec<f32> = taps.iter().step_by(2).map(|&x| x as f32).collect();
        let odd: Vec<f32> = taps.iter().skip(1).step_by(2).map(|&x| x as f32).collect();
        let l = even.len();
        let mut hist = vec![Complex32::new(0.0, 0.0); l];
        hist.extend_from_slice(input);
        let mut out = Vec::new();
        for i in 0..input.len() {
            let w = &hist[i + 1..i + 1 + l];
            let (mut a, mut b) = (Complex32::new(0.0, 0.0), Complex32::new(0.0, 0.0));
            for j in 0..l {
                a += w[l - 1 - j] * even[j];
                b += w[l - 1 - j] * odd.get(j).copied().unwrap_or(0.0);
            }
            out.push(a);
            out.push(b);
        }
        out
    }

    #[test]
    fn interp2_matches_full_filter() {
        let mut x = 12345u32;
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as f32 / u32::MAX as f32 - 0.5
        };
        let input: Vec<Complex32> = (0..3000).map(|_| Complex32::new(rnd(), rnd())).collect();
        let want = reference(&input);
        let mut ip = Interp2::new();
        let mut got = Vec::new();
        for chunk in input.chunks(777) {
            ip.process(chunk, &mut got);
        }
        assert_eq!(got.len(), want.len());
        let err = got.iter().zip(&want).map(|(a, b)| (a - b).norm()).fold(0f32, f32::max);
        assert!(err < 1e-5, "max error {err}");
    }
}
