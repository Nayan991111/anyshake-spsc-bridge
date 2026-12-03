//! Per-channel waveform continuity audit.
//!
//! Observer stamps each packet with the UTC time of its first sample,
//! truncated to whole milliseconds. Packet `k + 1` is contiguous with packet
//! `k` when it starts `n_k / fs` seconds later. Comparisons are done in exact
//! integer units of `ms * fs`, so no floating-point tolerance creeps in. The
//! slack allowed is the 1 ms timestamp truncation or half a sample, whichever
//! is larger: a stamp exactly half a sample off counts as contiguous, so the
//! firmware's own 2 ms interval tolerance (`PACKET_INTERVAL_TOLERANCE_MS`)
//! never reads as a one-sample gap at 250 SPS.
//!
//! At sample rates above 500 SPS a one-sample gap is no longer than the
//! truncation error and cannot be told apart from jitter; such rates are
//! reported as [`Continuity::Unresolvable`] rather than guessed.

/// Result of checking one packet against its predecessor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Continuity {
    /// First packet seen on this channel (or first after a rate change).
    First,
    /// Starts exactly where the previous packet ended.
    Contiguous,
    /// Samples are missing before this packet.
    Gap {
        /// Number of missing samples.
        samples: i64,
    },
    /// This packet repeats samples already received.
    Overlap {
        /// Number of repeated samples.
        samples: i64,
    },
    /// Sample rate changed; tracking restarted.
    RateChange,
    /// Sample rate too high to resolve single-sample gaps from ms stamps.
    Unresolvable,
}

/// Running continuity state and totals for one channel.
#[derive(Debug, Clone, Default)]
pub struct ContinuityTracker {
    expected_next: Option<(i128, u32)>, // (next start in ms*fs units, fs)
    /// Packets checked.
    pub packets: u64,
    /// Samples received.
    pub samples: u64,
    /// Gap events.
    pub gaps: u64,
    /// Total missing samples.
    pub missing_samples: u64,
    /// Overlap events.
    pub overlaps: u64,
}

impl ContinuityTracker {
    /// Records a packet of `n` samples starting at `t0_ms` at `fs` SPS.
    pub fn observe(&mut self, t0_ms: i64, fs: u32, n: usize) -> Continuity {
        self.packets += 1;
        self.samples += n as u64;
        let fs_i = i128::from(fs);
        let start = i128::from(t0_ms) * fs_i; // ms * fs
        let next = start + 1000 * n as i128;

        let verdict = match self.expected_next {
            None => Continuity::First,
            Some((_, prev_fs)) if prev_fs != fs => Continuity::RateChange,
            Some(_) if fs > 500 => Continuity::Unresolvable,
            Some((expected, _)) => {
                // Offset in ms*fs units; one sample is 1000 units.
                let delta = start - expected;
                if delta.abs() < fs_i || delta.abs() <= 500 {
                    // Within the 1 ms truncation or half a sample.
                    Continuity::Contiguous
                } else {
                    // Round to the nearest whole sample.
                    let samples = ((delta.abs() + 500) / 1000) as i64;
                    if samples == 0 {
                        Continuity::Contiguous
                    } else if delta > 0 {
                        self.gaps += 1;
                        self.missing_samples += samples as u64;
                        Continuity::Gap { samples }
                    } else {
                        self.overlaps += 1;
                        Continuity::Overlap { samples }
                    }
                }
            }
        };
        self.expected_next = Some((next, fs));
        verdict
    }

    /// Fraction of expected samples actually received, in `[0, 1]`.
    pub fn completeness(&self) -> f64 {
        let expected = self.samples + self.missing_samples;
        if expected == 0 {
            1.0
        } else {
            self.samples as f64 / expected as f64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contiguous_packets_at_common_rates() {
        for (fs, n) in [
            (250u32, 25usize),
            (100, 10),
            (200, 20),
            (50, 5),
            (125, 13),
            (250, 250),
        ] {
            let mut t = ContinuityTracker::default();
            let period_ms = 1000.0 * n as f64 / fs as f64;
            assert_eq!(t.observe(1_000_000, fs, n), Continuity::First);
            for k in 1..1000 {
                // Observer truncates the true start time to whole ms.
                let ts = 1_000_000 + (k as f64 * period_ms).floor() as i64;
                assert_eq!(
                    t.observe(ts, fs, n),
                    Continuity::Contiguous,
                    "fs={fs} n={n} k={k}"
                );
            }
            assert_eq!(t.gaps, 0);
        }
    }

    #[test]
    fn detects_exact_gap_and_overlap_sizes() {
        let mut t = ContinuityTracker::default();
        t.observe(0, 250, 25); // covers 0..100 ms
        assert_eq!(t.observe(100, 250, 25), Continuity::Contiguous);
        // Next should start at 200 ms; one packet (25 samples) is missing.
        assert_eq!(t.observe(300, 250, 25), Continuity::Gap { samples: 25 });
        // Single-sample gap: 4 ms at 250 SPS.
        assert_eq!(t.observe(404, 250, 25), Continuity::Gap { samples: 1 });
        // Resent packet.
        assert_eq!(t.observe(404, 250, 25), Continuity::Overlap { samples: 25 });
        assert_eq!(t.gaps, 2);
        assert_eq!(t.missing_samples, 26);
        assert_eq!(t.overlaps, 1);
    }

    #[test]
    fn firmware_interval_tolerance_is_not_a_gap() {
        // The firmware feeds its watchdog while consecutive stamps differ
        // from the interval by at most 2 ms: half a sample at 250 SPS.
        let mut t = ContinuityTracker::default();
        t.observe(0, 250, 25);
        assert_eq!(t.observe(102, 250, 25), Continuity::Contiguous);
        assert_eq!(t.observe(200, 250, 25), Continuity::Contiguous);
        // 3 ms is closer to one sample than to none.
        assert_eq!(t.observe(303, 250, 25), Continuity::Gap { samples: 1 });
        assert_eq!(t.observe(400, 250, 25), Continuity::Overlap { samples: 1 });
    }

    #[test]
    fn rate_change_and_unresolvable() {
        let mut t = ContinuityTracker::default();
        t.observe(0, 100, 10);
        assert_eq!(t.observe(100, 250, 25), Continuity::RateChange);
        let mut hi = ContinuityTracker::default();
        hi.observe(0, 1000, 100);
        assert_eq!(hi.observe(101, 1000, 100), Continuity::Unresolvable);
    }

    #[test]
    fn completeness_ratio() {
        let mut t = ContinuityTracker::default();
        t.observe(0, 250, 250);
        t.observe(2000, 250, 250); // one second (250 samples) missing
        assert!((t.completeness() - 500.0 / 750.0).abs() < 1e-12);
    }
}
