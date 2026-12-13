//! Acceptance gates for a real station: what `examples/station_check`
//! measures on the stream Observer forwards, kept here so the arithmetic is
//! unit-tested.
//!
//! The gravity gate rests on the E-C111G accelerometer scale in
//! [`crate::response::Response::e_c111g_acceleration`], 1670.7030433430377
//! counts/(m/s²) from Observer's own StationXML template, so standard
//! gravity (9.80665 m/s²) is 16 384 counts. A level, working board at rest
//! must show that magnitude across its three accelerometer channels.

/// Standard gravity, m/s².
pub const STANDARD_GRAVITY: f64 = 9.80665;

/// Running statistics of one channel (Welford), exact for any length.
#[derive(Debug, Clone, Default)]
pub struct ChannelStats {
    /// Samples seen.
    pub n: u64,
    mean: f64,
    m2: f64,
    /// Smallest sample.
    pub min: i32,
    /// Largest sample.
    pub max: i32,
}

impl ChannelStats {
    /// Adds samples.
    pub fn push(&mut self, xs: &[i32]) {
        for &x in xs {
            if self.n == 0 {
                self.min = x;
                self.max = x;
            } else {
                self.min = self.min.min(x);
                self.max = self.max.max(x);
            }
            self.n += 1;
            let xf = f64::from(x);
            let d = xf - self.mean;
            self.mean += d / self.n as f64;
            self.m2 += d * (xf - self.mean);
        }
    }

    /// Mean, counts.
    pub fn mean(&self) -> f64 {
        self.mean
    }

    /// Population standard deviation, counts.
    pub fn std(&self) -> f64 {
        if self.n == 0 {
            0.0
        } else {
            (self.m2 / self.n as f64).sqrt()
        }
    }

    /// Largest magnitude seen, counts.
    pub fn peak(&self) -> i64 {
        i64::from(self.min).abs().max(i64::from(self.max).abs())
    }
}

/// Counts per g for an accelerometer with this scale in counts/(m/s²).
pub fn counts_per_g(counts_per_ms2: f64) -> f64 {
    counts_per_ms2 * STANDARD_GRAVITY
}

/// Gravity seen by three accelerometer channels: total magnitude in g, and
/// the angle of the measured vector from the vertical channel's axis in
/// degrees. The angle includes each axis's zero-g offset, so it bounds the
/// tilt only as well as those offsets allow.
pub fn gravity(z: f64, e: f64, n: f64, counts_per_g: f64) -> (f64, f64) {
    let mag = (z * z + e * e + n * n).sqrt();
    let g = mag / counts_per_g;
    let angle = if mag == 0.0 {
        90.0
    } else {
        (z.abs() / mag).clamp(-1.0, 1.0).acos().to_degrees()
    };
    (g, angle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::response::Response;

    #[test]
    fn e_c111g_scale_puts_one_g_at_16384_counts() {
        let c = counts_per_g(Response::e_c111g_acceleration().scale);
        assert!((c - 16_384.0).abs() < 1e-9, "{c}");
    }

    #[test]
    fn gravity_magnitude_and_angle() {
        let c = 16_384.0;
        let (g, a) = gravity(16_384.0, 0.0, 0.0, c);
        assert!((g - 1.0).abs() < 1e-12 && a.abs() < 1e-9);
        let (g, a) = gravity(-16_384.0, 0.0, 0.0, c);
        assert!(
            (g - 1.0).abs() < 1e-12 && a.abs() < 1e-9,
            "sign of Z is irrelevant"
        );
        // 1 degree of tilt about the north axis.
        let t = 1.0f64.to_radians();
        let (g, a) = gravity(c * t.cos(), c * t.sin(), 0.0, c);
        assert!((g - 1.0).abs() < 1e-12 && (a - 1.0).abs() < 1e-9, "{a}");
        // A dead accelerometer reads no gravity.
        assert_eq!(gravity(0.0, 0.0, 0.0, c), (0.0, 90.0));
    }

    #[test]
    fn stats_match_two_pass_values() {
        let xs: Vec<i32> = (0..10_000).map(|i| 16_384 + (i % 7) - 3).collect();
        let mut s = ChannelStats::default();
        s.push(&xs[..3_333]);
        s.push(&xs[3_333..]);
        let n = xs.len() as f64;
        let mean = xs.iter().map(|&x| f64::from(x)).sum::<f64>() / n;
        let var = xs
            .iter()
            .map(|&x| (f64::from(x) - mean).powi(2))
            .sum::<f64>()
            / n;
        assert_eq!(s.n, 10_000);
        assert!((s.mean() - mean).abs() < 1e-9);
        assert!((s.std() - var.sqrt()).abs() < 1e-9);
        assert_eq!((s.min, s.max, s.peak()), (16_381, 16_387, 16_387));
        let mut z = ChannelStats::default();
        z.push(&[i32::MIN, 5]);
        assert_eq!(z.peak(), 2_147_483_648);
    }
}
