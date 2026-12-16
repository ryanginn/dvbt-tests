//! DVB-C modulator (ETSI EN 300 429): the same energy dispersal, Reed-Solomon (204,188)
//! and convolutional interleaver as DVB-T, then bytes to m-tuples, differential coding of
//! the two most significant bits, 16/64/128/256-QAM and a square-root raised-cosine
//! filter (roll-off 0.15). Output: complex baseband at `symbol_rate * l / m`.

use super::fec::{OuterInterleaver, ReedSolomon, Scrambler};
use super::modulator::dot;
use super::params::Cable;
use num_complex::Complex32;

pub const ROLL_OFF: f64 = 0.15;
/// filter length either side of the centre, in symbols
const SPAN: usize = 16;

/// Quadrant-1 position (odd integers ≥ 1) of the q least significant bits.
/// 16/64/256-QAM: I from the even bits, Q from the odd bits, each a reflected Gray code
/// (EN 300 429 figures 7 and 8). 128-QAM: figure 8's table.
pub fn quadrant1(qam: u32) -> Vec<(i32, i32)> {
    let q = (qam as f64).log2() as u32 - 2;
    if qam == 128 {
        // (label, I, Q) from EN 300 429 figure 8
        let t: [(u32, i32, i32); 32] = [
            (0b11010, 1, 11), (0b11011, 3, 11), (0b01011, 5, 11), (0b01010, 7, 11),
            (0b11000, 1, 9), (0b11001, 3, 9), (0b01001, 5, 9), (0b01000, 7, 9),
            (0b10000, 1, 7), (0b10001, 3, 7), (0b10101, 5, 7), (0b10100, 7, 7), (0b11100, 9, 7), (0b11101, 11, 7),
            (0b10010, 1, 5), (0b10011, 3, 5), (0b10111, 5, 5), (0b10110, 7, 5), (0b11110, 9, 5), (0b11111, 11, 5),
            (0b00010, 1, 3), (0b00011, 3, 3), (0b00111, 5, 3), (0b00110, 7, 3), (0b01110, 9, 3), (0b01111, 11, 3),
            (0b00000, 1, 1), (0b00001, 3, 1), (0b00101, 5, 1), (0b00100, 7, 1), (0b01100, 9, 1), (0b01101, 11, 1),
        ];
        let mut v = vec![(0, 0); 32];
        for (l, i, qq) in t {
            v[l as usize] = (i, qq);
        }
        return v;
    }
    let half = q / 2;
    let gray_index = |bits: u32| {
        // reflected Gray code -> position
        let mut b = bits;
        let mut n = bits;
        while b > 0 {
            b >>= 1;
            n ^= b;
        }
        n
    };
    (0..1u32 << q)
        .map(|l| {
            let (mut gi, mut gq) = (0u32, 0u32);
            for j in 0..half {
                gi |= ((l >> (2 * j)) & 1) << j;
                gq |= ((l >> (2 * j + 1)) & 1) << j;
            }
            (2 * gray_index(gi) as i32 + 1, 2 * gray_index(gq) as i32 + 1)
        })
        .collect()
}

/// Constellation point for quadrant bits (I_k, Q_k) and the LSBs.
pub fn point(q1: &[(i32, i32)], ik: u8, qk: u8, lsb: u32) -> (i32, i32) {
    let (x, y) = q1[lsb as usize];
    match (ik, qk) {
        (0, 0) => (x, y),
        (1, 0) => (-y, x),  // +pi/2
        (1, 1) => (-x, -y), // +pi
        _ => (y, -x),       // +3pi/2
    }
}

/// Differential coding of the two MSBs (EN 300 429 clause 8).
pub fn diff_encode(a: u8, b: u8, ip: u8, qp: u8) -> (u8, u8) {
    if a ^ b == 0 {
        (a ^ ip, b ^ qp)
    } else {
        (a ^ qp, b ^ ip)
    }
}

fn bessel_i0(x: f64) -> f64 {
    let (mut s, mut t) = (1.0, 1.0);
    for k in 1..30 {
        t *= (x / 2.0) / k as f64;
        s += t * t;
    }
    s
}

/// Square-root raised-cosine impulse response at `l` samples per symbol, unit peak-ish.
fn rrc(l: usize) -> Vec<f64> {
    let a = ROLL_OFF;
    let n = 2 * SPAN * l + 1;
    let mid = (SPAN * l) as f64;
    let pi = std::f64::consts::PI;
    (0..n)
        .map(|i| {
            let t = (i as f64 - mid) / l as f64; // in symbols
            let h = if t.abs() < 1e-9 {
                1.0 - a + 4.0 * a / pi
            } else if (t.abs() - 1.0 / (4.0 * a)).abs() < 1e-9 {
                a / 2f64.sqrt() * ((1.0 + 2.0 / pi) * (pi / (4.0 * a)).sin() + (1.0 - 2.0 / pi) * (pi / (4.0 * a)).cos())
            } else {
                ((pi * t * (1.0 - a)).sin() + 4.0 * a * t * (pi * t * (1.0 + a)).cos()) / (pi * t * (1.0 - (4.0 * a * t).powi(2)))
            };
            // Kaiser window (beta 3): about 47 dB MER after the TV's filter, sidelobes under -56 dB
            let r = (i as f64 - mid) / mid;
            h * bessel_i0(3.0 * (1.0 - r * r).max(0.0).sqrt()) / bessel_i0(3.0)
        })
        .collect()
}

pub struct CableMod {
    scrambler: Scrambler,
    rs: ReedSolomon,
    il: OuterInterleaver,
    m_bits: u32,
    q1: Vec<(i32, i32)>,
    scale: f32,
    // bit accumulator (byte -> m-tuple)
    acc: u32,
    nacc: u32,
    ip: u8,
    qp: u8,
    // pulse shaping: upsample by l, filter, keep every m-th
    l: usize,
    m: usize,
    /// polyphase branches, each reversed (oldest symbol first)
    phases: Vec<Vec<f32>>,
    /// symbol history (real / imaginary), see `shape`
    re: Vec<f32>,
    im: Vec<f32>,
    base: usize,
    /// next output position, in upsampled samples
    u: usize,
}

impl CableMod {
    pub fn new(c: &Cable) -> Self {
        let q1 = quadrant1(c.qam);
        let pavg: f64 = q1.iter().map(|(x, y)| (x * x + y * y) as f64).sum::<f64>() / q1.len() as f64;
        let h = rrc(c.l);
        let e: f64 = h.iter().map(|x| x * x).sum();
        // unit mean power out: symbols at 1/pavg, filter energy e spread over l samples
        let g = (c.l as f64 / e).sqrt();
        CableMod {
            scrambler: Scrambler::new(),
            rs: ReedSolomon::new(),
            il: OuterInterleaver::new(false),
            m_bits: (c.qam as f64).log2() as u32,
            q1,
            scale: (1.0 / pavg.sqrt()) as f32,
            acc: 0,
            nacc: 0,
            ip: 0,
            qp: 0,
            l: c.l,
            m: c.m,
            phases: {
                let j = h.len().div_ceil(c.l);
                (0..c.l)
                    .map(|ph| (0..j).rev().map(|jj| h.get(ph + jj * c.l).map(|x| (x * g) as f32).unwrap_or(0.0)).collect())
                    .collect()
            },
            re: vec![0.0; h.len().div_ceil(c.l) - 1],
            im: vec![0.0; h.len().div_ceil(c.l) - 1],
            base: 0,
            u: 0,
        }
    }

    /// One TS packet in; the baseband samples it completes are appended to `out`.
    pub fn push_packet(&mut self, pkt: &[u8; 188], out: &mut Vec<Complex32>) {
        let mut p = *pkt;
        p[0] = 0x47;
        self.scrambler.process(&mut p);
        let mut cw = [0u8; 204];
        self.rs.encode(&p, &mut cw);
        let m = self.m_bits;
        let q = m - 2;
        for &b in cw.iter() {
            let byte = self.il.push(b);
            self.acc = (self.acc << 8) | byte as u32;
            self.nacc += 8;
            while self.nacc >= m {
                let t = (self.acc >> (self.nacc - m)) & ((1 << m) - 1);
                self.nacc -= m;
                let (a, bb) = (((t >> (m - 1)) & 1) as u8, ((t >> (m - 2)) & 1) as u8);
                let (ik, qk) = diff_encode(a, bb, self.ip, self.qp);
                self.ip = ik;
                self.qp = qk;
                let (x, y) = point(&self.q1, ik, qk, t & ((1 << q) - 1));
                self.re.push(x as f32 * self.scale);
                self.im.push(y as f32 * self.scale);
            }
            self.acc &= (1 << self.nacc) - 1;
        }
        self.shape(out);
    }

    fn shape(&mut self, out: &mut Vec<Complex32>) {
        let (l, j) = (self.l, self.phases[0].len());
        // symbol k is at re/im[k - base + j - 1] (j - 1 zeros stand for the symbols before 0)
        let have = self.base + self.re.len() + 1 - j;
        while self.u / l < have {
            let (ph, kmax) = (self.u % l, self.u / l);
            let start = kmax - self.base; // window = symbols kmax-j+1 ..= kmax
            let t = &self.phases[ph];
            out.push(Complex32::new(dot(&self.re[start..start + j], t), dot(&self.im[start..start + j], t)));
            self.u += self.m;
        }
        // the next output's window starts at index u/l - base: everything before it can go
        let drop = (self.u / l).saturating_sub(self.base).min(self.re.len());
        if drop > 4096 {
            self.re.drain(..drop);
            self.im.drain(..drop);
            self.base += drop;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dvbt::fec::{ReedSolomon, Scrambler};

    fn cable(qam: u32, l: usize, m: usize) -> Cable {
        Cable { qam, symbol_rate: 6_952_000.0, l, m }
    }

    #[test]
    fn constellations_match_the_standard() {
        // 16-QAM quadrant 1 (figure 7): 0000 (1,1), 0001 (3,1), 0010 (1,3), 0011 (3,3)
        let q = quadrant1(16);
        assert_eq!(&q[..], &[(1, 1), (3, 1), (1, 3), (3, 3)]);
        // 16-QAM other quadrants: 1001 at (-1,3), 1100 at (-1,-1), 0110 at (3,-1)
        assert_eq!(point(&q, 1, 0, 0b01), (-1, 3));
        assert_eq!(point(&q, 1, 1, 0b00), (-1, -1));
        assert_eq!(point(&q, 0, 1, 0b10), (3, -1));
        // 64-QAM quadrant 1 rows (figure 7)
        let q = quadrant1(64);
        let row = |y: i32| [1, 3, 5, 7].map(|x| q.iter().position(|&p| p == (x, y)).unwrap());
        assert_eq!(row(7), [0b1000, 0b1001, 0b1101, 0b1100]);
        assert_eq!(row(5), [0b1010, 0b1011, 0b1111, 0b1110]);
        assert_eq!(row(3), [0b0010, 0b0011, 0b0111, 0b0110]);
        assert_eq!(row(1), [0b0000, 0b0001, 0b0101, 0b0100]);
        // 256-QAM quadrant 1 (figure 8): bottom row and top row
        let q = quadrant1(256);
        let at = |x: i32, y: i32| q.iter().position(|&p| p == (x, y)).unwrap() as u32;
        let bottom: Vec<u32> = [1, 3, 5, 7, 9, 11, 13, 15].iter().map(|&x| at(x, 1)).collect();
        assert_eq!(bottom, [0b000000, 0b000001, 0b000101, 0b000100, 0b010100, 0b010101, 0b010001, 0b010000]);
        let top: Vec<u32> = [1, 3, 5, 7, 9, 11, 13, 15].iter().map(|&x| at(x, 15)).collect();
        assert_eq!(top, [0b100000, 0b100001, 0b100101, 0b100100, 0b110100, 0b110101, 0b110001, 0b110000]);
        assert_eq!(at(1, 9), 0b101000);
        for qam in [16, 64, 128, 256] {
            let q = quadrant1(qam);
            let mut s = q.clone();
            s.sort();
            s.dedup();
            assert_eq!(s.len(), qam as usize / 4, "{qam}: points must be distinct");
        }
    }

    /// Simple receiver: matched filter, symbol-spaced sampling, nearest point, differential
    /// decoding, m-tuples to bytes, deinterleave, RS check, descramble.
    fn receive(samples: &[Complex32], c: &Cable, rotate: u32) -> Vec<[u8; 188]> {
        let q1 = quadrant1(c.qam);
        let m = (c.qam as f64).log2() as u32;
        let q = m - 2;
        let pavg: f64 = q1.iter().map(|(x, y)| (x * x + y * y) as f64).sum::<f64>() / q1.len() as f64;
        // all points with their full label (I_k, Q_k, lsb)
        let mut pts = Vec::new();
        for (ik, qk) in [(0, 0), (1, 0), (1, 1), (0, 1)] {
            for lsb in 0..(1u32 << q) {
                let (x, y) = point(&q1, ik, qk, lsb);
                pts.push((Complex32::new(x as f32, y as f32) / (pavg.sqrt() as f32), ik, qk, lsb));
            }
        }
        // matched filter at the output rate: resample back to l/m... use the rrc at the output rate
        let sps = c.l as f64 / c.m as f64;
        let h = rrc(c.l);
        // interpolate the received signal onto the upsampled grid (zero-order: only for l/m integer m=1)
        assert_eq!(c.m, 1, "test receiver handles integer samples per symbol");
        let n = h.len();
        let rot = Complex32::from_polar(1.0, std::f32::consts::FRAC_PI_2 * rotate as f32);
        let e: f64 = h.iter().map(|x| x * x).sum();
        let mut bits: Vec<u8> = Vec::new();
        let (mut ip, mut qp) = (0u8, 0u8);
        let mut first = true;
        let mut k = 0usize;
        loop {
            // symbol k sits at sample k*l + (n-1)/2 after the tx filter; matched filter adds (n-1)/2 more
            let centre = k * c.l + (n - 1);
            if centre >= samples.len() {
                break;
            }
            let mut acc = Complex32::new(0.0, 0.0);
            for (j, &t) in h.iter().enumerate() {
                if centre >= j {
                    acc += samples[centre - j] * t as f32;
                }
            }
            let _ = sps;
            let y = acc * rot / ((c.l as f64 * e).sqrt() as f32);
            let best = pts.iter().min_by(|a, b| (a.0 - y).norm_sqr().total_cmp(&(b.0 - y).norm_sqr())).unwrap();
            let (ik, qk) = (best.1, best.2);
            // invert diff_encode
            let (mut a, mut b) = (0, 0);
            for (ta, tb) in [(0u8, 0u8), (0, 1), (1, 0), (1, 1)] {
                if diff_encode(ta, tb, ip, qp) == (ik, qk) {
                    (a, b) = (ta, tb);
                }
            }
            ip = ik;
            qp = qk;
            if !first {
                let t = ((a as u32) << (m - 1)) | ((b as u32) << (m - 2)) | best.3;
                for j in (0..m).rev() {
                    bits.push(((t >> j) & 1) as u8);
                }
            } else {
                // first symbol: its differential reference is unknown after a rotation
                let t = ((a as u32) << (m - 1)) | ((b as u32) << (m - 2)) | best.3;
                for j in (0..m).rev() {
                    bits.push(((t >> j) & 1) as u8);
                }
                first = false;
            }
            k += 1;
        }
        let bytes: Vec<u8> = bits.chunks_exact(8).map(|c| c.iter().fold(0u8, |a, &b| (a << 1) | b)).collect();
        let mut dil = OuterInterleaver::new(true);
        let de: Vec<u8> = bytes.iter().map(|&b| dil.push(b)).collect();
        // deinterleaver delay is 11*17*12 = 2244 bytes = 11 codewords
        let rs = ReedSolomon::new();
        let mut out = Vec::new();
        let start = 2244;
        let mut good = Vec::new();
        for cw in de[start..].chunks_exact(204) {
            let cw: [u8; 204] = cw.try_into().unwrap();
            good.push(rs.check(&cw));
            let mut p: [u8; 188] = cw[..188].try_into().unwrap();
            out.push({
                p[0] = cw[0];
                p
            });
        }
        // descramble from the first inverted sync byte
        let s0 = out.iter().position(|p| p[0] == 0xb8).unwrap();
        let mut ds = Scrambler::new();
        let mut res = Vec::new();
        for (i, p) in out[s0..].iter().enumerate() {
            assert!(good[s0 + i], "RS check failed for packet {i} qam {} rot {rotate} of {}", c.qam, out.len() - s0);
            let mut p = *p;
            ds.process(&mut p);
            res.push(p);
        }
        res
    }

    fn packets(n: usize) -> Vec<[u8; 188]> {
        let mut x = 1u32;
        (0..n)
            .map(|i| {
                let mut p = [0u8; 188];
                p[0] = 0x47;
                p[1] = (i >> 8) as u8 & 0x1f;
                p[2] = i as u8;
                for b in p[3..].iter_mut() {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    *b = x as u8;
                }
                p
            })
            .collect()
    }

    #[test]
    fn loopback_all_constellations_and_rotations() {
        for qam in [16, 64, 128, 256] {
            for rotate in [0, 1, 2, 3] {
                let c = cable(qam, 2, 1);
                let mut md = CableMod::new(&c);
                let pk = packets(220);
                let mut s = Vec::new();
                for p in &pk {
                    md.push_packet(p, &mut s);
                }
                let got = receive(&s, &c, rotate);
                assert!(got.len() > 30, "{qam}");
                // the scrambler restarts every 8 packets, so received packets line up with a multiple of 8
                let off = pk.iter().position(|p| p[3..] == got[0][3..]).expect("first packet found");
                assert_eq!(off % 8, 0);
                for (i, g) in got.iter().enumerate() {
                    assert_eq!(&g[1..], &pk[off + i][1..], "qam {qam} rot {rotate} packet {i}");
                }
            }
        }
    }

    #[test]
    fn rate_and_power() {
        for (l, m) in [(2, 1), (5, 2)] {
            let c = cable(256, l, m);
            let mut md = CableMod::new(&c);
            let mut s = Vec::new();
            let pk = packets(400);
            for p in &pk {
                md.push_packet(p, &mut s);
            }
            // 204 bytes = 204 symbols at 256-QAM, l/m samples each
            let expect = 400.0 * 204.0 * l as f64 / m as f64;
            assert!((s.len() as f64 - expect).abs() < 30.0, "{} vs {expect}", s.len());
            let p: f64 = s[200..].iter().map(|c| c.norm_sqr() as f64).sum::<f64>() / (s.len() - 200) as f64;
            assert!((p - 1.0).abs() < 0.08, "power {p}");
        }
    }
}
