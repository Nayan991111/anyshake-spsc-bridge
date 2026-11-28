//! FFT and Welch power spectral density, numerically equivalent to the
//! routines ObsPy's PPSD calls: `matplotlib.mlab.psd` with
//! `detrend=mlab.detrend_linear`, `window=obspy fft_taper` (a 10% cosine
//! taper at each end), one-sided output scaled by frequency.
//!
//! Allocation happens in the constructors only.

use core::f64::consts::PI;

/// In-place iterative radix-2 complex FFT of a fixed power-of-two length.
#[derive(Debug, Clone)]
pub struct Fft {
    n: usize,
    cos: Box<[f64]>,
    sin: Box<[f64]>,
    rev: Box<[u32]>,
}

impl Fft {
    /// Plans a transform of length `n`, which must be a power of two >= 2.
    pub fn new(n: usize) -> Self {
        assert!(
            n >= 2 && n.is_power_of_two() && n <= 1 << 30,
            "FFT length must be a power of two"
        );
        let half = n / 2;
        // Each twiddle is computed directly (no recurrence), so its error is
        // a single rounding of sin/cos, independent of n.
        let (cos, sin): (Vec<f64>, Vec<f64>) = (0..half)
            .map(|k| {
                let (s, c) = (-2.0 * PI * k as f64 / n as f64).sin_cos();
                (c, s)
            })
            .unzip();
        let bits = n.trailing_zeros();
        let rev = (0..n as u32)
            .map(|i| i.reverse_bits() >> (32 - bits))
            .collect::<Vec<_>>();
        Self {
            n,
            cos: cos.into(),
            sin: sin.into(),
            rev: rev.into(),
        }
    }

    /// Transform length.
    pub fn len(&self) -> usize {
        self.n
    }

    /// Always false: the minimum length is 2.
    pub fn is_empty(&self) -> bool {
        false
    }

    /// Forward transform `X[k] = sum x[n] exp(-2 pi i k n / N)`, unnormalised.
    pub fn forward(&self, re: &mut [f64], im: &mut [f64]) {
        assert!(re.len() == self.n && im.len() == self.n);
        for i in 0..self.n {
            let j = self.rev[i] as usize;
            if i < j {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut size = 2;
        while size <= self.n {
            let half = size / 2;
            let step = self.n / size;
            for start in (0..self.n).step_by(size) {
                for k in 0..half {
                    let (wr, wi) = (self.cos[k * step], self.sin[k * step]);
                    let (a, b) = (start + k, start + k + half);
                    let tr = wr * re[b] - wi * im[b];
                    let ti = wr * im[b] + wi * re[b];
                    re[b] = re[a] - tr;
                    im[b] = im[a] - ti;
                    re[a] += tr;
                    im[a] += ti;
                }
            }
            size *= 2;
        }
    }
}

/// ObsPy `cosine_taper(npts, p)` with its defaults (`halfcosine=True`,
/// `sactaper=False`): a fraction `p / 2` of the samples tapered at each end.
pub fn cosine_taper(npts: usize, p: f64) -> Vec<f64> {
    assert!((0.0..=1.0).contains(&p), "taper fraction must be in [0, 1]");
    let frac = if p == 0.0 || p == 1.0 {
        (npts as f64 * p / 2.0) as i64
    } else {
        (npts as f64 * p / 2.0 + 0.5) as i64
    };
    let n = npts as i64;
    let idx1 = 0i64;
    let mut idx2 = frac - 1;
    let mut idx3 = n - frac;
    let idx4 = n - 1;
    if idx1 == idx2 {
        idx2 += 1;
    }
    if idx3 == idx4 {
        idx3 -= 1;
    }
    let mut w = vec![0.0; npts];
    for i in idx1.max(0)..=idx2.min(n - 1) {
        w[i as usize] = 0.5 * (1.0 - (PI * (i - idx1) as f64 / (idx2 - idx1) as f64).cos());
    }
    for i in (idx2 + 1).max(0)..idx3.min(n) {
        w[i as usize] = 1.0;
    }
    for i in idx3.max(0)..=idx4 {
        w[i as usize] = 0.5 * (1.0 + (PI * (idx3 - i) as f64 / (idx4 - idx3) as f64).cos());
    }
    if idx1 == idx2 {
        w[idx1 as usize] = 0.0;
    }
    if idx3 == idx4 {
        w[idx3 as usize] = 0.0;
    }
    w
}

/// Removes the least-squares straight line, as `mlab.detrend_linear`.
pub fn detrend_linear(y: &[f64], out: &mut [f64]) {
    let n = y.len();
    assert_eq!(out.len(), n);
    if n == 0 {
        return;
    }
    let t_mean = (n as f64 - 1.0) / 2.0;
    let y_mean = y.iter().sum::<f64>() / n as f64;
    let (mut sxy, mut sxx) = (0.0, 0.0);
    for (i, &v) in y.iter().enumerate() {
        let tc = i as f64 - t_mean;
        sxy += tc * (v - y_mean);
        sxx += tc * tc;
    }
    let slope = if sxx > 0.0 { sxy / sxx } else { 0.0 };
    for (i, (o, &v)) in out.iter_mut().zip(y).enumerate() {
        *o = v - y_mean - slope * (i as f64 - t_mean);
    }
}

/// Welch one-sided PSD with linear detrending per segment.
#[derive(Debug, Clone)]
pub struct Welch {
    nfft: usize,
    noverlap: usize,
    window: Box<[f64]>,
    window_power: f64,
    fft: Fft,
    re: Box<[f64]>,
    im: Box<[f64]>,
}

impl Welch {
    /// Segments of `nfft` samples (power of two) overlapping by `noverlap`,
    /// each multiplied by `window` (length `nfft`).
    pub fn new(nfft: usize, noverlap: usize, window: Vec<f64>) -> Self {
        assert!(noverlap < nfft, "overlap must be shorter than the segment");
        assert_eq!(window.len(), nfft, "window length must equal nfft");
        let window_power = window.iter().map(|w| w * w).sum();
        Self {
            nfft,
            noverlap,
            window: window.into(),
            window_power,
            fft: Fft::new(nfft),
            re: vec![0.0; nfft].into(),
            im: vec![0.0; nfft].into(),
        }
    }

    /// Segment length.
    pub fn nfft(&self) -> usize {
        self.nfft
    }

    /// Number of segments `mlab.psd` takes from `len` samples.
    pub fn segments(&self, len: usize) -> usize {
        if len < self.nfft {
            0
        } else {
            (len - self.noverlap) / (self.nfft - self.noverlap)
        }
    }

    /// Writes the PSD (units of `x`² / Hz) at frequencies `k * fs / nfft`,
    /// `k = 0..=nfft/2`, into `out`. Returns the number of segments averaged.
    pub fn psd(&mut self, x: &[f64], fs: f64, out: &mut [f64]) -> usize {
        let half = self.nfft / 2;
        assert_eq!(out.len(), half + 1);
        out.iter_mut().for_each(|v| *v = 0.0);
        let nseg = self.segments(x.len());
        let stride = self.nfft - self.noverlap;
        for s in 0..nseg {
            let seg = &x[s * stride..s * stride + self.nfft];
            detrend_linear(seg, &mut self.re);
            for (r, w) in self.re.iter_mut().zip(self.window.iter()) {
                *r *= w;
            }
            self.im.iter_mut().for_each(|v| *v = 0.0);
            self.fft.forward(&mut self.re, &mut self.im);
            for (k, o) in out.iter_mut().enumerate() {
                let p = self.re[k] * self.re[k] + self.im[k] * self.im[k];
                *o += if k == 0 || k == half { p } else { 2.0 * p };
            }
        }
        if nseg > 0 {
            let scale = 1.0 / (fs * self.window_power * nseg as f64);
            out.iter_mut().for_each(|v| *v *= scale);
        }
        nseg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn naive_dft(x: &[f64]) -> Vec<(f64, f64)> {
        let n = x.len();
        (0..n)
            .map(|k| {
                x.iter().enumerate().fold((0.0, 0.0), |(r, i), (t, &v)| {
                    let a = -2.0 * PI * (k * t % n) as f64 / n as f64;
                    (r + v * a.cos(), i + v * a.sin())
                })
            })
            .collect()
    }

    #[test]
    fn fft_matches_direct_dft() {
        for n in [2usize, 4, 8, 64, 256] {
            let x: Vec<f64> = (0..n).map(|i| ((i * 7919) % 101) as f64 - 50.0).collect();
            let (mut re, mut im) = (x.clone(), vec![0.0; n]);
            Fft::new(n).forward(&mut re, &mut im);
            let want = naive_dft(&x);
            let scale = want.iter().map(|(r, i)| r.hypot(*i)).fold(1.0, f64::max);
            for k in 0..n {
                assert!((re[k] - want[k].0).abs() <= 1e-12 * scale, "n={n} k={k}");
                assert!((im[k] - want[k].1).abs() <= 1e-12 * scale, "n={n} k={k}");
            }
        }
    }

    #[test]
    fn parseval_holds() {
        let n = 4096;
        let x: Vec<f64> = (0..n)
            .map(|i| (i as f64 * 0.37).sin() + 0.1 * (i % 13) as f64)
            .collect();
        let (mut re, mut im) = (x.clone(), vec![0.0; n]);
        Fft::new(n).forward(&mut re, &mut im);
        let time: f64 = x.iter().map(|v| v * v).sum();
        let freq: f64 = re.iter().zip(&im).map(|(r, i)| r * r + i * i).sum::<f64>() / n as f64;
        assert!((time - freq).abs() <= 1e-10 * time);
    }

    #[test]
    fn detrend_removes_a_line_exactly() {
        let y: Vec<f64> = (0..1000).map(|i| 3.5 - 0.25 * i as f64).collect();
        let mut out = vec![0.0; y.len()];
        detrend_linear(&y, &mut out);
        assert!(out.iter().all(|v| v.abs() < 1e-9));
    }

    #[test]
    fn white_noise_level_is_recovered() {
        // Variance sigma^2 spread over 0..fs/2 gives a one-sided PSD of
        // 2 sigma^2 / fs. Uniform noise in [-0.5, 0.5) has sigma^2 = 1/12.
        let fs = 100.0;
        let mut s = 1u64;
        let x: Vec<f64> = (0..200_000)
            .map(|_| {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (s >> 11) as f64 / (1u64 << 53) as f64 - 0.5
            })
            .collect();
        let mut w = Welch::new(1024, 768, cosine_taper(1024, 0.2));
        let mut p = vec![0.0; 513];
        let nseg = w.psd(&x, fs, &mut p);
        assert_eq!(nseg, (200_000 - 768) / 256);
        let mean: f64 = p[10..500].iter().sum::<f64>() / 490.0;
        let expected = 2.0 / 12.0 / fs;
        assert!(
            (mean / expected - 1.0).abs() < 0.01,
            "got {mean}, expected {expected}"
        );
    }
}
