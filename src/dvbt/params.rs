//! DVB-T transmission parameters (ETSI EN 300 744).

use anyhow::{bail, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    K2,
    K8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Constellation {
    Qpsk,
    Qam16,
    Qam64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeRate {
    R1_2,
    R2_3,
    R3_4,
    R5_6,
    R7_8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guard {
    G1_32,
    G1_16,
    G1_8,
    G1_4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bandwidth {
    Mhz6,
    Mhz7,
    Mhz8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Params {
    pub mode: Mode,
    pub constellation: Constellation,
    pub code_rate: CodeRate,
    pub guard: Guard,
    pub bandwidth: Bandwidth,
    /// Cell id signalled in TPS (None = not signalled).
    pub cell_id: Option<u16>,
    /// DVB-C instead of DVB-T (the OFDM fields above are then unused)
    pub cable: Option<Cable>,
}

/// DVB-C (EN 300 429) settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Cable {
    /// 16, 64, 128 or 256
    pub qam: u32,
    /// symbols per second
    pub symbol_rate: f64,
    /// output samples per symbol = l / m
    pub l: usize,
    pub m: usize,
}

pub const CABLE_QAMS: [u32; 4] = [16, 64, 128, 256];

impl Cable {
    pub fn bits(&self) -> u32 {
        (self.qam as f64).log2() as u32
    }
    /// occupied bandwidth (roll-off 0.15)
    pub fn bandwidth_hz(&self) -> f64 {
        self.symbol_rate * 1.15
    }
}

impl Default for Params {
    fn default() -> Self {
        Params {
            mode: Mode::K8,
            constellation: Constellation::Qam64,
            code_rate: CodeRate::R2_3,
            guard: Guard::G1_32,
            bandwidth: Bandwidth::Mhz8,
            cell_id: None,
            cable: None,
        }
    }
}

impl Mode {
    pub fn parse(s: &str) -> Result<Self> {
        Ok(match s.to_ascii_lowercase().as_str() {
            "2k" => Mode::K2,
            "8k" => Mode::K8,
            _ => bail!("mode must be 2k or 8k"),
        })
    }
}
impl Constellation {
    pub fn parse(s: &str) -> Result<Self> {
        Ok(match s.to_ascii_lowercase().replace('-', "").as_str() {
            "qpsk" => Constellation::Qpsk,
            "16qam" | "qam16" => Constellation::Qam16,
            "64qam" | "qam64" => Constellation::Qam64,
            _ => bail!("constellation must be qpsk, 16qam or 64qam"),
        })
    }
    /// Bits per cell (v).
    pub fn bits(self) -> usize {
        match self {
            Constellation::Qpsk => 2,
            Constellation::Qam16 => 4,
            Constellation::Qam64 => 6,
        }
    }
    pub fn tps(self) -> u8 {
        match self {
            Constellation::Qpsk => 0,
            Constellation::Qam16 => 1,
            Constellation::Qam64 => 2,
        }
    }
}
impl CodeRate {
    pub fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "1/2" => CodeRate::R1_2,
            "2/3" => CodeRate::R2_3,
            "3/4" => CodeRate::R3_4,
            "5/6" => CodeRate::R5_6,
            "7/8" => CodeRate::R7_8,
            _ => bail!("code rate must be 1/2, 2/3, 3/4, 5/6 or 7/8"),
        })
    }
    /// (numerator, denominator)
    pub fn ratio(self) -> (usize, usize) {
        match self {
            CodeRate::R1_2 => (1, 2),
            CodeRate::R2_3 => (2, 3),
            CodeRate::R3_4 => (3, 4),
            CodeRate::R5_6 => (5, 6),
            CodeRate::R7_8 => (7, 8),
        }
    }
    pub fn tps(self) -> u8 {
        match self {
            CodeRate::R1_2 => 0,
            CodeRate::R2_3 => 1,
            CodeRate::R3_4 => 2,
            CodeRate::R5_6 => 3,
            CodeRate::R7_8 => 4,
        }
    }
    /// Puncturing patterns (X, Y) over one period, EN 300 744 table 2.
    pub fn puncture(self) -> (&'static [u8], &'static [u8]) {
        match self {
            CodeRate::R1_2 => (&[1], &[1]),
            CodeRate::R2_3 => (&[1, 0], &[1, 1]),
            CodeRate::R3_4 => (&[1, 0, 1], &[1, 1, 0]),
            CodeRate::R5_6 => (&[1, 0, 1, 0, 1], &[1, 1, 0, 1, 0]),
            CodeRate::R7_8 => (&[1, 0, 0, 0, 1, 0, 1], &[1, 1, 1, 1, 0, 1, 0]),
        }
    }
}
impl Guard {
    pub fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "1/32" => Guard::G1_32,
            "1/16" => Guard::G1_16,
            "1/8" => Guard::G1_8,
            "1/4" => Guard::G1_4,
            _ => bail!("guard interval must be 1/32, 1/16, 1/8 or 1/4"),
        })
    }
    pub fn divisor(self) -> usize {
        match self {
            Guard::G1_32 => 32,
            Guard::G1_16 => 16,
            Guard::G1_8 => 8,
            Guard::G1_4 => 4,
        }
    }
    pub fn tps(self) -> u8 {
        match self {
            Guard::G1_32 => 0,
            Guard::G1_16 => 1,
            Guard::G1_8 => 2,
            Guard::G1_4 => 3,
        }
    }
}
impl Bandwidth {
    pub fn parse_mhz(m: u32) -> Result<Self> {
        Ok(match m {
            6 => Bandwidth::Mhz6,
            7 => Bandwidth::Mhz7,
            8 => Bandwidth::Mhz8,
            _ => bail!("bandwidth must be 6, 7 or 8 MHz"),
        })
    }
    pub fn mhz(self) -> u32 {
        match self {
            Bandwidth::Mhz6 => 6,
            Bandwidth::Mhz7 => 7,
            Bandwidth::Mhz8 => 8,
        }
    }
}

impl Params {
    pub fn fft_len(&self) -> usize {
        match self.mode {
            Mode::K2 => 2048,
            Mode::K8 => 8192,
        }
    }
    /// Kmax (Kmin = 0).
    pub fn kmax(&self) -> usize {
        match self.mode {
            Mode::K2 => 1704,
            Mode::K8 => 6816,
        }
    }
    pub fn data_carriers(&self) -> usize {
        match self.mode {
            Mode::K2 => 1512,
            Mode::K8 => 6048,
        }
    }
    pub fn guard_len(&self) -> usize {
        self.fft_len() / self.guard.divisor()
    }
    pub fn symbol_len(&self) -> usize {
        self.fft_len() + self.guard_len()
    }
    /// Complex sample rate in Hz: 8/7 * bandwidth (64/7 MHz for 8 MHz).
    pub fn sample_rate(&self) -> f64 {
        if let Some(c) = &self.cable {
            return c.symbol_rate * c.l as f64 / c.m as f64;
        }
        8.0e6 * self.bandwidth.mhz() as f64 / 7.0
    }
    /// Coded bits per OFDM symbol.
    pub fn bits_per_symbol(&self) -> usize {
        self.data_carriers() * self.constellation.bits()
    }
    /// Useful TS bitrate in bit/s (the rate the input mux must run at).
    pub fn ts_bitrate(&self) -> f64 {
        if let Some(c) = &self.cable {
            return c.symbol_rate * c.bits() as f64 * 188.0 / 204.0;
        }
        let (n, d) = self.code_rate.ratio();
        let bits_per_sym = self.bits_per_symbol() as f64 * n as f64 / d as f64 * 188.0 / 204.0;
        bits_per_sym * self.sample_rate() / self.symbol_len() as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bitrate_8k_64qam_23_132() {
        let p = Params::default();
        let r = p.ts_bitrate();
        assert!((r - 24_128_342.0).abs() < 5.0, "{r}");
    }
}
