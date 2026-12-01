//! Probabilistic power spectral density after McNamara & Buland (2004),
//! reproducing ObsPy's `PPSD` processing step by step:
//!
//! 1. Windows of `ppsd_length` seconds, consecutive windows overlapping by
//!    `overlap` (defaults 3600 s, 0.5).
//! 2. Per window, Welch PSD with `nfft = prev_pow_2(len / 4)`, 75% segment
//!    overlap, linear detrend and a 10% cosine taper per segment.
//! 3. DC dropped; conversion to ground acceleration through the instrument
//!    response; 10·log10 in dB re 1 (m/s²)²/Hz.
//! 4. Smoothing: arithmetic mean of the dB values over full-octave period
//!    bins stepped by 1/8 octave, stored as `f32` as ObsPy does.
//! 5. A histogram over 1 dB bins (-200 to -50 dB by default).
//!
//! Deliberate difference from ObsPy's default: a window containing a data
//! gap is skipped (ObsPy's `skip_on_gaps=True`), never zero-filled.
//!
//! Memory: [`PpsdStream`] holds one window of raw counts as `i32`, i.e.
//! `4 · fs · ppsd_length` bytes per channel (3.6 MB at 250 SPS, 1 h).

use crate::response::Response;
use crate::spectral::{cosine_taper, Welch};

/// PPSD parameters; defaults match ObsPy's.
#[derive(Debug, Clone, PartialEq)]
pub struct PpsdConfig {
    /// Window length in seconds.
    pub ppsd_length_s: f64,
    /// Fractional overlap of consecutive windows.
    pub overlap: f64,
    /// Width of each smoothing bin in octaves.
    pub smoothing_octaves: f64,
    /// Step between smoothing bins in octaves.
    pub step_octaves: f64,
    /// Histogram range and bin width in dB: (min, max, step).
    pub db_bins: (f64, f64, f64),
}

impl Default for PpsdConfig {
    fn default() -> Self {
        Self {
            ppsd_length_s: 3600.0,
            overlap: 0.5,
            smoothing_octaves: 1.0,
            step_octaves: 0.125,
            db_bins: (-200.0, -50.0, 1.0),
        }
    }
}

/// Why a PPSD could not be set up.
#[derive(Debug, Clone, PartialEq)]
pub enum PpsdError {
    /// Window shorter than 8 samples or overlap outside [0, 1).
    BadWindow,
    /// Window step `fs · ppsd_length · (1 − overlap)` is not a whole number
    /// of samples.
    FractionalStep,
}

impl core::fmt::Display for PpsdError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::BadWindow => {
                f.write_str("window must hold at least 8 samples and overlap must be in [0, 1)")
            }
            Self::FractionalStep => f.write_str("window step must be a whole number of samples"),
        }
    }
}

impl std::error::Error for PpsdError {}

/// Largest power of two not above `x`, as ObsPy's `prev_pow_2`.
fn prev_pow_2(x: f64) -> usize {
    let mut p = 1usize;
    while (p * 2) as f64 <= x {
        p *= 2;
    }
    p
}

/// Per-window PPSD engine for one channel.
#[derive(Debug, Clone)]
pub struct Ppsd {
    fs: f64,
    len: usize,
    welch: Welch,
    /// Acceleration power gain per frequency index 1..=nfft/2.
    accel_gain: Box<[f64]>,
    /// Inclusive frequency-index ranges per period bin (ascending period).
    bins: Vec<(usize, usize)>,
    period_centers: Vec<f64>,
    db_edges: Vec<f64>,
    hist: Vec<u64>,
    windows: u64,
    spec: Box<[f64]>,
    scratch: Box<[f64]>,
}

impl Ppsd {
    /// Sets up the engine for sample rate `fs` and the given response.
    pub fn new(fs: f64, response: &Response, cfg: &PpsdConfig) -> Result<Self, PpsdError> {
        let len = (fs * cfg.ppsd_length_s) as usize;
        if len < 8 || !(0.0..1.0).contains(&cfg.overlap) {
            return Err(PpsdError::BadWindow);
        }
        let nfft = prev_pow_2(len as f64 / 4.0);
        let nlap = (0.75 * nfft as f64) as usize;
        let welch = Welch::new(nfft, nlap, cosine_taper(nfft, 0.2));
        let half = nfft / 2;

        // Frequencies exactly as numpy.fft.rfftfreq(nfft, d=1/fs).
        let val = 1.0 / (nfft as f64 * (1.0 / fs));
        let freq = |k: usize| k as f64 * val;
        let accel_gain = (1..=half)
            .map(|k| response.acceleration_power_gain(freq(k)))
            .collect();

        // Periods ascending: index j <-> frequency index half - j.
        let periods: Vec<f64> = (0..half).map(|j| 1.0 / freq(half - j)).collect();
        let (p_min, p_max) = (periods[0], periods[half - 1]);

        // ObsPy _setup_period_binning, same float operations in the same order.
        let step_factor = 2f64.powf(cfg.step_octaves);
        let width_factor = 2f64.powf(cfg.smoothing_octaves);
        let mut left = p_min / width_factor.powf(0.5);
        let mut right = left * width_factor;
        let mut center = (left * right).sqrt();
        let mut edges = vec![(left, right, center)];
        while center < p_max {
            left *= step_factor;
            right = left * width_factor;
            center = (left * right).sqrt();
            edges.push((left, right, center));
        }
        let mut bins = Vec::new();
        let mut period_centers = Vec::new();
        for (l, r, c) in edges
            .into_iter()
            .filter(|(l, r, _)| *r > p_min && *l < p_max)
        {
            let members: Vec<usize> = (0..half)
                .filter(|&j| l <= periods[j] && periods[j] <= r)
                .collect();
            let (lo, hi) = match (members.first(), members.last()) {
                (Some(&a), Some(&b)) => (a, b),
                _ => (1, 0), // empty bin: mean is NaN, as in ObsPy
            };
            bins.push((lo, hi));
            period_centers.push(c);
        }

        let (db_min, db_max, db_step) = cfg.db_bins;
        let nbins = ((db_max - db_min) / db_step) as usize;
        // numpy.linspace(db_min, db_max, nbins + 1)
        let step = (db_max - db_min) / nbins as f64;
        let mut db_edges: Vec<f64> = (0..=nbins).map(|i| db_min + i as f64 * step).collect();
        db_edges[nbins] = db_max;

        Ok(Self {
            fs,
            len,
            welch,
            accel_gain,
            hist: vec![0; period_centers.len() * nbins],
            bins,
            period_centers,
            db_edges,
            windows: 0,
            spec: vec![0.0; half + 1].into(),
            scratch: vec![0.0; half].into(),
        })
    }

    /// Samples per window.
    pub fn window_len(&self) -> usize {
        self.len
    }

    /// FFT segment length.
    pub fn nfft(&self) -> usize {
        self.welch.nfft()
    }

    /// Period-bin centres in seconds, ascending.
    pub fn period_centers(&self) -> &[f64] {
        &self.period_centers
    }

    /// dB bin edges.
    pub fn db_edges(&self) -> &[f64] {
        &self.db_edges
    }

    /// Windows processed so far.
    pub fn windows(&self) -> u64 {
        self.windows
    }

    /// Histogram counts, row-major `[period_bin][db_bin]`.
    pub fn histogram(&self) -> &[u64] {
        &self.hist
    }

    /// Acceleration PSD of one window in dB re 1 (m/s²)²/Hz at full
    /// resolution, ascending period (frequency index `nfft/2` down to 1).
    pub fn psd_db(&mut self, window: &[f64]) -> &[f64] {
        assert_eq!(window.len(), self.len, "window must be ppsd_length long");
        self.welch.psd(window, self.fs, &mut self.spec);
        let half = self.spec.len() - 1;
        for j in 0..half {
            let k = half - j;
            let p = (self.spec[k] / self.accel_gain[k - 1]).max(f64::MIN_POSITIVE);
            self.scratch[j] = 10.0 * p.log10();
        }
        &self.scratch
    }

    /// Processes one window: returns the smoothed PSD per period bin (dB,
    /// `f32` as ObsPy stores it) and adds it to the histogram.
    pub fn process_window(&mut self, window: &[f64]) -> Vec<f32> {
        self.psd_db(window);
        let smoothed: Vec<f32> = self
            .bins
            .iter()
            .map(|&(lo, hi)| {
                if lo > hi {
                    f32::NAN
                } else {
                    let s: f64 = self.scratch[lo..=hi].iter().sum();
                    (s / (hi - lo + 1) as f64) as f32
                }
            })
            .collect();
        let nbins = self.db_edges.len() - 1;
        for (i, &v) in smoothed.iter().enumerate() {
            if v.is_nan() {
                continue;
            }
            let v = f64::from(v);
            // numpy searchsorted(edges, v, side="left") - 1, clamped.
            let idx = self.db_edges.partition_point(|&e| e < v) as isize - 1;
            let idx = idx.clamp(0, nbins as isize - 1) as usize;
            self.hist[i * nbins + idx] += 1;
        }
        self.windows += 1;
        smoothed
    }
}

/// Feeds a continuous sample stream into [`Ppsd`] windows with the
/// configured overlap. Call [`PpsdStream::reset`] at a data gap.
#[derive(Debug, Clone)]
pub struct PpsdStream {
    ppsd: Ppsd,
    fs: f64,
    step: usize,
    /// The current partial window, already as `f64` so a full window is
    /// passed to the engine without a copy: 8 bytes per sample.
    buf: Vec<f64>,
    /// Time of the first sample since the last reset, Unix ms.
    anchor_ms: Option<i64>,
    /// Samples dropped from the front since the last reset.
    consumed: u64,
}

impl PpsdStream {
    /// Creates a stream; the window step must be a whole number of samples.
    pub fn new(fs: f64, response: &Response, cfg: &PpsdConfig) -> Result<Self, PpsdError> {
        let ppsd = Ppsd::new(fs, response, cfg)?;
        let step_f = fs * cfg.ppsd_length_s * (1.0 - cfg.overlap);
        if (step_f - step_f.round()).abs() > 1e-9 || step_f < 1.0 {
            return Err(PpsdError::FractionalStep);
        }
        let len = ppsd.window_len();
        Ok(Self {
            fs,
            step: step_f.round() as usize,
            buf: Vec::with_capacity(len),
            anchor_ms: None,
            consumed: 0,
            ppsd,
        })
    }

    /// Appends samples; returns the smoothed PSD of every window completed.
    pub fn push(&mut self, samples: &[i32]) -> Vec<Vec<f32>> {
        self.push_timed(0, samples)
            .into_iter()
            .map(|(_, p)| p)
            .collect()
    }

    /// Like [`PpsdStream::push`], with `t0_ms` the time of `samples[0]`;
    /// returns each completed window with its start time, Unix ms. Only the
    /// first block after a reset sets the time base: the caller guarantees
    /// contiguity and calls [`PpsdStream::reset`] at a gap.
    pub fn push_timed(&mut self, t0_ms: i64, samples: &[i32]) -> Vec<(i64, Vec<f32>)> {
        if samples.is_empty() {
            return Vec::new();
        }
        let anchor = *self.anchor_ms.get_or_insert(t0_ms);
        let len = self.ppsd.window_len();
        let mut done = Vec::new();
        let mut rest = samples;
        while !rest.is_empty() {
            let take = (len - self.buf.len()).min(rest.len());
            self.buf.extend(rest[..take].iter().map(|&v| f64::from(v)));
            rest = &rest[take..];
            if self.buf.len() == len {
                let start = anchor + (self.consumed as f64 * 1000.0 / self.fs).round() as i64;
                done.push((start, self.ppsd.process_window(&self.buf)));
                self.buf.drain(..self.step);
                self.consumed += self.step as u64;
            }
        }
        done
    }

    /// Discards the partial window, e.g. at a gap.
    pub fn reset(&mut self) {
        self.buf.clear();
        self.anchor_ms = None;
        self.consumed = 0;
    }

    /// Sample rate this stream was built for.
    pub fn sample_rate(&self) -> f64 {
        self.fs
    }

    /// The underlying engine (histogram, bins).
    pub fn ppsd(&self) -> &Ppsd {
        &self.ppsd
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfft_and_binning_follow_obspy_for_one_hour_at_250_sps() {
        let p = Ppsd::new(250.0, &Response::e_c111g_velocity(), &PpsdConfig::default()).unwrap();
        assert_eq!(p.window_len(), 900_000);
        assert_eq!(p.nfft(), 131_072);
        let c = p.period_centers();
        assert!(c
            .windows(2)
            .all(|w| (w[1] / w[0] - 2f64.powf(0.125)).abs() < 1e-12));
    }

    #[test]
    fn stream_windows_overlap_and_reset_at_gaps() {
        let cfg = PpsdConfig {
            ppsd_length_s: 60.0,
            ..PpsdConfig::default()
        };
        let mut s = PpsdStream::new(100.0, &Response::e_c111g_velocity(), &cfg).unwrap();
        let x: Vec<i32> = (0..18_000).map(|i| ((i * 7919) % 2001) - 1000).collect();
        // 180 s of data, 60 s windows, 30 s step: windows at 0, 30, ..., 120 s.
        assert_eq!(s.push(&x).len(), 5);
        s.reset();
        assert_eq!(s.push(&x[..5_999]).len(), 0, "a gap restarts the window");
        assert_eq!(s.push(&x[..1]).len(), 1);
        assert_eq!(s.ppsd().windows(), 6);
    }

    #[test]
    fn window_start_times_follow_the_samples_across_a_reset() {
        let cfg = PpsdConfig {
            ppsd_length_s: 60.0,
            ..PpsdConfig::default()
        };
        let mut s = PpsdStream::new(250.0, &Response::e_c111g_velocity(), &cfg).unwrap();
        let x: Vec<i32> = (0..25).map(|i| (i * 37) % 11 - 5).collect();
        let mut starts = Vec::new();
        // 100 s in 100 ms blocks from t = 1000 ms: windows at 0, 30 s.
        for k in 0..1000i64 {
            starts.extend(s.push_timed(1000 + 100 * k, &x).into_iter().map(|(t, _)| t));
        }
        assert_eq!(starts, [1000, 31_000]);
        // After a reset the next block sets a new time base.
        s.reset();
        starts.clear();
        for k in 0..600i64 {
            starts.extend(
                s.push_timed(500_000 + 100 * k, &x)
                    .into_iter()
                    .map(|(t, _)| t),
            );
        }
        assert_eq!(starts, [500_000]);
    }

    #[test]
    fn rejects_bad_configs() {
        let r = Response::e_c111g_velocity();
        assert!(Ppsd::new(
            100.0,
            &r,
            &PpsdConfig {
                overlap: 1.0,
                ..PpsdConfig::default()
            }
        )
        .is_err());
        assert!(PpsdStream::new(
            3.0,
            &r,
            &PpsdConfig {
                ppsd_length_s: 3.0,
                ..PpsdConfig::default()
            }
        )
        .is_err());
    }
}
