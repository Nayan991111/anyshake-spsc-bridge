//! Streaming STA/LTA characteristic functions and on/off triggering.
//!
//! Both detectors take one characteristic-function input per call. For a
//! single channel pass the filtered sample to [`ClassicStaLta::update`],
//! which squares it; for multi-component energy pass `z^2 + n^2 + e^2` to
//! [`ClassicStaLta::update_energy`].
//!
//! Output conventions follow ObsPy (`classic_sta_lta_py`,
//! `recursive_sta_lta_py`, `trigger_onset`) so results can be checked
//! against it sample for sample. Where ObsPy pads warm-up samples with 0,
//! these types return `None`: no ratio is reported before the long window
//! holds real data, which is what prevents a false trigger at start-up.

/// Neumaier-compensated running sum. Adding and removing millions of terms
/// keeps the error at a few ulps of the current sum instead of letting it
/// grow with the number of updates.
#[derive(Debug, Clone, Copy, Default)]
struct CompensatedSum {
    sum: f64,
    comp: f64,
}

impl CompensatedSum {
    #[inline]
    fn add(&mut self, x: f64) {
        let t = self.sum + x;
        if self.sum.abs() >= x.abs() {
            self.comp += (self.sum - t) + x;
        } else {
            self.comp += (x - t) + self.sum;
        }
        self.sum = t;
    }

    #[inline]
    fn value(&self) -> f64 {
        (self.sum + self.comp).max(0.0)
    }
}

/// Why a detector configuration was rejected.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ConfigError {
    /// Need `1 <= nsta < nlta`.
    Windows {
        /// Short window length in samples.
        nsta: usize,
        /// Long window length in samples.
        nlta: usize,
    },
    /// Need finite `on >= off > 0`.
    Thresholds {
        /// Trigger-on threshold.
        on: f64,
        /// Trigger-off threshold.
        off: f64,
    },
}

impl core::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Windows { nsta, nlta } => {
                write!(f, "need 1 <= nsta < nlta, got nsta={nsta} nlta={nlta}")
            }
            Self::Thresholds { on, off } => write!(f, "need on >= off > 0, got on={on} off={off}"),
        }
    }
}

impl std::error::Error for ConfigError {}

fn check_windows(nsta: usize, nlta: usize) -> Result<(), ConfigError> {
    if nsta >= 1 && nsta < nlta {
        Ok(())
    } else {
        Err(ConfigError::Windows { nsta, nlta })
    }
}

/// Classic (boxcar) STA/LTA: means of the last `nsta` and `nlta` inputs.
///
/// O(1) per sample with one `nlta`-length history buffer allocated up front.
#[derive(Debug, Clone)]
pub struct ClassicStaLta {
    nsta: usize,
    nlta: usize,
    history: Box<[f64]>,
    pos: usize,
    seen: u64,
    sta: CompensatedSum,
    lta: CompensatedSum,
}

impl ClassicStaLta {
    /// Creates a detector with window lengths in samples.
    pub fn new(nsta: usize, nlta: usize) -> Result<Self, ConfigError> {
        check_windows(nsta, nlta)?;
        Ok(Self {
            nsta,
            nlta,
            history: vec![0.0; nlta].into_boxed_slice(),
            pos: 0,
            seen: 0,
            sta: CompensatedSum::default(),
            lta: CompensatedSum::default(),
        })
    }

    /// Feeds one sample (squared internally).
    #[inline]
    pub fn update(&mut self, x: f64) -> Option<f64> {
        self.update_energy(x * x)
    }

    /// Feeds one non-negative energy value.
    #[inline]
    pub fn update_energy(&mut self, e: f64) -> Option<f64> {
        let leaving_lta = self.history[self.pos];
        let sta_idx = (self.pos + self.nlta - self.nsta) % self.nlta;
        let leaving_sta = self.history[sta_idx];
        self.history[self.pos] = e;
        self.pos = if self.pos + 1 == self.nlta {
            0
        } else {
            self.pos + 1
        };

        self.sta.add(e);
        self.lta.add(e);
        // Slots not yet written hold 0.0, so removing them early is a no-op.
        self.sta.add(-leaving_sta);
        self.lta.add(-leaving_lta);
        self.seen += 1;

        if self.seen < self.nlta as u64 {
            return None;
        }
        let sta = self.sta.value() / self.nsta as f64;
        let lta = (self.lta.value() / self.nlta as f64).max(f64::MIN_POSITIVE);
        Some(sta / lta)
    }

    /// Forgets all history, e.g. after a data gap.
    pub fn reset(&mut self) {
        self.history.iter_mut().for_each(|v| *v = 0.0);
        self.pos = 0;
        self.seen = 0;
        self.sta = CompensatedSum::default();
        self.lta = CompensatedSum::default();
    }

    /// Samples still needed before the first ratio is produced.
    pub fn warmup_remaining(&self) -> u64 {
        (self.nlta as u64).saturating_sub(self.seen)
    }
}

/// Recursive (exponentially weighted) STA/LTA after Withers et al. (1998).
///
/// Matches ObsPy's `recursive_sta_lta`, including its convention that the
/// first sample only initialises the recursion.
#[derive(Debug, Clone)]
pub struct RecursiveStaLta {
    csta: f64,
    clta: f64,
    nlta: u64,
    sta: f64,
    lta: f64,
    seen: u64,
}

impl RecursiveStaLta {
    /// Creates a detector with time constants in samples.
    pub fn new(nsta: usize, nlta: usize) -> Result<Self, ConfigError> {
        check_windows(nsta, nlta)?;
        Ok(Self {
            csta: 1.0 / nsta as f64,
            clta: 1.0 / nlta as f64,
            nlta: nlta as u64,
            sta: 0.0,
            lta: f64::MIN_POSITIVE,
            seen: 0,
        })
    }

    /// Feeds one sample (squared internally).
    #[inline]
    pub fn update(&mut self, x: f64) -> Option<f64> {
        self.update_energy(x * x)
    }

    /// Feeds one non-negative energy value.
    #[inline]
    pub fn update_energy(&mut self, e: f64) -> Option<f64> {
        let i = self.seen;
        self.seen += 1;
        if i == 0 {
            return None;
        }
        self.sta = self.csta * e + (1.0 - self.csta) * self.sta;
        self.lta = self.clta * e + (1.0 - self.clta) * self.lta;
        if i < self.nlta {
            None
        } else {
            Some(self.sta / self.lta)
        }
    }

    /// Restarts the recursion.
    pub fn reset(&mut self) {
        self.sta = 0.0;
        self.lta = f64::MIN_POSITIVE;
        self.seen = 0;
    }
}

/// A completed trigger: sample indices of onset and of the last sample at or
/// above the off threshold (inclusive), as in ObsPy's `trigger_onset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trigger {
    /// Index where the ratio first reached the on threshold.
    pub on: u64,
    /// Last index at or above the off threshold.
    pub off: u64,
}

/// Transition reported by [`Hysteresis::update`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transition {
    /// Ratio reached the on threshold at this index.
    On(u64),
    /// Trigger ended.
    Off(Trigger),
}

/// Two-threshold on/off detector over a characteristic function.
#[derive(Debug, Clone)]
pub struct Hysteresis {
    on: f64,
    off: f64,
    active: Option<u64>,
    last_above_off: u64,
}

impl Hysteresis {
    /// Creates a detector; requires `on >= off > 0`.
    pub fn new(on: f64, off: f64) -> Result<Self, ConfigError> {
        if on.is_finite() && off.is_finite() && off > 0.0 && on >= off {
            Ok(Self {
                on,
                off,
                active: None,
                last_above_off: 0,
            })
        } else {
            Err(ConfigError::Thresholds { on, off })
        }
    }

    /// Feeds the ratio for sample `index`; `None` (warm-up) counts as below.
    #[inline]
    pub fn update(&mut self, index: u64, ratio: Option<f64>) -> Option<Transition> {
        let r = ratio.unwrap_or(0.0);
        match self.active {
            None if r >= self.on => {
                self.active = Some(index);
                self.last_above_off = index;
                Some(Transition::On(index))
            }
            None => None,
            Some(_) if r >= self.off => {
                self.last_above_off = index;
                None
            }
            Some(on) => {
                self.active = None;
                Some(Transition::Off(Trigger {
                    on,
                    off: self.last_above_off,
                }))
            }
        }
    }

    /// Closes a trigger still open at end of data.
    pub fn finish(&mut self) -> Option<Trigger> {
        self.active.take().map(|on| Trigger {
            on,
            off: self.last_above_off,
        })
    }

    /// True while a trigger is open.
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn naive_classic(x: &[f64], nsta: usize, nlta: usize) -> Vec<f64> {
        (0..x.len())
            .map(|i| {
                if i + 1 < nlta {
                    return 0.0;
                }
                let s: f64 = x[i + 1 - nsta..=i].iter().map(|v| v * v).sum::<f64>() / nsta as f64;
                let l: f64 = x[i + 1 - nlta..=i].iter().map(|v| v * v).sum::<f64>() / nlta as f64;
                s / l.max(f64::MIN_POSITIVE)
            })
            .collect()
    }

    fn lcg_signal(n: usize) -> Vec<f64> {
        let mut s = 12345u64;
        (0..n)
            .map(|i| {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let u = (s >> 11) as f64 / (1u64 << 53) as f64 - 0.5;
                if (4000..4300).contains(&i) {
                    u * 40.0
                } else {
                    u
                }
            })
            .collect()
    }

    #[test]
    fn no_ratio_before_long_window_fills() {
        // The old implementation returned 10.0 on the very first sample.
        let mut d = ClassicStaLta::new(250, 2500).unwrap();
        for i in 0..2499 {
            assert_eq!(d.update(1420.0), None, "sample {i}");
        }
        let r = d.update(1420.0).unwrap();
        assert!(
            (r - 1.0).abs() < 1e-12,
            "stationary input gives ratio 1, got {r}"
        );
    }

    #[test]
    fn classic_matches_direct_window_sums() {
        let x = lcg_signal(8000);
        let reference = naive_classic(&x, 100, 1000);
        let mut d = ClassicStaLta::new(100, 1000).unwrap();
        for (i, (&xi, &want)) in x.iter().zip(&reference).enumerate() {
            let got = d.update(xi).unwrap_or(0.0);
            assert!(
                (got - want).abs() <= 1e-12 * want.abs().max(1.0),
                "i={i} got {got} want {want}"
            );
        }
    }

    #[test]
    fn compensated_sums_do_not_drift_over_a_day_of_data() {
        // 21.6 M samples = 24 h at 250 SPS. Large then tiny energies stress
        // cancellation; the reported ratio must stay exact for constant input.
        let mut d = ClassicStaLta::new(250, 2500).unwrap();
        for i in 0..21_600_000u64 {
            let x = if (i / 250_000) % 2 == 0 {
                1.0e6
            } else {
                1.0e-3
            };
            d.update(x);
        }
        let mut last = 0.0;
        for _ in 0..2500 {
            last = d.update(1.0e-3).unwrap();
        }
        assert!((last - 1.0).abs() < 1e-9, "drifted to {last}");
    }

    #[test]
    fn recursive_warmup_follows_obspy_convention() {
        let mut d = RecursiveStaLta::new(10, 100).unwrap();
        for i in 0..100 {
            assert_eq!(d.update(1.0), None, "sample {i}");
        }
        assert!(d.update(1.0).is_some());
    }

    #[test]
    fn hysteresis_on_off_and_open_at_end() {
        let mut h = Hysteresis::new(3.0, 1.5).unwrap();
        let cf = [0.5, 3.2, 2.0, 1.6, 1.4, 0.9, 3.5, 2.0];
        let mut events = Vec::new();
        for (i, &v) in cf.iter().enumerate() {
            if let Some(t) = h.update(i as u64, Some(v)) {
                events.push(t);
            }
        }
        assert_eq!(
            events,
            [
                Transition::On(1),
                Transition::Off(Trigger { on: 1, off: 3 }),
                Transition::On(6)
            ]
        );
        assert_eq!(h.finish(), Some(Trigger { on: 6, off: 7 }));
    }

    #[test]
    fn rejects_bad_configs() {
        assert!(ClassicStaLta::new(0, 10).is_err());
        assert!(ClassicStaLta::new(10, 10).is_err());
        assert!(RecursiveStaLta::new(20, 10).is_err());
        assert!(Hysteresis::new(1.0, 2.0).is_err());
        assert!(Hysteresis::new(3.0, 0.0).is_err());
    }
}
