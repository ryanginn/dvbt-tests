//! Inner interleaving, QAM mapping, frame structure (pilots + TPS) and OFDM.

use super::params::{Constellation, Mode, Params};
use num_complex::Complex32;

const CONTINUAL_2K: [usize; 45] = [
    0, 48, 54, 87, 141, 156, 192, 201, 255, 279, 282, 333, 432, 450, 483, 525, 531, 618, 636, 714,
    759, 765, 780, 804, 873, 888, 918, 939, 942, 969, 984, 1050, 1101, 1107, 1110, 1137, 1140,
    1146, 1206, 1269, 1323, 1377, 1491, 1683, 1704,
];
const TPS_2K: [usize; 17] = [
    34, 50, 209, 346, 413, 569, 595, 688, 790, 901, 1073, 1219, 1262, 1286, 1469, 1594, 1687,
];
/// TPS sync words for odd (1,3) and even (2,4) frames, s1..s16.
const TPS_SYNC: [u16; 2] = [0b0011010111101110, 0b1100101000010001];

/// Bit-interleaver demux tables (non-hierarchical): input bit di -> sub-stream e.
fn demux_table(c: Constellation) -> &'static [usize] {
    match c {
        Constellation::Qpsk => &[0, 1],
        Constellation::Qam16 => &[0, 2, 1, 3],
        Constellation::Qam64 => &[0, 2, 4, 1, 3, 5],
    }
}
const BIT_IL_OFFSET: [usize; 6] = [0, 63, 105, 42, 21, 84];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CarrierKind {
    Data,
    Pilot,
    Tps,
}

/// Static tables for one parameter set.
pub struct FrameTables {
    pub kmax: usize,
    pub nfft: usize,
    /// w_k reference PRBS for k = 0..=kmax
    pub wk: Vec<u8>,
    /// carrier kind for each of the 4 scattered-pilot phases
    pub kinds: [Vec<CarrierKind>; 4],
    /// data carrier indices for each phase
    pub data_idx: [Vec<usize>; 4],
    pub tps_idx: Vec<usize>,
    /// symbol interleaver permutation H(q)
    pub h: Vec<usize>,
}

impl FrameTables {
    pub fn new(p: &Params) -> Self {
        let kmax = p.kmax();
        let nfft = p.fft_len();
        // w_k: PRBS x^11 + x^2 + 1, initialised to all ones
        let mut wk = Vec::with_capacity(kmax + 1);
        let mut reg: u16 = 0x7ff;
        for _ in 0..=kmax {
            wk.push((reg & 1) as u8);
            let nb = (reg ^ (reg >> 2)) & 1;
            reg = (reg >> 1) | (nb << 10);
        }
        let reps = if p.mode == Mode::K8 { 4 } else { 1 };
        let mut continual = vec![false; kmax + 1];
        let mut tps = vec![false; kmax + 1];
        for r in 0..reps {
            for &c in CONTINUAL_2K.iter() {
                continual[c + 1704 * r] = true;
            }
            for &c in TPS_2K.iter() {
                tps[c + 1704 * r] = true;
            }
        }
        let tps_idx: Vec<usize> = (0..=kmax).filter(|&k| tps[k]).collect();
        let mut kinds: [Vec<CarrierKind>; 4] = Default::default();
        let mut data_idx: [Vec<usize>; 4] = Default::default();
        for ph in 0..4 {
            for k in 0..=kmax {
                let scattered = k >= 3 * ph && (k - 3 * ph) % 12 == 0;
                let kind = if tps[k] {
                    CarrierKind::Tps
                } else if scattered || continual[k] {
                    CarrierKind::Pilot
                } else {
                    CarrierKind::Data
                };
                if kind == CarrierKind::Data {
                    data_idx[ph].push(k);
                }
                kinds[ph].push(kind);
            }
            assert_eq!(data_idx[ph].len(), p.data_carriers(), "data carrier count");
        }
        FrameTables { kmax, nfft, wk, kinds, data_idx, tps_idx, h: symbol_permutation(p) }
    }
}

/// Symbol interleaver H(q), EN 300 744 4.3.4.2.
fn symbol_permutation(p: &Params) -> Vec<usize> {
    let (nr, mmax, nmax) = match p.mode {
        Mode::K2 => (11usize, 2048usize, 1512usize),
        Mode::K8 => (13, 8192, 6048),
    };
    // bit permutation: R'_i bit position (from MSB nr-2 down to 0) -> R_i bit position
    let perm: &[usize] = match p.mode {
        Mode::K2 => &[0, 7, 5, 1, 8, 2, 6, 9, 3, 4],
        Mode::K8 => &[5, 11, 3, 0, 10, 8, 6, 9, 2, 4, 1, 7],
    };
    let nb = nr - 1;
    let mut h = Vec::with_capacity(nmax);
    let mut rp: u32 = 0;
    for i in 0..mmax {
        if i < 2 {
            rp = 0;
        } else if i == 2 {
            rp = 1;
        } else {
            let bit = |x: u32, n: usize| (x >> n) & 1;
            let nbit = match p.mode {
                Mode::K2 => bit(rp, 0) ^ bit(rp, 3),
                Mode::K8 => bit(rp, 0) ^ bit(rp, 1) ^ bit(rp, 4) ^ bit(rp, 6),
            };
            rp = (rp >> 1) | (nbit << (nb - 1));
        }
        let mut r: u32 = 0;
        for (j, &dst) in perm.iter().enumerate() {
            let src = nb - 1 - j;
            r |= ((rp >> src) & 1) << dst;
        }
        let hq = ((i % 2) << (nr - 1)) as u32 + r;
        if (hq as usize) < nmax {
            h.push(hq as usize);
        }
    }
    assert_eq!(h.len(), nmax);
    h
}

/// TPS BCH(67,53): parity for s1..s53 (bit 0 of input = s1 at index 0).
fn tps_bch(bits: &[u8]) -> [u8; 14] {
    const G: u32 = 0x4377; // x^14+x^9+x^8+x^6+x^5+x^4+x^2+x+1
    let mut r: u32 = 0;
    for &b in bits {
        let fb = ((r >> 13) & 1) ^ b as u32;
        r = (r << 1) & 0x3fff;
        if fb != 0 {
            r ^= G & 0x3fff;
        }
    }
    let mut out = [0u8; 14];
    for i in 0..14 {
        out[i] = ((r >> (13 - i)) & 1) as u8;
    }
    out
}

/// Builds the 68 TPS bits for frame index m (0..3 in the superframe).
pub fn tps_bits(p: &Params, m: usize) -> [u8; 68] {
    let mut s = [0u8; 68];
    let mut put = |start: usize, n: usize, v: u32| {
        for i in 0..n {
            s[start + i] = ((v >> (n - 1 - i)) & 1) as u8;
        }
    };
    put(1, 16, TPS_SYNC[m % 2] as u32);
    put(17, 6, if p.cell_id.is_some() { 0b011111 } else { 0b010111 });
    put(23, 2, m as u32);
    put(25, 2, p.constellation.tps() as u32);
    put(27, 3, 0); // non-hierarchical
    put(30, 3, p.code_rate.tps() as u32);
    put(33, 3, 0); // LP code rate: unused
    put(36, 2, p.guard.tps() as u32);
    put(38, 2, if p.mode == Mode::K8 { 1 } else { 0 });
    if let Some(cid) = p.cell_id {
        let byte = if m % 2 == 0 { cid >> 8 } else { cid & 0xff };
        put(40, 8, byte as u32);
    }
    let par = tps_bch(&s[1..54]);
    s[54..68].copy_from_slice(&par);
    s
}

pub fn qam_norm(c: Constellation) -> f32 {
    match c {
        Constellation::Qpsk => (2.0f32).sqrt(),
        Constellation::Qam16 => (10.0f32).sqrt(),
        Constellation::Qam64 => (42.0f32).sqrt(),
    }
}

/// Map v bits (y0..y_{v-1}) to an un-normalised constellation point.
#[inline]
pub fn map_cell(c: Constellation, y: &[u8]) -> (f32, f32) {
    let s = |b: u8| 1.0 - 2.0 * b as f32;
    match c {
        Constellation::Qpsk => (s(y[0]), s(y[1])),
        Constellation::Qam16 => (s(y[0]) * (2.0 + s(y[2])), s(y[1]) * (2.0 + s(y[3]))),
        Constellation::Qam64 => (
            s(y[0]) * (4.0 + s(y[2]) * (2.0 + s(y[4]))),
            s(y[1]) * (4.0 + s(y[3]) * (2.0 + s(y[5]))),
        ),
    }
}

/// Bit interleave + demux one OFDM symbol worth of bits -> symbol words y' (v bits each).
pub fn bit_interleave(c: Constellation, bits: &[u8], ndata: usize, out: &mut Vec<u8>) {
    let v = c.bits();
    let tab = demux_table(c);
    let mut inv = [0usize; 6];
    for (di, &e) in tab.iter().enumerate() {
        inv[e] = di;
    }
    out.clear();
    out.resize(ndata * v, 0);
    // b[e][w] sub-stream e, position w ; output a_e(w) = b_e(H_e(w)) per 126-bit block
    for blk in 0..ndata / 126 {
        for w in 0..126 {
            for e in 0..v {
                let src_w = (w + BIT_IL_OFFSET[e]) % 126;
                // bit at sub-stream e position (blk*126 + src_w) came from group g = that position,
                // index within group di where tab[di] == e
                let g = blk * 126 + src_w;
                out[(blk * 126 + w) * v + e] = bits[g * v + inv[e]];
            }
        }
    }
}

pub fn bit_deinterleave(c: Constellation, ywords: &[u8], ndata: usize, out: &mut Vec<u8>) {
    let v = c.bits();
    let tab = demux_table(c);
    out.clear();
    out.resize(ndata * v, 0);
    for blk in 0..ndata / 126 {
        for w in 0..126 {
            for e in 0..v {
                let src_w = (w + BIT_IL_OFFSET[e]) % 126;
                let g = blk * 126 + src_w;
                let di = tab.iter().position(|&x| x == e).unwrap();
                out[g * v + di] = ywords[(blk * 126 + w) * v + e];
            }
        }
    }
}

/// Builds frequency-domain OFDM symbols from coded bits.
pub struct SymbolBuilder {
    pub p: Params,
    pub t: FrameTables,
    /// symbol index within frame (0..67)
    pub l: usize,
    /// frame index within superframe (0..3)
    pub m: usize,
    tps: [u8; 68],
    tps_state: Vec<f32>,
    ywords: Vec<u8>,
    yperm: Vec<u8>,
}

impl SymbolBuilder {
    pub fn new(p: &Params) -> Self {
        let t = FrameTables::new(p);
        let n_tps = t.tps_idx.len();
        SymbolBuilder {
            p: p.clone(),
            tps: tps_bits(p, 0),
            t,
            l: 0,
            m: 0,
            tps_state: vec![0.0; n_tps],
            ywords: Vec::new(),
            yperm: Vec::new(),
        }
    }

    /// `bits` must hold exactly bits_per_symbol coded bits. Writes kmax+1 carriers.
    pub fn build(&mut self, bits: &[u8], carriers: &mut [Complex32]) {
        let p = &self.p;
        let c = p.constellation;
        let v = c.bits();
        let nd = p.data_carriers();
        bit_interleave(c, bits, nd, &mut self.ywords);
        // symbol interleaver
        self.yperm.clear();
        self.yperm.resize(nd * v, 0);
        let h = &self.t.h;
        for q in 0..nd {
            let (dst, src) = if self.l % 2 == 0 { (h[q], q) } else { (q, h[q]) };
            self.yperm[dst * v..dst * v + v].copy_from_slice(&self.ywords[src * v..src * v + v]);
        }
        let norm = 1.0 / qam_norm(c);
        let ph = self.l % 4;
        let kinds = &self.t.kinds[ph];
        let mut q = 0;
        let mut ti = 0;
        if self.l == 0 {
            self.tps = tps_bits(p, self.m);
        }
        let tbit = self.tps[self.l];
        for k in 0..=self.t.kmax {
            carriers[k] = match kinds[k] {
                CarrierKind::Data => {
                    let (re, im) = map_cell(c, &self.yperm[q * v..q * v + v]);
                    q += 1;
                    Complex32::new(re * norm, im * norm)
                }
                CarrierKind::Pilot => {
                    Complex32::new(4.0 / 3.0 * 2.0 * (0.5 - self.t.wk[k] as f32), 0.0)
                }
                CarrierKind::Tps => {
                    let val = if self.l == 0 {
                        2.0 * (0.5 - self.t.wk[k] as f32)
                    } else if tbit == 1 {
                        -self.tps_state[ti]
                    } else {
                        self.tps_state[ti]
                    };
                    self.tps_state[ti] = val;
                    ti += 1;
                    Complex32::new(val, 0.0)
                }
            };
        }
        self.l += 1;
        if self.l == 68 {
            self.l = 0;
            self.m = (self.m + 1) % 4;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permutation_is_bijective() {
        for mode in [Mode::K2, Mode::K8] {
            let p = Params { mode, ..Default::default() };
            let h = symbol_permutation(&p);
            let mut seen = vec![false; h.len()];
            for &x in &h {
                assert!(!seen[x]);
                seen[x] = true;
            }
        }
    }

    #[test]
    fn tables_build() {
        for mode in [Mode::K2, Mode::K8] {
            let p = Params { mode, ..Default::default() };
            let t = FrameTables::new(&p);
            assert_eq!(t.tps_idx.len(), if mode == Mode::K2 { 17 } else { 68 });
        }
    }

    #[test]
    fn bch_codeword_divisible() {
        let p = Params::default();
        let s = tps_bits(&p, 0);
        // full codeword s1..s67 must be divisible by g(x)
        let mut r: u32 = 0;
        for &b in &s[1..68] {
            r = (r << 1) | b as u32;
            if r & 0x4000 != 0 {
                r ^= 0x4377;
            }
        }
        assert_eq!(r, 0);
    }

    #[test]
    fn bit_interleave_roundtrip() {
        for c in [Constellation::Qpsk, Constellation::Qam16, Constellation::Qam64] {
            let nd = 1512;
            let bits: Vec<u8> = (0..nd * c.bits()).map(|i| ((i * 7919) % 3 % 2) as u8).collect();
            let mut y = Vec::new();
            let mut back = Vec::new();
            bit_interleave(c, &bits, nd, &mut y);
            bit_deinterleave(c, &y, nd, &mut back);
            assert_eq!(bits, back);
        }
    }
}
