//! Outer and inner channel coding: energy dispersal, RS(204,188),
//! Forney convolutional interleaver, K=7 convolutional code with puncturing.

use super::params::CodeRate;

/// Transport stream energy dispersal (randomiser), EN 300 744 4.3.1.
/// PRBS 1 + x^14 + x^15, reinitialised every 8 packets.
pub struct Scrambler {
    reg: u16,
    pkt: usize,
}

impl Default for Scrambler {
    fn default() -> Self {
        Self::new()
    }
}

impl Scrambler {
    pub fn new() -> Self {
        Scrambler { reg: 0, pkt: 0 }
    }
    fn clock_byte(&mut self) -> u8 {
        let mut out = 0u8;
        for _ in 0..8 {
            let fb = ((self.reg >> 13) ^ (self.reg >> 14)) & 1;
            self.reg = ((self.reg << 1) | fb) & 0x7fff;
            out = (out << 1) | fb as u8;
        }
        out
    }
    /// Scramble one 188-byte packet in place (sync byte must be 0x47).
    /// The same operation descrambles.
    pub fn process(&mut self, p: &mut [u8; 188]) {
        if self.pkt == 0 {
            // "100101010000000" loaded into stages 1..15
            self.reg = 0x00a9;
            p[0] = !p[0];
        } else {
            // PRBS keeps running during the other 7 sync bytes, output disabled
            self.clock_byte();
        }
        for b in p[1..].iter_mut() {
            *b ^= self.clock_byte();
        }
        self.pkt = (self.pkt + 1) % 8;
    }
}

/// GF(256) with primitive polynomial x^8+x^4+x^3+x^2+1.
pub struct Gf {
    pub exp: [u8; 512],
    pub log: [u8; 256],
}

impl Gf {
    pub fn new() -> Self {
        let mut exp = [0u8; 512];
        let mut log = [0u8; 256];
        let mut x: u16 = 1;
        for i in 0..255 {
            exp[i] = x as u8;
            log[x as usize] = i as u8;
            x <<= 1;
            if x & 0x100 != 0 {
                x ^= 0x11d;
            }
        }
        for i in 255..512 {
            exp[i] = exp[i - 255];
        }
        Gf { exp, log }
    }
    #[inline]
    pub fn mul(&self, a: u8, b: u8) -> u8 {
        if a == 0 || b == 0 {
            0
        } else {
            self.exp[self.log[a as usize] as usize + self.log[b as usize] as usize]
        }
    }
}

impl Default for Gf {
    fn default() -> Self {
        Self::new()
    }
}

/// Shortened Reed-Solomon RS(204,188,t=8).
pub struct ReedSolomon {
    gf: Gf,
    /// generator coefficients g[0..=16], g[16] = 1
    g: [u8; 17],
}

impl Default for ReedSolomon {
    fn default() -> Self {
        Self::new()
    }
}

impl ReedSolomon {
    pub fn new() -> Self {
        let gf = Gf::new();
        // g(x) = prod_{i=0}^{15} (x + a^i)
        let mut g = [0u8; 17];
        g[0] = 1;
        for i in 0..16 {
            let root = gf.exp[i];
            // multiply by (x + root)
            let mut ng = [0u8; 17];
            for j in 0..17 {
                if g[j] == 0 {
                    continue;
                }
                if j + 1 < 17 {
                    ng[j + 1] ^= g[j];
                }
                ng[j] ^= gf.mul(g[j], root);
            }
            g = ng;
        }
        ReedSolomon { gf, g }
    }

    pub fn encode(&self, msg: &[u8; 188], out: &mut [u8; 204]) {
        let mut r = [0u8; 16]; // r[i] = coefficient of x^i
        for &b in msg.iter() {
            let fb = b ^ r[15];
            for i in (1..16).rev() {
                r[i] = r[i - 1] ^ self.gf.mul(fb, self.g[i]);
            }
            r[0] = self.gf.mul(fb, self.g[0]);
        }
        out[..188].copy_from_slice(msg);
        for i in 0..16 {
            out[188 + i] = r[15 - i];
        }
    }

    /// Returns true if all 16 syndromes are zero.
    pub fn check(&self, cw: &[u8; 204]) -> bool {
        (0..16).all(|i| {
            let a = self.gf.exp[i];
            cw.iter().fold(0u8, |acc, &c| self.gf.mul(acc, a) ^ c) == 0
        })
    }
}

/// Forney convolutional byte interleaver, I = 12, M = 17.
pub struct OuterInterleaver {
    fifos: Vec<Vec<u8>>,
    pos: Vec<usize>,
    branch: usize,
    deinterleave: bool,
}

impl OuterInterleaver {
    pub fn new(deinterleave: bool) -> Self {
        let fifos: Vec<Vec<u8>> = (0..12)
            .map(|j| {
                let d = if deinterleave { 11 - j } else { j };
                vec![0u8; d * 17]
            })
            .collect();
        OuterInterleaver { fifos, pos: vec![0; 12], branch: 0, deinterleave }
    }
    #[inline]
    pub fn push(&mut self, b: u8) -> u8 {
        let j = self.branch;
        self.branch = (self.branch + 1) % 12;
        let f = &mut self.fifos[j];
        if f.is_empty() {
            return b;
        }
        let p = self.pos[j];
        let out = f[p];
        f[p] = b;
        self.pos[j] = (p + 1) % f.len();
        let _ = self.deinterleave;
        out
    }
}

/// Rate 1/2, K = 7 mother code (G1 = 171o -> X, G2 = 133o -> Y) with puncturing.
pub struct ConvEncoder {
    state: u8,
    px: &'static [u8],
    py: &'static [u8],
    phase: usize,
}

impl ConvEncoder {
    pub fn new(rate: CodeRate) -> Self {
        let (px, py) = rate.puncture();
        ConvEncoder { state: 0, px, py, phase: 0 }
    }
    /// Encode one byte (MSB first), pushing punctured output bits into `out`.
    #[inline]
    pub fn push_byte(&mut self, byte: u8, out: &mut Vec<u8>) {
        for i in (0..8).rev() {
            let u = (byte >> i) & 1;
            let reg = (u << 6) | self.state;
            let x = ((reg & 0o171).count_ones() & 1) as u8;
            let y = ((reg & 0o133).count_ones() & 1) as u8;
            self.state = reg >> 1;
            if self.px[self.phase] == 1 {
                out.push(x);
            }
            if self.py[self.phase] == 1 {
                out.push(y);
            }
            self.phase = (self.phase + 1) % self.px.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prbs_first_bits() {
        // EN 300 744: first PRBS output bits after init are 0000 0011 ...
        let mut s = Scrambler::new();
        let mut p = [0u8; 188];
        p[0] = 0x47;
        s.process(&mut p);
        assert_eq!(p[0], 0xb8);
        assert_eq!(p[1], 0b0000_0011);
    }

    #[test]
    fn scrambler_period_is_1503_bytes() {
        let mut a = Scrambler::new();
        let mut pk = Vec::new();
        for _ in 0..16 {
            let mut p = [0u8; 188];
            p[0] = 0x47;
            a.process(&mut p);
            pk.push(p);
        }
        assert_eq!(pk[0], pk[8]);
        assert_eq!(pk[3], pk[11]);
    }

    #[test]
    fn rs_codeword_has_zero_syndromes() {
        let rs = ReedSolomon::new();
        let mut m = [0u8; 188];
        for (i, b) in m.iter_mut().enumerate() {
            *b = (i * 37 + 11) as u8;
        }
        let mut cw = [0u8; 204];
        rs.encode(&m, &mut cw);
        assert!(rs.check(&cw));
        cw[100] ^= 1;
        assert!(!rs.check(&cw));
    }

    #[test]
    fn outer_interleaver_roundtrip() {
        let mut i = OuterInterleaver::new(false);
        let mut d = OuterInterleaver::new(true);
        let n = 204 * 30;
        let out: Vec<u8> = (0..n).map(|k| d.push(i.push((k % 251) as u8))).collect();
        let delay = 11 * 17 * 12;
        for k in delay..n {
            assert_eq!(out[k], ((k - delay) % 251) as u8);
        }
    }
}
