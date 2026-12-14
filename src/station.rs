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

/// Fixed-memory histogram of whole-millisecond values in
/// `[-range_ms, range_ms]`, so percentiles over a run of days need no
/// per-packet storage (one 1 ms bucket per value, 8 bytes each). Values
/// outside the range are counted, never dropped, and the smallest and
/// largest values are kept exactly.
#[derive(Debug, Clone)]
pub struct MsHistogram {
    range: i64,
    counts: Vec<u64>,
    below: u64,
    above: u64,
    n: u64,
    min: i64,
    max: i64,
}

/// A percentile from [`MsHistogram::quantile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quantile {
    /// The exact nearest-rank value, in ms.
    Exact(i64),
    /// The rank falls among values below `-range_ms`.
    BelowRange,
    /// The rank falls among values above `range_ms`.
    AboveRange,
}

impl MsHistogram {
    /// An empty histogram covering `[-range_ms, range_ms]`.
    pub fn new(range_ms: i64) -> Self {
        let range = range_ms.max(0);
        Self {
            range,
            counts: vec![0; (2 * range + 1) as usize],
            below: 0,
            above: 0,
            n: 0,
            min: i64::MAX,
            max: i64::MIN,
        }
    }

    /// Adds one value.
    pub fn push(&mut self, v: i64) {
        self.n += 1;
        self.min = self.min.min(v);
        self.max = self.max.max(v);
        if v < -self.range {
            self.below += 1;
        } else if v > self.range {
            self.above += 1;
        } else {
            self.counts[(v + self.range) as usize] += 1;
        }
    }

    /// Values added.
    pub fn len(&self) -> u64 {
        self.n
    }

    /// True if nothing was added.
    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// Smallest and largest values added, exactly.
    pub fn min_max(&self) -> Option<(i64, i64)> {
        (self.n > 0).then_some((self.min, self.max))
    }

    /// Nearest-rank percentile: the smallest value with at least
    /// `ceil(q * n)` values at or below it, for `q` in `(0, 1]`.
    pub fn quantile(&self, q: f64) -> Option<Quantile> {
        if self.n == 0 || !(q > 0.0 && q <= 1.0) {
            return None;
        }
        let rank = ((q * self.n as f64).ceil() as u64).clamp(1, self.n);
        if rank <= self.below {
            return Some(Quantile::BelowRange);
        }
        let mut seen = self.below;
        for (i, &c) in self.counts.iter().enumerate() {
            seen += c;
            if seen >= rank {
                return Some(Quantile::Exact(i as i64 - self.range));
            }
        }
        Some(Quantile::AboveRange)
    }
}

impl std::fmt::Display for Quantile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Quantile::Exact(v) => write!(f, "{v}"),
            Quantile::BelowRange => write!(f, "below range"),
            Quantile::AboveRange => write!(f, "above range"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_quantiles_match_sorted_nearest_rank() {
        let mut h = MsHistogram::new(1_000);
        let mut xs = Vec::new();
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..20_011 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let v = (x % 1_801) as i64 - 900;
            h.push(v);
            xs.push(v);
        }
        xs.sort_unstable();
        for q in [0.000_01, 0.01, 0.25, 0.5, 0.9, 0.99, 0.999, 1.0] {
            let rank = ((q * xs.len() as f64).ceil() as usize).clamp(1, xs.len());
            assert_eq!(h.quantile(q), Some(Quantile::Exact(xs[rank - 1])), "q={q}");
        }
        assert_eq!(h.min_max(), Some((xs[0], xs[xs.len() - 1])));
        assert_eq!(h.len(), 20_011);
    }

    #[test]
    fn histogram_out_of_range_is_counted_not_dropped() {
        let mut h = MsHistogram::new(10);
        assert_eq!(h.quantile(0.5), None);
        for v in [-50, 0, 1, 2, 300] {
            h.push(v);
        }
        assert_eq!(h.len(), 5);
        assert_eq!(h.min_max(), Some((-50, 300)));
        assert_eq!(h.quantile(0.2), Some(Quantile::BelowRange));
        assert_eq!(h.quantile(0.5), Some(Quantile::Exact(1)));
        assert_eq!(h.quantile(1.0), Some(Quantile::AboveRange));
        assert_eq!(h.quantile(0.0), None);
        assert_eq!(h.quantile(1.5), None);
    }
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
