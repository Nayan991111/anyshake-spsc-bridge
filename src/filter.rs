//! Causal IIR filters as cascaded second-order sections (SOS).
//!
//! Butterworth sections are obtained by the bilinear transform with the cutoff
//! prewarped, `K = tan(pi * fc / fs)`, so the -3 dB point lands exactly on
//! `fc`. Section `k` of an order-`n` design has quality factor
//! `Q_k = 1 / (2 sin((2k + 1) pi / (2n)))`. Each section runs in transposed
//! direct form II, which keeps the poles of a 0.5 Hz high-pass at 250 SPS
//! (`|1 - p| ~ 6e-3`) well conditioned in `f64`.
//!
//! These filters are for the real-time trigger path only. They are causal and
//! therefore not zero-phase, and they must not be applied before PPSD
//! estimation, where a high-pass would bias power at the 0.5 Hz band edge.

use core::f64::consts::PI;

/// One normalised (a0 = 1) second-order section.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Biquad {
    /// Numerator `b0, b1, b2`.
    pub b: [f64; 3],
    /// Denominator `a1, a2` (`a0 = 1`).
    pub a: [f64; 2],
}

impl Biquad {
    /// Complex response `H(e^{jw})` at `f` Hz for sample rate `fs`, as (re, im).
    pub fn response(&self, f: f64, fs: f64) -> (f64, f64) {
        let w = 2.0 * PI * f / fs;
        let (c1, s1) = (w.cos(), -w.sin());
        let (c2, s2) = ((2.0 * w).cos(), -(2.0 * w).sin());
        let num = (
            self.b[0] + self.b[1] * c1 + self.b[2] * c2,
            self.b[1] * s1 + self.b[2] * s2,
        );
        let den = (
            1.0 + self.a[0] * c1 + self.a[1] * c2,
            self.a[0] * s1 + self.a[1] * s2,
        );
        let d = den.0 * den.0 + den.1 * den.1;
        (
            (num.0 * den.0 + num.1 * den.1) / d,
            (num.1 * den.0 - num.0 * den.1) / d,
        )
    }
}

/// Filter type for [`butterworth`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Band {
    /// Pass frequencies above the cutoff.
    HighPass,
    /// Pass frequencies below the cutoff.
    LowPass,
}

/// Why a design was rejected.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DesignError {
    /// Order must be at least 1.
    ZeroOrder,
    /// Frequency must satisfy `0 < f < fs / 2`.
    FrequencyOutOfRange {
        /// Requested frequency in Hz.
        f: f64,
        /// Sample rate in Hz.
        fs: f64,
    },
    /// Quality factor must be positive and finite.
    BadQ,
}

impl core::fmt::Display for DesignError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::ZeroOrder => f.write_str("filter order must be at least 1"),
            Self::FrequencyOutOfRange { f: hz, fs } => {
                write!(
                    f,
                    "frequency {hz} Hz must lie strictly between 0 and fs/2 = {} Hz",
                    fs / 2.0
                )
            }
            Self::BadQ => f.write_str("Q must be positive and finite"),
        }
    }
}

impl std::error::Error for DesignError {}

fn check_freq(f: f64, fs: f64) -> Result<(), DesignError> {
    if f.is_finite() && fs.is_finite() && f > 0.0 && f < fs / 2.0 {
        Ok(())
    } else {
        Err(DesignError::FrequencyOutOfRange { f, fs })
    }
}

/// Designs an order-`order` Butterworth filter with cutoff `fc` Hz.
pub fn butterworth(order: usize, band: Band, fc: f64, fs: f64) -> Result<Vec<Biquad>, DesignError> {
    if order == 0 {
        return Err(DesignError::ZeroOrder);
    }
    check_freq(fc, fs)?;
    let k = (PI * fc / fs).tan();
    let k2 = k * k;
    let mut sections = Vec::with_capacity(order.div_ceil(2));
    for i in 0..order / 2 {
        let q = 1.0 / (2.0 * ((2 * i + 1) as f64 * PI / (2 * order) as f64).sin());
        let norm = 1.0 / (1.0 + k / q + k2);
        let a = [2.0 * (k2 - 1.0) * norm, (1.0 - k / q + k2) * norm];
        let b = match band {
            Band::HighPass => [norm, -2.0 * norm, norm],
            Band::LowPass => [k2 * norm, 2.0 * k2 * norm, k2 * norm],
        };
        sections.push(Biquad { b, a });
    }
    if order % 2 == 1 {
        let norm = 1.0 / (1.0 + k);
        let a = [(k - 1.0) * norm, 0.0];
        let b = match band {
            Band::HighPass => [norm, -norm, 0.0],
            Band::LowPass => [k * norm, k * norm, 0.0],
        };
        sections.push(Biquad { b, a });
    }
    Ok(sections)
}

/// Second-order notch at `f0` Hz with quality factor `q` (bandwidth `f0/q`),
/// identical to `scipy.signal.iirnotch`.
pub fn notch(f0: f64, q: f64, fs: f64) -> Result<Biquad, DesignError> {
    check_freq(f0, fs)?;
    if !(q.is_finite() && q > 0.0) {
        return Err(DesignError::BadQ);
    }
    let w0 = 2.0 * PI * f0 / fs;
    let beta = (w0 / q / 2.0).tan();
    let gain = 1.0 / (1.0 + beta);
    let c = w0.cos();
    Ok(Biquad {
        b: [gain, -2.0 * gain * c, gain],
        a: [-2.0 * gain * c, 2.0 * gain - 1.0],
    })
}

/// Notches at the mains fundamental and every harmonic below Nyquist.
pub fn mains_notches(mains_hz: f64, q: f64, fs: f64) -> Result<Vec<Biquad>, DesignError> {
    let mut out = Vec::new();
    let mut h = 1.0;
    while h * mains_hz < fs / 2.0 {
        out.push(notch(h * mains_hz, q, fs)?);
        h += 1.0;
    }
    Ok(out)
}

/// A running cascade of biquads with its own state.
#[derive(Debug, Clone)]
pub struct Sos {
    sections: Vec<Biquad>,
    state: Vec<[f64; 2]>,
}

impl Sos {
    /// Builds a cascade with zeroed state.
    pub fn new(sections: Vec<Biquad>) -> Self {
        let state = vec![[0.0; 2]; sections.len()];
        Self { sections, state }
    }

    /// Filters one sample.
    #[inline]
    pub fn process(&mut self, x: f64) -> f64 {
        let mut v = x;
        for (s, z) in self.sections.iter().zip(self.state.iter_mut()) {
            let y = s.b[0] * v + z[0];
            z[0] = s.b[1] * v - s.a[0] * y + z[1];
            z[1] = s.b[2] * v - s.a[1] * y;
            v = y;
        }
        v
    }

    /// Clears the state, e.g. after a data gap.
    pub fn reset(&mut self) {
        self.state.iter_mut().for_each(|z| *z = [0.0; 2]);
    }

    /// Sections in cascade order.
    pub fn sections(&self) -> &[Biquad] {
        &self.sections
    }

    /// Magnitude of the cascade response at `f` Hz.
    pub fn magnitude(&self, f: f64, fs: f64) -> f64 {
        let (mut re, mut im) = (1.0, 0.0);
        for s in &self.sections {
            let (r, i) = s.response(f, fs);
            (re, im) = (re * r - im * i, re * i + im * r);
        }
        re.hypot(im)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 250.0;

    fn db(x: f64) -> f64 {
        20.0 * x.log10()
    }

    #[test]
    fn highpass_has_minus_3db_at_cutoff_and_80db_per_decade() {
        let hp = Sos::new(butterworth(4, Band::HighPass, 0.5, FS).unwrap());
        assert!((db(hp.magnitude(0.5, FS)) + 3.0103).abs() < 1e-3);
        assert!(
            db(hp.magnitude(20.0, FS)).abs() < 1e-6,
            "flat in the trigger band"
        );
        // Order 4: one decade below fc is about -80 dB (analog asymptote).
        let stop = db(hp.magnitude(0.05, FS));
        assert!((-80.5..-79.5).contains(&stop), "got {stop} dB at 0.05 Hz");
    }

    #[test]
    fn lowpass_and_odd_order() {
        let lp = Sos::new(butterworth(3, Band::LowPass, 20.0, FS).unwrap());
        assert_eq!(lp.sections().len(), 2);
        assert!((db(lp.magnitude(20.0, FS)) + 3.0103).abs() < 1e-3);
        assert!((lp.magnitude(0.01, FS) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn notch_nulls_mains_and_spares_neighbours() {
        let n = Sos::new(mains_notches(50.0, 30.0, FS).unwrap());
        assert_eq!(
            n.sections().len(),
            2,
            "50 and 100 Hz lie below the 125 Hz Nyquist"
        );
        assert!(n.magnitude(50.0, FS) < 1e-9);
        assert!(n.magnitude(100.0, FS) < 1e-9);
        assert!(db(n.magnitude(10.0, FS)).abs() < 0.01);
    }

    #[test]
    fn high_pass_removes_dc_step() {
        let mut hp = Sos::new(butterworth(4, Band::HighPass, 0.5, FS).unwrap());
        let mut last = 0.0;
        for _ in 0..(FS as usize * 60) {
            last = hp.process(10_000.0);
        }
        assert!(last.abs() < 1e-3, "residual {last}");
    }

    #[test]
    fn rejects_bad_designs() {
        assert_eq!(
            butterworth(0, Band::HighPass, 1.0, FS),
            Err(DesignError::ZeroOrder)
        );
        assert!(butterworth(4, Band::HighPass, 125.0, FS).is_err());
        assert!(notch(50.0, 0.0, FS).is_err());
        assert!(notch(0.0, 30.0, FS).is_err());
    }
}
