//! Horizontal-to-vertical spectral ratio (Nakamura) with the SESAME (2004)
//! peak criteria.
//!
//! Per window of three components (north, east, vertical):
//! linear detrend, Tukey taper, zero-padded FFT amplitude spectra, the two
//! horizontals combined (geometric mean by default), each spectrum smoothed
//! with the Konno and Ohmachi (1998) window at a fixed set of centre
//! frequencies, and the ratio H/V taken after smoothing. Across windows the
//! curve is treated as lognormal: the mean curve is the geometric mean and
//! the spread is the standard deviation of ln(H/V) with n - 1 in the
//! denominator. The peak of a curve is its highest strict local maximum
//! (a plateau counts at its middle sample; the end points never count).
//!
//! These conventions are those of SESAME (2004) and the hvsrpy package
//! (Vantassel, 2.1.0), against which `tests/hvsr_reference.rs` checks this
//! module window by window. Konno-Ohmachi smoothing is truncated at
//! |b log10(f/fc)| <= 3 by default, as hvsrpy does; [`HvsrConfig::truncation`]
//! set to `None` uses the whole window.
//!
//! References: Konno, K. and Ohmachi, T. (1998), BSSA 88(1), 228-241.
//! SESAME (2004), Guidelines for the implementation of the H/V spectral
//! ratio technique on ambient vibrations, European project
//! EVG1-CT-2000-00026, deliverable D23.12.

use crate::spectral::{detrend_linear, Fft};

/// How the two horizontal amplitude spectra are combined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Horizontal {
    /// sqrt(N E), hvsrpy's default.
    GeometricMean,
    /// sqrt((N² + E²) / 2).
    QuadraticMean,
    /// (N + E) / 2.
    ArithmeticMean,
    /// sqrt(N² + E²).
    TotalEnergy,
}

impl Horizontal {
    fn combine(self, n: f64, e: f64) -> f64 {
        match self {
            Horizontal::GeometricMean => (n * e).sqrt(),
            Horizontal::QuadraticMean => ((n * n + e * e) / 2.0).sqrt(),
            Horizontal::ArithmeticMean => (n + e) / 2.0,
            Horizontal::TotalEnergy => (n * n + e * e).sqrt(),
        }
    }
}

/// Processing settings.
#[derive(Clone, Debug, PartialEq)]
pub struct HvsrConfig {
    /// Tukey taper parameter: fraction of the window that is tapered,
    /// half at each end (0 rectangular, 1 Hann).
    pub taper: f64,
    /// Konno-Ohmachi bandwidth coefficient b.
    pub bandwidth: f64,
    /// Smoothing window truncated where |b log10(f/fc)| exceeds this;
    /// `None` keeps the whole window.
    pub truncation: Option<f64>,
    /// Centre frequencies of the output curve, Hz, increasing.
    pub frequencies: Vec<f64>,
    /// Horizontal combination.
    pub horizontal: Horizontal,
    /// The FFT length is the smallest power of two strictly greater than
    /// the window length, and at least this.
    pub min_fft_len: usize,
}

impl Default for HvsrConfig {
    /// Tukey 0.1, b = 40 truncated at 3, 200 frequencies log-spaced from
    /// 0.1 to 50 Hz, geometric mean, FFT length at least 2^15.
    fn default() -> Self {
        HvsrConfig {
            taper: 0.1,
            bandwidth: 40.0,
            truncation: Some(3.0),
            frequencies: geomspace(0.1, 50.0, 200),
            horizontal: Horizontal::GeometricMean,
            min_fft_len: 1 << 15,
        }
    }
}

/// `n` values from `a` to `b` with a constant ratio, end points exact.
pub fn geomspace(a: f64, b: f64, n: usize) -> Vec<f64> {
    assert!(a > 0.0 && b > 0.0 && n >= 2);
    let (la, lb) = (a.ln(), b.ln());
    let mut v: Vec<f64> = (0..n)
        .map(|i| (la + (lb - la) * i as f64 / (n - 1) as f64).exp())
        .collect();
    v[0] = a;
    v[n - 1] = b;
    v
}

/// The Tukey (tapered cosine) window of `m` points, as `scipy.signal.windows.tukey`.
pub fn tukey(m: usize, alpha: f64) -> Vec<f64> {
    if m == 0 {
        return Vec::new();
    }
    if m == 1 || alpha <= 0.0 {
        return vec![1.0; m];
    }
    if alpha >= 1.0 {
        // Hann.
        return (0..m)
            .map(|n| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * n as f64 / (m - 1) as f64).cos())
            .collect();
    }
    let span = (m - 1) as f64;
    let width = (alpha * span / 2.0).floor() as usize;
    let pi = std::f64::consts::PI;
    (0..m)
        .map(|n| {
            let x = n as f64;
            if n <= width {
                0.5 * (1.0 + (pi * (-1.0 + 2.0 * x / alpha / span)).cos())
            } else if n >= m - width - 1 {
                0.5 * (1.0 + (pi * (-2.0 / alpha + 1.0 + 2.0 * x / alpha / span)).cos())
            } else {
                1.0
            }
        })
        .collect()
}

/// The Konno and Ohmachi (1998) window,
/// `[sin(b log10(f/fc)) / (b log10(f/fc))]^4`, equal to 1 within 1e-6 Hz
/// of `fc`.
pub fn konno_ohmachi(f: f64, fc: f64, b: f64) -> f64 {
    if (f - fc).abs() < 1e-6 {
        return 1.0;
    }
    let x = b * (f / fc).log10();
    let q = x.sin() / x;
    let q2 = q * q;
    q2 * q2
}

/// Konno-Ohmachi weights from the FFT bins to each centre frequency,
/// stored sparsely: for centre `k`, bins `start[k]..start[k] + w[k].len()`.
#[derive(Clone, Debug)]
struct Smoother {
    start: Vec<usize>,
    weights: Vec<Vec<f64>>,
}

impl Smoother {
    fn new(nfft: usize, fs: f64, cfg: &HvsrConfig) -> Self {
        let nbins = nfft / 2 + 1;
        let df = fs / nfft as f64;
        let b = cfg.bandwidth;
        let mut start = Vec::with_capacity(cfg.frequencies.len());
        let mut weights = Vec::with_capacity(cfg.frequencies.len());
        let limits = cfg
            .truncation
            .map(|t| (10f64.powf(-t / b), 10f64.powf(t / b)));
        for &fc in &cfg.frequencies {
            let mut first = None;
            let mut w = Vec::new();
            for i in 0..nbins {
                let f = i as f64 * df;
                let r = f / fc;
                let outside = limits.is_some_and(|(lo, hi)| r > hi || r < lo);
                if f < 1e-6 || outside {
                    if first.is_some() {
                        break; // the window covers one contiguous run of bins
                    }
                    continue;
                }
                first.get_or_insert(i);
                w.push(konno_ohmachi(f, fc, b));
            }
            start.push(first.unwrap_or(0));
            weights.push(w);
        }
        Smoother { start, weights }
    }

    /// Weighted mean of `spec` at each centre frequency (0 if no bin falls
    /// inside the window).
    fn apply(&self, spec: &[f64], out: &mut [f64]) {
        for ((o, &s), w) in out.iter_mut().zip(&self.start).zip(&self.weights) {
            let (mut num, mut den) = (0.0, 0.0);
            for (j, &wt) in w.iter().enumerate() {
                num += wt * spec[s + j];
                den += wt;
            }
            *o = if den > 0.0 { num / den } else { 0.0 };
        }
    }
}

/// Smallest power of two strictly greater than `n`, and at least `min`.
pub fn fft_len(n: usize, min: usize) -> usize {
    let mut p = min.next_power_of_two().max(1);
    while p <= n {
        p *= 2;
    }
    p
}

/// Per-window H/V computation for a fixed window length and sample rate.
#[derive(Debug)]
pub struct Hvsr {
    cfg: HvsrConfig,
    fs: f64,
    len: usize,
    nfft: usize,
    fft: Fft,
    taper: Vec<f64>,
    smoother: Smoother,
    re: Vec<f64>,
    im: Vec<f64>,
    tmp: Vec<f64>,
    amp: [Vec<f64>; 3],
}

impl Hvsr {
    /// Engine for windows of `len` samples at `fs` Hz.
    pub fn new(fs: f64, len: usize, cfg: &HvsrConfig) -> Result<Self, String> {
        if fs.is_nan() || fs <= 0.0 || len < 2 {
            return Err(format!("invalid window: {len} samples at {fs} Hz"));
        }
        if !(0.0..=1.0).contains(&cfg.taper) || cfg.bandwidth.is_nan() || cfg.bandwidth <= 0.0 {
            return Err("taper must be in [0, 1] and bandwidth positive".into());
        }
        if cfg.frequencies.is_empty()
            || cfg.frequencies.windows(2).any(|w| w[1] <= w[0])
            || cfg.frequencies[0] <= 0.0
        {
            return Err("frequencies must be positive and increasing".into());
        }
        let nyq = fs / 2.0;
        if *cfg.frequencies.last().unwrap() > nyq {
            return Err(format!("highest frequency exceeds Nyquist ({nyq} Hz)"));
        }
        let nfft = fft_len(len, cfg.min_fft_len);
        let nb = nfft / 2 + 1;
        Ok(Hvsr {
            fs,
            len,
            nfft,
            fft: Fft::new(nfft),
            taper: tukey(len, cfg.taper),
            smoother: Smoother::new(nfft, fs, cfg),
            re: vec![0.0; nfft],
            im: vec![0.0; nfft],
            tmp: vec![0.0; len],
            amp: [vec![0.0; nb], vec![0.0; nb], vec![0.0; nb]],
            cfg: cfg.clone(),
        })
    }

    /// FFT length used.
    pub fn nfft(&self) -> usize {
        self.nfft
    }

    /// Window length in samples.
    pub fn window_len(&self) -> usize {
        self.len
    }

    /// Centre frequencies of the curve.
    pub fn frequencies(&self) -> &[f64] {
        &self.cfg.frequencies
    }

    fn amplitude(&mut self, x: &[f64], k: usize) {
        detrend_linear(x, &mut self.tmp);
        self.re.iter_mut().for_each(|v| *v = 0.0);
        self.im.iter_mut().for_each(|v| *v = 0.0);
        for ((r, &v), &w) in self.re.iter_mut().zip(&self.tmp).zip(&self.taper) {
            *r = v * w;
        }
        self.fft.forward(&mut self.re, &mut self.im);
        for (i, a) in self.amp[k].iter_mut().enumerate() {
            *a = self.re[i].hypot(self.im[i]);
        }
    }

    /// H/V of one window; `n`, `e`, `z` hold `window_len()` samples each.
    pub fn window_curve(&mut self, n: &[f64], e: &[f64], z: &[f64]) -> Vec<f64> {
        assert!(n.len() == self.len && e.len() == self.len && z.len() == self.len);
        self.amplitude(n, 0);
        self.amplitude(e, 1);
        self.amplitude(z, 2);
        let comb = self.cfg.horizontal;
        let h: Vec<f64> = self.amp[0]
            .iter()
            .zip(&self.amp[1])
            .map(|(&a, &b)| comb.combine(a, b))
            .collect();
        let nf = self.cfg.frequencies.len();
        let (mut hs, mut vs) = (vec![0.0; nf], vec![0.0; nf]);
        self.smoother.apply(&h, &mut hs);
        self.smoother.apply(&self.amp[2], &mut vs);
        hs.iter().zip(&vs).map(|(&a, &b)| a / b).collect()
    }

    /// Sample rate.
    pub fn sample_rate(&self) -> f64 {
        self.fs
    }
}

/// Index of the highest strict local maximum; a plateau counts at its
/// middle sample (left of centre for an even length). End points never
/// count. `None` if there is no such maximum.
pub fn peak_index(y: &[f64]) -> Option<usize> {
    let mut best: Option<usize> = None;
    let mut i = 1;
    while i + 1 < y.len() {
        if y[i - 1] < y[i] {
            let mut j = i;
            while j + 1 < y.len() && y[j + 1] == y[i] {
                j += 1;
            }
            if j + 1 < y.len() && y[j + 1] < y[i] {
                let mid = (i + j) / 2;
                if best.map_or(true, |b| y[mid] > y[b]) {
                    best = Some(mid);
                }
            }
            i = j + 1;
        } else {
            i += 1;
        }
    }
    best
}

/// Statistics of H/V curves across windows.
#[derive(Clone, Debug, PartialEq)]
pub struct HvsrStats {
    /// Windows used.
    pub windows: usize,
    /// Geometric mean curve.
    pub mean: Vec<f64>,
    /// Standard deviation of ln(H/V), n - 1 denominator.
    pub std_ln: Vec<f64>,
    /// Peak frequency of each window's curve (`None` if it has none).
    pub window_f0: Vec<Option<f64>>,
}

impl HvsrStats {
    /// Statistics of `curves` (one per window) on `frequencies`.
    pub fn new(frequencies: &[f64], curves: &[Vec<f64>]) -> Self {
        let n = curves.len();
        let nf = frequencies.len();
        let mut mean = vec![0.0; nf];
        let mut std_ln = vec![0.0; nf];
        for k in 0..nf {
            let m = curves.iter().map(|c| c[k].ln()).sum::<f64>() / n as f64;
            let ss = curves.iter().map(|c| (c[k].ln() - m).powi(2)).sum::<f64>();
            mean[k] = m.exp();
            std_ln[k] = if n > 1 {
                (ss / (n as f64 - 1.0)).sqrt()
            } else {
                0.0
            };
        }
        let window_f0 = curves
            .iter()
            .map(|c| peak_index(c).map(|i| frequencies[i]))
            .collect();
        HvsrStats {
            windows: n,
            mean,
            std_ln,
            window_f0,
        }
    }

    /// Mean of the window peak frequencies assuming a lognormal
    /// distribution (geometric mean), over windows with a peak.
    pub fn f0_mean_lognormal(&self) -> Option<f64> {
        let v: Vec<f64> = self.window_f0.iter().flatten().copied().collect();
        (!v.is_empty()).then(|| (v.iter().map(|f| f.ln()).sum::<f64>() / v.len() as f64).exp())
    }

    /// Standard deviation of the window peak frequencies in Hz (normal
    /// distribution, n - 1 denominator): SESAME's sigma_f.
    pub fn f0_std_normal(&self) -> Option<f64> {
        let v: Vec<f64> = self.window_f0.iter().flatten().copied().collect();
        if v.len() < 2 {
            return None;
        }
        let m = v.iter().sum::<f64>() / v.len() as f64;
        Some((v.iter().map(|f| (f - m).powi(2)).sum::<f64>() / (v.len() as f64 - 1.0)).sqrt())
    }
}

/// The SESAME (2004) assessment of the mean-curve peak, with every value it
/// rests on so a report can show the arithmetic.
#[derive(Clone, Debug, PartialEq)]
pub struct Sesame {
    /// Peak frequency of the mean curve, Hz.
    pub f0: f64,
    /// Mean-curve amplitude at f0.
    pub a0: f64,
    /// Reliability (i) f0 > 10 / lw, (ii) lw nw f0 > 200,
    /// (iii) sigma_A < 2 (3 if f0 < 0.5 Hz) for 0.5 f0 < f < 2 f0.
    pub reliability: [bool; 3],
    /// Clarity (i) some f in (f0/4, f0) with A < A0/2, (ii) some f in
    /// (f0, 4 f0) with A < A0/2, (iii) A0 > 2, (iv) the peaks of the mean
    /// curve times and divided by sigma_A lie within 5% of f0,
    /// (v) sigma_f < epsilon(f0), (vi) sigma_A(f0) < theta(f0).
    pub clarity: [bool; 6],
    /// lw nw f0.
    pub nc: f64,
    /// Largest sigma_A on 0.5 f0 < f < 2 f0.
    pub sigma_a_max: f64,
    /// sigma_A at f0.
    pub sigma_a_f0: f64,
    /// Peak frequencies of the upper and lower curves.
    pub f_plus: f64,
    /// See `f_plus`.
    pub f_minus: f64,
    /// sigma_f used for (v).
    pub sigma_f: f64,
    /// Thresholds for (v) (as a fraction of f0) and (vi).
    pub epsilon: f64,
    /// See `epsilon`.
    pub theta: f64,
}

impl Sesame {
    /// All three reliability criteria hold.
    pub fn reliable(&self) -> bool {
        self.reliability.iter().all(|&c| c)
    }

    /// At least five of the six clarity criteria hold.
    pub fn clear(&self) -> bool {
        self.clarity.iter().filter(|&&c| c).count() >= 5
    }

    /// Assesses the mean-curve peak. `window_s` is the window length and
    /// `sigma_f` the standard deviation of the window peak frequencies.
    /// `None` if the mean curve has no peak.
    pub fn assess(
        frequencies: &[f64],
        stats: &HvsrStats,
        window_s: f64,
        sigma_f: f64,
    ) -> Option<Self> {
        let f = frequencies;
        let a = &stats.mean;
        let k = peak_index(a)?;
        let (f0, a0) = (f[k], a[k]);
        let sigma_a: Vec<f64> = stats.std_ln.iter().map(|s| s.exp()).collect();
        let upper: Vec<f64> = a
            .iter()
            .zip(&stats.std_ln)
            .map(|(m, s)| (m.ln() + s).exp())
            .collect();
        let lower: Vec<f64> = a
            .iter()
            .zip(&stats.std_ln)
            .map(|(m, s)| (m.ln() - s).exp())
            .collect();
        let nc = window_s * stats.windows as f64 * f0;
        let sigma_a_max = f
            .iter()
            .zip(&sigma_a)
            .filter(|(&fi, _)| fi > 0.5 * f0 && fi < 2.0 * f0)
            .map(|(_, &s)| s)
            .fold(f64::NEG_INFINITY, f64::max);
        let reliability = [
            f0 > 10.0 / window_s,
            nc > 200.0,
            sigma_a_max < if f0 > 0.5 { 2.0 } else { 3.0 },
        ];
        let below_half = |lo: f64, hi: f64| {
            f.iter()
                .zip(a)
                .any(|(&fi, &ai)| fi > lo && fi < hi && ai < a0 / 2.0)
        };
        let (f_plus, f_minus) = (
            peak_index(&upper).map_or(f64::NAN, |i| f[i]),
            peak_index(&lower).map_or(f64::NAN, |i| f[i]),
        );
        let within = |x: f64| x > 0.95 * f0 && x < 1.05 * f0;
        let (epsilon, theta) = match f0 {
            x if x < 0.2 => (0.25, 3.0),
            x if x < 0.5 => (0.2, 2.5),
            x if x < 1.0 => (0.15, 2.0),
            x if x < 2.0 => (0.10, 1.78),
            _ => (0.05, 1.58),
        };
        let clarity = [
            below_half(f0 / 4.0, f0),
            below_half(f0, 4.0 * f0),
            a0 > 2.0,
            within(f_plus) && within(f_minus),
            sigma_f < epsilon * f0,
            sigma_a[k] < theta,
        ];
        Some(Sesame {
            f0,
            a0,
            reliability,
            clarity,
            nc,
            sigma_a_max,
            sigma_a_f0: sigma_a[k],
            f_plus,
            f_minus,
            sigma_f,
            epsilon,
            theta,
        })
    }
}

/// Settings for live H/V on a stream.
#[derive(Clone, Debug, PartialEq)]
pub struct HvsrLiveConfig {
    /// Window length, seconds (SESAME: at least 10 / f0).
    pub window_s: f64,
    /// Accepted windows per report.
    pub windows_per_report: usize,
    /// Spectral settings.
    pub hvsr: HvsrConfig,
}

impl Default for HvsrLiveConfig {
    /// 60 s windows, a report every 30 accepted windows.
    fn default() -> Self {
        HvsrLiveConfig {
            window_s: 60.0,
            windows_per_report: 30,
            hvsr: HvsrConfig::default(),
        }
    }
}

/// One H/V result over `stats.windows` accepted windows.
#[derive(Clone, Debug, PartialEq)]
pub struct HvsrReport {
    /// Start of the first and of the last accepted window, Unix ms.
    pub first_ms: i64,
    /// See `first_ms`.
    pub last_ms: i64,
    /// Start of every accepted window, Unix ms, so each can be audited.
    pub window_starts_ms: Vec<i64>,
    /// Window length, seconds.
    pub window_s: f64,
    /// Complete windows rejected because a trigger was open during them.
    pub rejected: usize,
    /// Complete windows dropped because their H/V was not finite and
    /// positive everywhere (a dead or constant channel).
    pub degenerate: usize,
    /// Centre frequencies.
    pub frequencies: Vec<f64>,
    /// Curve statistics.
    pub stats: HvsrStats,
    /// SESAME assessment; `None` if the mean curve has no peak or fewer
    /// than two windows have one.
    pub sesame: Option<Sesame>,
}

#[derive(Debug, Default)]
struct Component {
    /// Window being filled (index, start time in Unix ms), if it began on
    /// its first sample.
    window: Option<(i64, i64)>,
    buf: Vec<f64>,
    next: Option<i64>,
    transient: bool,
}

/// One component's finished window: samples, whether a transient was
/// marked in it, and its start time in Unix ms.
type Done = (Vec<f64>, bool, i64);

/// Recent block start times kept to give the components of one packet the
/// same sample index.
const TIMELINE_BLOCKS: usize = 256;

/// The sample timeline shared by the three components.
///
/// Observer stamps a packet with the time of its first sample, truncated to
/// milliseconds and not on any sample grid: the device clock in GNSS mode
/// (with read jitter), an NTP-slewed sample count otherwise. Sample indices
/// are therefore counted, not derived from the clock: a block that starts
/// where the previous one ended, within the 1 ms truncation or half a sample
/// (the rule of [`crate::continuity`]), continues the count; otherwise the count jumps by the time
/// difference rounded to whole samples, which breaks the windows of every
/// component it spans. Observer sends every channel of a packet with the
/// same timestamp, so the components share indices exactly.
#[derive(Debug, Default)]
struct Timeline {
    recent: std::collections::VecDeque<(i64, i64)>,
    /// Latest block: start time, first sample index, length.
    head: Option<(i64, i64, usize)>,
}

impl Timeline {
    fn index(&mut self, t0_ms: i64, len: usize, fs: u32) -> i64 {
        if let Some(&(_, i)) = self.recent.iter().rev().find(|(t, _)| *t == t0_ms) {
            return i;
        }
        let idx = match self.head {
            None => 0,
            Some((ht, hi, hl)) => {
                let fs_i = i128::from(fs);
                // Offset from the predicted start in ms * fs; one sample is 1000.
                let delta = i128::from(t0_ms) * fs_i - (i128::from(ht) * fs_i + 1000 * hl as i128);
                let jump = if delta.abs() < fs_i || delta.abs() <= 500 {
                    0
                } else {
                    let r = (delta.abs() + 500) / 1000;
                    (if delta < 0 { -r } else { r }) as i64
                };
                hi + hl as i64 + jump
            }
        };
        if self.recent.len() == TIMELINE_BLOCKS {
            self.recent.pop_front();
        }
        self.recent.push_back((t0_ms, idx));
        if self.head.map_or(true, |(_, hi, _)| idx >= hi) {
            self.head = Some((t0_ms, idx, len));
        }
        idx
    }
}

/// Live H/V over three components (north, east, vertical).
///
/// Windows are `window_s` long and contiguous on the sample count shared by
/// the three components (see the private `Timeline`), starting at the first sample
/// received, so the components cut identical windows without coordination.
/// A window is used only if all three components delivered it complete and
/// without a gap. It is rejected, as SESAME's anti-triggering requires, if
/// any block in it was marked transient (a trigger open), and counted as
/// degenerate if its H/V is not finite and positive at every frequency (a
/// dead or constant channel).
#[derive(Debug)]
pub struct HvsrStream {
    cfg: HvsrLiveConfig,
    fs: u32,
    n: usize,
    engine: Option<Hvsr>,
    comps: [Component; 3],
    timeline: Timeline,
    /// Windows completed by some components.
    pending: std::collections::BTreeMap<i64, [Option<Done>; 3]>,
    curves: Vec<Vec<f64>>,
    starts: Vec<i64>,
    rejected: usize,
    degenerate: usize,
}

impl HvsrStream {
    /// An empty stream.
    pub fn new(cfg: &HvsrLiveConfig) -> Result<Self, String> {
        if cfg.window_s.is_nan() || cfg.window_s <= 0.0 || cfg.windows_per_report < 2 {
            return Err("window must be positive and a report needs at least 2 windows".into());
        }
        Ok(HvsrStream {
            cfg: cfg.clone(),
            fs: 0,
            n: 0,
            engine: None,
            comps: Default::default(),
            timeline: Timeline::default(),
            pending: Default::default(),
            curves: Vec::new(),
            starts: Vec::new(),
            rejected: 0,
            degenerate: 0,
        })
    }

    fn restart(&mut self, fs: u32) -> Result<(), String> {
        let n = (self.cfg.window_s * f64::from(fs)).round() as usize;
        if (n as f64 - self.cfg.window_s * f64::from(fs)).abs() > 1e-9 {
            return Err(format!(
                "{} s is not a whole number of samples at {fs} SPS",
                self.cfg.window_s
            ));
        }
        self.engine = Some(Hvsr::new(f64::from(fs), n, &self.cfg.hvsr)?);
        self.fs = fs;
        self.n = n;
        self.comps = Default::default();
        self.timeline = Timeline::default();
        self.pending.clear();
        self.curves.clear();
        self.starts.clear();
        self.rejected = 0;
        self.degenerate = 0;
        Ok(())
    }

    /// Feeds a block of component `comp` (0 north, 1 east, 2 vertical)
    /// starting at `t0_ms`. Returns a report when one is complete.
    pub fn push(
        &mut self,
        comp: usize,
        t0_ms: i64,
        fs: u32,
        data: &[i32],
        transient: bool,
    ) -> Result<Option<HvsrReport>, String> {
        assert!(comp < 3);
        if fs == 0 {
            return Err("sample rate 0".into());
        }
        if fs != self.fs {
            self.restart(fs)?;
        }
        if data.is_empty() {
            return Ok(None);
        }
        let s0 = self.timeline.index(t0_ms, data.len(), fs);
        let n = self.n as i64;
        let mut done = Vec::new();
        {
            let c = &mut self.comps[comp];
            for (i, &v) in data.iter().enumerate() {
                let s = s0 + i as i64;
                if c.next != Some(s) {
                    c.window = None; // a gap: the partial window is lost
                }
                c.next = Some(s + 1);
                if s.rem_euclid(n) == 0 {
                    let start = t0_ms + (i as f64 * 1000.0 / f64::from(fs)).round() as i64;
                    c.window = Some((s.div_euclid(n), start));
                    c.buf.clear();
                    c.transient = false;
                }
                let Some((w, start)) = c.window else { continue };
                c.buf.push(f64::from(v));
                c.transient |= transient;
                if c.buf.len() == self.n {
                    done.push((w, (std::mem::take(&mut c.buf), c.transient, start)));
                    c.window = None;
                }
            }
        }
        let mut report = None;
        for (w, finished) in done {
            let slot = self.pending.entry(w).or_default();
            slot[comp] = Some(finished);
            if slot.iter().all(Option::is_some) {
                let [a, b, c] = self.pending.remove(&w).expect("present");
                let ((ns, t1, start), (ew, t2, _), (vt, t3, _)) =
                    (a.unwrap(), b.unwrap(), c.unwrap());
                if t1 || t2 || t3 {
                    self.rejected += 1;
                } else {
                    let engine = self.engine.as_mut().expect("set with fs");
                    let curve = engine.window_curve(&ns, &ew, &vt);
                    if curve.iter().all(|v| v.is_finite() && *v > 0.0) {
                        self.curves.push(curve);
                        self.starts.push(start);
                    } else {
                        self.degenerate += 1;
                    }
                }
                if self.curves.len() == self.cfg.windows_per_report {
                    report = Some(self.report());
                }
            }
            // Windows that one component will never finish (it had a gap).
            self.pending.retain(|&k, _| k >= w - 2);
        }
        Ok(report)
    }

    fn report(&mut self) -> HvsrReport {
        let f = self.cfg.hvsr.frequencies.clone();
        let stats = HvsrStats::new(&f, &self.curves);
        let sesame = stats
            .f0_std_normal()
            .and_then(|sf| Sesame::assess(&f, &stats, self.cfg.window_s, sf));
        let r = HvsrReport {
            first_ms: self.starts[0],
            last_ms: *self.starts.last().expect("non-empty"),
            window_starts_ms: self.starts.clone(),
            window_s: self.cfg.window_s,
            rejected: self.rejected,
            degenerate: self.degenerate,
            frequencies: f,
            stats,
            sesame,
        };
        self.curves.clear();
        self.starts.clear();
        self.rejected = 0;
        self.degenerate = 0;
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tukey_matches_scipy() {
        let w = tukey(11, 0.3);
        let want = [
            0.0,
            0.7500000000000002,
            1.0,
            1.0,
            1.0,
            1.0,
            1.0,
            1.0,
            1.0,
            0.7500000000000004,
            0.0,
        ];
        for (a, b) in w.iter().zip(want) {
            assert!((a - b).abs() < 1e-15, "{a} {b}");
        }
        let w = tukey(2001, 0.1);
        for (i, b) in [
            (0, 0.0),
            (1, 0.0002467198171342),
            (50, 0.5),
            (99, 0.9997532801828658),
            (100, 1.0),
            (1000, 1.0),
            (1999, 0.000246719817134311),
            (2000, 0.0),
        ] {
            assert!((w[i] - b).abs() < 1e-15, "tukey[{i}] = {} vs {b}", w[i]);
        }
    }

    /// Values of ObsPy's `konno_ohmachi_smoothing_window` (fc = 10 Hz,
    /// b = 40, unnormalised) on a 0.25 Hz grid.
    #[test]
    fn konno_ohmachi_matches_obspy() {
        for (f, want) in [
            (1.0, 1.2040623352348407e-07),
            (9.0, 0.07775892006940391),
            (9.75, 0.878270847651768),
            (10.0, 1.0),
            (10.25, 0.8838841059475775),
            (11.0, 0.13115826474376763),
            (15.0, 9.169322746780688e-05),
            (20.0, 3.0055391472817355e-06),
            (100.0, 1.2040623352348407e-07),
        ] {
            let got = konno_ohmachi(f, 10.0, 40.0);
            assert!(
                (got - want).abs() <= 1e-13 * want.max(1e-300) + 1e-20,
                "{f}: {got} vs {want}"
            );
        }
    }

    /// Cases checked against `scipy.signal.find_peaks` plus argmax.
    #[test]
    fn peak_index_matches_scipy_find_peaks() {
        let cases: [(&[f64], Option<usize>); 8] = [
            (&[0., 1., 1., 0.], Some(1)),
            (&[0., 1., 1., 1., 0.], Some(2)),
            (&[0., 2., 1., 3., 3., 1.], Some(3)),
            (&[3., 1., 2.], None),
            (&[1., 2., 3.], None),
            (&[0., 1., 0., 5., 5., 5., 5., 0., 1., 0.], Some(4)),
            (&[1., 1., 1.], None),
            (&[0., 1., 2., 2., 1., 4., 4., 4., 2.], Some(6)),
        ];
        for (y, want) in cases {
            assert_eq!(peak_index(y), want, "{y:?}");
        }
    }

    #[test]
    fn fft_len_is_the_next_power_of_two_above_the_window() {
        assert_eq!(fft_len(2001, 1 << 15), 32768);
        assert_eq!(fft_len(32768, 1 << 15), 65536);
        assert_eq!(fft_len(15000, 1024), 16384);
    }

    /// Truncating the window at |b log10(f/fc)| = 3 (hvsrpy's convention)
    /// instead of keeping it whole changes this curve by about 2%, mostly at
    /// low frequencies where few bins fall in the window: small, but larger
    /// than numerical noise, so the setting is reported with every result.
    #[test]
    fn whole_window_and_truncated_smoothing_differ_by_a_few_percent() {
        let mut cfg = HvsrConfig {
            frequencies: geomspace(0.5, 40.0, 60),
            ..HvsrConfig::default()
        };
        let x: Vec<f64> = (0..6001u64)
            .map(|i| ((i * 7919) % 1013) as f64 - 506.0)
            .collect();
        let y: Vec<f64> = (0..6001u64)
            .map(|i| ((i * 104_729) % 997) as f64 - 498.0)
            .collect();
        let z: Vec<f64> = (0..6001u64)
            .map(|i| ((i * 1_299_709) % 1009) as f64 - 504.0)
            .collect();
        let a = Hvsr::new(100.0, 6001, &cfg)
            .unwrap()
            .window_curve(&x, &y, &z);
        cfg.truncation = None;
        let b = Hvsr::new(100.0, 6001, &cfg)
            .unwrap()
            .window_curve(&x, &y, &z);
        let worst = a
            .iter()
            .zip(&b)
            .map(|(p, q)| ((p - q) / q).abs())
            .fold(0.0, f64::max);
        assert!(worst > 1e-3 && worst < 5e-2, "{worst}");
    }

    /// A mean curve with one triangular peak (in log frequency) at the grid
    /// point nearest `f0`, amplitude `a0`, and a constant spread `sigma_a`.
    fn synthetic(f0: f64, a0: f64, sigma_a: f64, windows: usize) -> (Vec<f64>, HvsrStats, f64) {
        let f = geomspace(0.05, 40.0, 400);
        let k = (0..f.len())
            .min_by(|&i, &j| (f[i] / f0).ln().abs().total_cmp(&(f[j] / f0).ln().abs()))
            .unwrap();
        let fk = f[k];
        let mean = f
            .iter()
            .map(|&x| 1.0 + (a0 - 1.0) * (1.0 - (x / fk).ln().abs() / 3f64.ln()).max(0.0))
            .collect();
        let stats = HvsrStats {
            windows,
            mean,
            std_ln: vec![sigma_a.ln(); f.len()],
            window_f0: vec![],
        };
        (f, stats, fk)
    }

    /// Each SESAME threshold, just inside and just outside, in every f0
    /// band of the epsilon / theta table.
    #[test]
    fn sesame_thresholds_on_both_sides() {
        let bands = [
            (0.15, 0.25, 3.0),
            (0.3, 0.2, 2.5),
            (0.7, 0.15, 2.0),
            (1.5, 0.10, 1.78),
            (3.0, 0.05, 1.58),
        ];
        for (target, eps, theta) in bands {
            for (sa, pass) in [(theta * 0.999, true), (theta * 1.001, false)] {
                let (f, st, f0) = synthetic(target, 5.0, sa, 50);
                let s = Sesame::assess(&f, &st, 1000.0 / f0, 0.0).unwrap();
                assert_eq!((s.epsilon, s.theta), (eps, theta), "band of {f0}");
                assert_eq!(s.clarity[5], pass, "(vi) sigma_A {sa} at f0 {f0}");
            }
            let (f, st, f0) = synthetic(target, 5.0, 1.1, 50);
            for (sf, pass) in [(eps * f0 * 0.999, true), (eps * f0 * 1.001, false)] {
                assert_eq!(
                    Sesame::assess(&f, &st, 100.0, sf).unwrap().clarity[4],
                    pass,
                    "(v) at {f0}"
                );
            }
        }
        // Reliability (iii): sigma_A below 2 above 0.5 Hz, below 3 under it.
        for (target, bound) in [(1.5, 2.0), (0.3, 3.0)] {
            for (sa, pass) in [(bound * 0.999, true), (bound * 1.001, false)] {
                let (f, st, f0) = synthetic(target, 5.0, sa, 50);
                assert_eq!(
                    Sesame::assess(&f, &st, 100.0 / f0, 0.0)
                        .unwrap()
                        .reliability[2],
                    pass,
                    "{f0} {sa}"
                );
            }
        }
        // Reliability (i) f0 > 10 / lw and (ii) lw nw f0 > 200.
        let (f, st, f0) = synthetic(2.0, 5.0, 1.1, 10);
        let lw_edge = 10.0 / f0;
        assert!(
            Sesame::assess(&f, &st, lw_edge * 1.001, 0.0)
                .unwrap()
                .reliability[0]
        );
        assert!(
            !Sesame::assess(&f, &st, lw_edge * 0.999, 0.0)
                .unwrap()
                .reliability[0]
        );
        let lw_nc = 200.0 / (10.0 * f0);
        assert!(
            Sesame::assess(&f, &st, lw_nc * 1.001, 0.0)
                .unwrap()
                .reliability[1]
        );
        assert!(
            !Sesame::assess(&f, &st, lw_nc * 0.999, 0.0)
                .unwrap()
                .reliability[1]
        );
        // Clarity (iii) A0 > 2.
        for (a0, pass) in [(2.001, true), (1.999, false)] {
            let (f, st, _) = synthetic(2.0, a0, 1.1, 50);
            assert_eq!(
                Sesame::assess(&f, &st, 100.0, 0.0).unwrap().clarity[2],
                pass,
                "A0 {a0}"
            );
        }
        // Clarity (i) and (ii): the curve must fall below A0/2 within a
        // factor of 4 on each side. Raised to a floor of 1.2 under a peak of
        // 2.2, it never does; at a floor of 1.0 it does on both sides.
        let (f, mut st, _) = synthetic(2.0, 2.0, 1.1, 50);
        st.mean.iter_mut().for_each(|a| *a += 0.2);
        let s = Sesame::assess(&f, &st, 100.0, 0.0).unwrap();
        assert_eq!(&s.clarity[..3], &[false, false, true]);
        let (f, st, _) = synthetic(2.0, 2.2, 1.1, 50);
        assert_eq!(
            &Sesame::assess(&f, &st, 100.0, 0.0).unwrap().clarity[..3],
            &[true, true, true]
        );
        // (iv): a spread that grows with frequency moves the peak of the
        // upper curve off f0 by more than 5%.
        let (f, mut st, f0) = synthetic(2.0, 3.0, 1.1, 50);
        assert!(Sesame::assess(&f, &st, 100.0, 0.0).unwrap().clarity[3]);
        for (s_ln, &fi) in st.std_ln.iter_mut().zip(&f) {
            *s_ln = (fi / f0).ln().max(0.0) * 3.0;
        }
        let s = Sesame::assess(&f, &st, 100.0, 0.0).unwrap();
        assert!(!s.clarity[3], "f+ {} f- {} f0 {f0}", s.f_plus, s.f_minus);
        // (iv) at the 5% edge: the grid steps by 1.69%, so moving the upper
        // curve's peak 2 steps (3.4%) passes and 4 steps (6.9%) fails.
        for (steps, pass) in [(2, true), (4, false)] {
            let (f, mut st, f0) = synthetic(2.0, 3.0, 1.0, 50);
            let k = f.iter().position(|&x| x == f0).unwrap() + steps;
            st.std_ln[k] = (3.5 / st.mean[k]).ln();
            let s = Sesame::assess(&f, &st, 100.0, 0.0).unwrap();
            assert_eq!(s.f_plus, f[k]);
            assert_eq!(
                s.clarity[3],
                pass,
                "upper peak {steps} steps off ({:.2}%)",
                (f[k] / f0 - 1.0) * 100.0
            );
        }
    }

    fn live_cfg() -> HvsrLiveConfig {
        HvsrLiveConfig {
            window_s: 20.0,
            windows_per_report: 3,
            hvsr: HvsrConfig {
                frequencies: geomspace(0.5, 40.0, 50),
                min_fft_len: 1024,
                ..HvsrConfig::default()
            },
        }
    }

    /// Three components of the explorer_sim test signal at 100 SPS.
    fn signal(n0: i64, len: usize) -> [Vec<i32>; 3] {
        let s = crate::explorer::TestSignal::new(9, 100);
        let c = |ch| {
            (0..len)
                .map(|i| s.value(ch, crate::explorer::SampleType::Int32, n0 + i as i64))
                .collect()
        };
        [c(1), c(2), c(3)]
    }

    /// Streams `x` in 100 ms blocks (block `b` holds samples `10 b ..`),
    /// components interleaved, block `b` stamped `time(b)`, with
    /// `skip(comp, b)` dropping a block and `transient(b)` marking one.
    fn stream(
        x: &[Vec<i32>; 3],
        time: impl Fn(usize) -> i64,
        skip: impl Fn(usize, usize) -> bool,
        transient: impl Fn(usize) -> bool,
    ) -> Vec<HvsrReport> {
        let mut st = HvsrStream::new(&live_cfg()).unwrap();
        let mut out = Vec::new();
        for (b, k) in (0..x[0].len()).step_by(10).enumerate() {
            for (comp, xc) in x.iter().enumerate() {
                if skip(comp, b) {
                    continue;
                }
                if let Some(r) = st
                    .push(comp, time(b), 100, &xc[k..k + 10], transient(b))
                    .unwrap()
                {
                    out.push(r);
                }
            }
        }
        out
    }

    /// The curves of the 2000-sample windows starting at the given sample
    /// offsets into `x`.
    fn direct(x: &[Vec<i32>; 3], offsets: &[usize]) -> Vec<Vec<f64>> {
        let mut eng = Hvsr::new(100.0, 2000, &live_cfg().hvsr).unwrap();
        offsets
            .iter()
            .map(|&a| {
                let w = |c: usize| {
                    x[c][a..a + 2000]
                        .iter()
                        .map(|&v| f64::from(v))
                        .collect::<Vec<f64>>()
                };
                eng.window_curve(&w(0), &w(1), &w(2))
            })
            .collect()
    }

    /// A device clock: off the 10 ms grid by 3 ms, with read jitter of up to
    /// 2 ms either way, as Observer passes it on in GNSS mode.
    fn device_clock(b: usize) -> i64 {
        let jitter = [0, 1, -2, 2, -1, 1, 0, -1][b % 8];
        1_764_000_000_003 + b as i64 * 100 + jitter
    }

    #[test]
    fn live_windows_equal_direct_computation_on_an_off_grid_jittered_clock() {
        let x = signal(4_321, 2000 * 3);
        let reports = stream(&x, device_clock, |_, _| false, |_| false);
        assert_eq!(reports.len(), 1);
        let r = &reports[0];
        let starts: Vec<i64> = (0..3).map(|k| device_clock(200 * k)).collect();
        assert_eq!(
            r.window_starts_ms, starts,
            "each window starts on its first block"
        );
        assert_eq!((r.first_ms, r.last_ms), (starts[0], starts[2]));
        let curves = direct(&x, &[0, 2000, 4000]);
        assert_eq!(r.stats, HvsrStats::new(&r.frequencies, &curves));
        assert_eq!((r.rejected, r.degenerate), (0, 0));
    }

    #[test]
    fn an_ntp_slewed_clock_never_splits_the_sample_count() {
        // 100 ppm fast (Observer's slew bound), truncated to whole ms: block
        // starts drift by 10 ms per 100 s yet stay contiguous one to the next.
        let base = 1_764_000_000_000.0f64;
        let clock = |b: usize| (base + b as f64 * 100.0 * (1.0 + 1e-4)).floor() as i64;
        let x = signal(77, 2000 * 6);
        let reports = stream(&x, clock, |_, _| false, |_| false);
        assert_eq!(reports.len(), 2);
        let curves = direct(&x, &[6000, 8000, 10000]);
        assert_eq!(
            reports[1].stats,
            HvsrStats::new(&reports[1].frequencies, &curves)
        );
    }

    #[test]
    fn a_gap_in_one_component_drops_only_that_window() {
        let x = signal(500 * 2000, 2000 * 4);
        // Block 250 (25 s, inside window 1) missing on the east component.
        let reports = stream(&x, device_clock, |comp, b| comp == 1 && b == 250, |_| false);
        assert_eq!(reports.len(), 1);
        let want: Vec<i64> = [0, 2, 3].iter().map(|&k| device_clock(200 * k)).collect();
        assert_eq!(reports[0].window_starts_ms, want, "windows 0, 2, 3");
    }

    #[test]
    fn a_time_jump_on_all_components_breaks_the_window_it_falls_in() {
        // Block 250 lost on every component: the next stamp is 200 ms after
        // block 249, so the count jumps by the 10 lost samples. Window 1 is
        // lost and the later windows stay on their true samples.
        let x = signal(9_000, 2000 * 4);
        let reports = stream(&x, device_clock, |_, b| b == 250, |_| false);
        assert_eq!(reports.len(), 1);
        let r = &reports[0];
        assert_eq!(r.window_starts_ms[0], device_clock(0));
        let curves = direct(&x, &[0, 4000, 6000]);
        assert_eq!(r.stats, HvsrStats::new(&r.frequencies, &curves));
    }

    #[test]
    fn windows_with_a_trigger_open_are_rejected() {
        let x = signal(500 * 2000, 2000 * 5);
        let reports = stream(&x, device_clock, |_, _| false, |b| b == 410);
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].rejected, 1);
        assert_eq!(reports[0].last_ms, device_clock(600), "windows 0, 1, 3");
    }

    #[test]
    fn a_dead_vertical_is_counted_and_kept_out_of_the_statistics() {
        let mut x = signal(123, 2000 * 4);
        x[2][2000..4000].iter_mut().for_each(|v| *v = 0);
        let reports = stream(&x, device_clock, |_, _| false, |_| false);
        assert_eq!(reports.len(), 1);
        let r = &reports[0];
        assert_eq!(r.degenerate, 1);
        let curves = direct(&x, &[0, 4000, 6000]);
        assert_eq!(r.stats, HvsrStats::new(&r.frequencies, &curves));
        assert!(r.stats.mean.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn a_window_that_is_not_whole_samples_is_an_error() {
        assert!(HvsrStream::new(&HvsrLiveConfig {
            window_s: 20.005,
            ..live_cfg()
        })
        .unwrap()
        .push(0, 0, 100, &[1], false)
        .is_err());
        assert!(HvsrStream::new(&live_cfg())
            .unwrap()
            .push(0, 0, 0, &[1], false)
            .is_err());
    }

    #[test]
    fn rejects_invalid_settings() {
        let cfg = HvsrConfig::default();
        assert!(
            Hvsr::new(50.0, 1000, &cfg).is_err(),
            "50 Hz output above a 25 Hz Nyquist"
        );
        assert!(Hvsr::new(100.0, 1, &cfg).is_err());
        let bad = HvsrConfig {
            frequencies: vec![1.0, 1.0],
            ..HvsrConfig::default()
        };
        assert!(Hvsr::new(100.0, 1000, &bad).is_err());
    }
}
