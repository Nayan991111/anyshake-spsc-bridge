//! Instrument responses as analog poles and zeros (Laplace, rad/s).
//!
//! The AnyShake Explorer E-C111G constants below are copied from the
//! StationXML template AnyShake Observer ships for that model
//! (`pkg/metadata/library/E-C111G`, Observer commit `1b42816`):
//!
//! * velocity channels `EH?`: zeros {0, 0}; poles −2.2211060060879837 ±
//!   2.221776881419294j (0.500 Hz, damping 0.707) and −169.64600329384882
//!   (27.0 Hz); normalisation A0 = 171.99852139050935 at 4.5 Hz; sensor
//!   100 V/(m/s) × datalogger 858 993 458.8 counts/V = 8.5899345880e10
//!   counts/(m/s);
//! * accelerometer channels `EN?`: flat, 1670.7030433430377 counts/(m/s²).

/// Minimal complex number for response evaluation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct C64 {
    /// Real part.
    pub re: f64,
    /// Imaginary part.
    pub im: f64,
}

impl C64 {
    /// Builds `re + i im`.
    pub const fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }

    fn sub(self, o: Self) -> Self {
        Self::new(self.re - o.re, self.im - o.im)
    }

    fn mul(self, o: Self) -> Self {
        Self::new(
            self.re * o.re - self.im * o.im,
            self.re * o.im + self.im * o.re,
        )
    }

    fn norm_sqr(self) -> f64 {
        self.re * self.re + self.im * self.im
    }
}

/// Physical quantity the sensor responds to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputUnit {
    /// Ground velocity, m/s.
    Velocity,
    /// Ground acceleration, m/s².
    Acceleration,
}

/// `H(s) = scale * prod(s - z) / prod(s - p)`, counts per input unit.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    /// What `H` takes as input.
    pub input: InputUnit,
    /// A0 times the overall sensitivity.
    pub scale: f64,
    /// Zeros, rad/s.
    pub zeros: Vec<C64>,
    /// Poles, rad/s.
    pub poles: Vec<C64>,
}

impl Response {
    /// E-C111G velocity channel (`EHZ`, `EHE`, `EHN`).
    pub fn e_c111g_velocity() -> Self {
        let (pr, pi) = (-2.2211060060879837, 2.221776881419294);
        Self {
            input: InputUnit::Velocity,
            scale: 171.99852139050935 * 85_899_345_880.0,
            zeros: vec![C64::new(0.0, 0.0), C64::new(0.0, 0.0)],
            poles: vec![
                C64::new(pr, pi),
                C64::new(pr, -pi),
                C64::new(-169.64600329384882, 0.0),
            ],
        }
    }

    /// E-C111G accelerometer channel (`ENZ`, `ENE`, `ENN`).
    pub fn e_c111g_acceleration() -> Self {
        Self {
            input: InputUnit::Acceleration,
            scale: 1670.7030433430377,
            zeros: vec![],
            poles: vec![],
        }
    }

    /// `|H(2 pi i f)|^2` in the sensor's own input unit.
    pub fn power_gain(&self, f: f64) -> f64 {
        let s = C64::new(0.0, 2.0 * core::f64::consts::PI * f);
        let num = self
            .zeros
            .iter()
            .fold(C64::new(self.scale, 0.0), |acc, z| acc.mul(s.sub(*z)));
        let den = self
            .poles
            .iter()
            .fold(C64::new(1.0, 0.0), |acc, p| acc.mul(s.sub(*p)));
        num.norm_sqr() / den.norm_sqr()
    }

    /// `|H|^2` re-expressed for ground acceleration input, counts² per
    /// (m/s²)², so that `acceleration PSD = counts PSD / gain`.
    pub fn acceleration_power_gain(&self, f: f64) -> f64 {
        match self.input {
            InputUnit::Acceleration => self.power_gain(f),
            InputUnit::Velocity => {
                let w = 2.0 * core::f64::consts::PI * f;
                self.power_gain(f) / (w * w)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e_c111g_velocity_metadata_is_self_consistent() {
        // The StationXML sensitivity is quoted at 4.5 Hz, where A0 must make
        // the pole-zero stage unity.
        let r = Response::e_c111g_velocity();
        let at_45 = (r.power_gain(4.5) / (85_899_345_880.0f64).powi(2)).sqrt();
        assert!((at_45 - 1.0).abs() < 2e-8, "|H(4.5 Hz)| / S = {at_45}");
        let w0 = (r.poles[0].re.powi(2) + r.poles[0].im.powi(2)).sqrt();
        assert!(
            (w0 / (2.0 * core::f64::consts::PI) - 0.5).abs() < 1e-6,
            "corner 0.5 Hz"
        );
        assert!((-r.poles[0].re / w0 - 0.707).abs() < 1e-6, "damping 0.707");
        assert!(
            (169.64600329384882 / (2.0 * core::f64::consts::PI) - 27.0).abs() < 1e-6,
            "27 Hz pole"
        );
    }

    #[test]
    fn velocity_response_is_flat_in_the_passband_and_rolls_off_outside() {
        let r = Response::e_c111g_velocity();
        let s2 = (85_899_345_880.0f64).powi(2);
        for f in [2.0, 4.5, 10.0] {
            let db = 10.0 * (r.power_gain(f) / s2).log10();
            assert!(db.abs() < 0.5, "{f} Hz: {db} dB");
        }
        // Second-order high-pass: -40 dB/decade below 0.5 Hz.
        let db_005 = 10.0 * (r.power_gain(0.05) / s2).log10();
        assert!((-40.5..-39.0).contains(&db_005), "0.05 Hz: {db_005} dB");
    }

    #[test]
    fn accelerometer_power_gain_is_flat() {
        let r = Response::e_c111g_acceleration();
        let s2 = 1670.7030433430377f64.powi(2);
        for f in [0.01, 1.0, 50.0] {
            assert!((r.acceleration_power_gain(f) / s2 - 1.0).abs() < 1e-15);
        }
    }
}
