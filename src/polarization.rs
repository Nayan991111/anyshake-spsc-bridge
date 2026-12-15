//! Three-component polarization by covariance eigenstructure (Flinn 1965),
//! equivalent to ObsPy's `obspy.signal.polarization.flinn`: rectilinearity
//! after Montalbetti and Kanasewich (1970), planarity after Jurkevics
//! (1988), azimuth and incidence of the principal axis.
//!
//! The covariance is the unbiased (N - 1) sample covariance with the mean
//! removed in a separate pass, as `numpy.cov` computes it, and its
//! eigenstructure comes from a cyclic Jacobi iteration on the 3 x 3
//! symmetric matrix. ObsPy takes the same eigenstructure from an SVD; the
//! folding below makes the angles independent of the eigenvector's sign,
//! so the two agree to rounding (`tests/polarization_reference.rs`).
//!
//! Azimuth is that of the principal axis, folded into 0 to 180 degrees:
//! one window of particle motion cannot tell a ray's direction from its
//! opposite. Incidence is folded into 0 to 90 degrees from the vertical.

/// Result of [`flinn`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Flinn {
    /// Azimuth of the principal axis from north towards east, 0 to 180 deg.
    pub azimuth_deg: f64,
    /// Angle of the principal axis from the vertical, 0 to 90 deg.
    pub incidence_deg: f64,
    /// `1 - sqrt(l1 / l0)`: 1 for motion along a line, 0 for none preferred.
    pub rectilinearity: f64,
    /// `1 - 2 l2 / (l0 + l1)`: 1 for motion in a plane.
    pub planarity: f64,
    /// Eigenvalues of the covariance, largest first.
    pub eigenvalues: [f64; 3],
    /// Samples used (those outside the noise sphere).
    pub samples: usize,
}

/// Unbiased covariance of the rows (E, N, Z), means removed in a first pass.
/// `None` with fewer than two samples.
pub fn covariance_enz(e: &[f64], n: &[f64], z: &[f64]) -> Option<[[f64; 3]; 3]> {
    let len = e.len().min(n.len()).min(z.len());
    if len < 2 {
        return None;
    }
    let rows = [&e[..len], &n[..len], &z[..len]];
    let mean = rows.map(|r| r.iter().sum::<f64>() / len as f64);
    let mut c = [[0.0f64; 3]; 3];
    for i in 0..3 {
        for j in i..3 {
            let s: f64 = rows[i]
                .iter()
                .zip(rows[j])
                .map(|(x, y)| (x - mean[i]) * (y - mean[j]))
                .sum();
            c[i][j] = s / (len - 1) as f64;
            c[j][i] = c[i][j];
        }
    }
    Some(c)
}

/// Eigenvalues (largest first) and unit eigenvectors (as columns, same
/// order) of a symmetric 3 x 3 matrix, by cyclic Jacobi rotations.
pub fn symmetric_eigen3(m: [[f64; 3]; 3]) -> ([f64; 3], [[f64; 3]; 3]) {
    let mut a = m;
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _sweep in 0..64 {
        let off = a[0][1] * a[0][1] + a[0][2] * a[0][2] + a[1][2] * a[1][2];
        let scale = a[0][0] * a[0][0] + a[1][1] * a[1][1] + a[2][2] * a[2][2];
        if off <= f64::EPSILON * f64::EPSILON * scale || off == 0.0 {
            break;
        }
        for (p, q) in [(0usize, 1usize), (0, 2), (1, 2)] {
            if a[p][q] == 0.0 {
                continue;
            }
            // Rotation that zeroes a[p][q] (Golub and Van Loan, sym.schur2).
            let tau = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
            let t = tau.signum() / (tau.abs() + (1.0 + tau * tau).sqrt());
            let t = if tau == 0.0 { 1.0 } else { t };
            let c = 1.0 / (1.0 + t * t).sqrt();
            let s = t * c;
            for row in a.iter_mut() {
                let (akp, akq) = (row[p], row[q]);
                row[p] = c * akp - s * akq;
                row[q] = s * akp + c * akq;
            }
            let (rp, rq) = (a[p], a[q]);
            for (k, (apk, aqk)) in rp.iter().zip(rq.iter()).enumerate() {
                a[p][k] = c * apk - s * aqk;
                a[q][k] = s * apk + c * aqk;
            }
            for row in v.iter_mut() {
                let vkp = row[p];
                let vkq = row[q];
                row[p] = c * vkp - s * vkq;
                row[q] = s * vkp + c * vkq;
            }
        }
    }
    let mut order = [0usize, 1, 2];
    order.sort_by(|&i, &j| a[j][j].total_cmp(&a[i][i]));
    let vals = order.map(|i| a[i][i]);
    let mut vecs = [[0.0; 3]; 3];
    for (col, &i) in order.iter().enumerate() {
        for row in 0..3 {
            vecs[row][col] = v[row][i];
        }
    }
    (vals, vecs)
}

/// Flinn polarization of one window of Z, N, E samples. Samples with
/// `z² + n² + e² <= noise_thres` (raw values, as ObsPy masks them) are left
/// out. `None` if fewer than two samples remain or all motion is zero.
pub fn flinn(z: &[f64], n: &[f64], e: &[f64], noise_thres: f64) -> Option<Flinn> {
    let len = z.len().min(n.len()).min(e.len());
    let (mut zz, mut nn, mut ee) = (Vec::new(), Vec::new(), Vec::new());
    for k in 0..len {
        if z[k] * z[k] + n[k] * n[k] + e[k] * e[k] > noise_thres {
            zz.push(z[k]);
            nn.push(n[k]);
            ee.push(e[k]);
        }
    }
    let cov = covariance_enz(&ee, &nn, &zz)?;
    let (l, v) = symmetric_eigen3(cov);
    if l[0].is_nan() || l[0] <= 0.0 {
        return None;
    }
    let (pe, pn, pz) = (v[0][0], v[1][0], v[2][0]);
    let rect = 1.0 - (l[1] / l[0]).sqrt();
    let plan = 1.0 - 2.0 * l[2] / (l[1] + l[0]);
    let mut az = pe.atan2(pn).to_degrees();
    let mut inc = (pe * pe + pn * pn).sqrt().atan2(pz).to_degrees();
    if az < 0.0 {
        az += 360.0;
    }
    if inc < 0.0 {
        inc += 180.0;
    }
    if inc > 90.0 {
        inc = 180.0 - inc;
        if az > 180.0 {
            az -= 180.0;
        } else {
            az += 180.0;
        }
    }
    if az > 180.0 {
        az -= 180.0;
    }
    Some(Flinn {
        azimuth_deg: az,
        incidence_deg: inc,
        rectilinearity: rect,
        planarity: plan,
        eigenvalues: l,
        samples: zz.len(),
    })
}

/// Spectral concentration of a three-component window: the share of the
/// summed power spectrum (Hann-windowed periodogram of each mean-removed
/// component) within the larger of 10 % of the peak frequency and 2 bins
/// (the Hann main lobe, so a pure tone between bins counts as one tone at
/// any frequency) of the peak, out of all power between `f_lo` and `f_hi`. A sustained single tone (building sway, machinery)
/// approaches 1; a broadband pulse spreads its power. `len` must be a power
/// of two at least 4 (the FFT's length). Returns (peak Hz, concentration),
/// or `None` if the band holds no power.
pub fn spectral_concentration(
    z: &[f64],
    n: &[f64],
    e: &[f64],
    fs: f64,
    f_lo: f64,
    f_hi: f64,
) -> Option<(f64, f64)> {
    let len = z.len().min(n.len()).min(e.len());
    if len < 4 || !len.is_power_of_two() {
        return None;
    }
    let fft = crate::spectral::Fft::new(len);
    let hann: Vec<f64> = (0..len)
        .map(|k| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * k as f64 / len as f64).cos())
        .collect();
    let mut power = vec![0.0f64; len / 2 + 1];
    for x in [&z[..len], &n[..len], &e[..len]] {
        let mean = x.iter().sum::<f64>() / len as f64;
        let mut re: Vec<f64> = x.iter().zip(&hann).map(|(v, w)| (v - mean) * w).collect();
        let mut im = vec![0.0f64; len];
        fft.forward(&mut re, &mut im);
        for (k, p) in power.iter_mut().enumerate() {
            *p += re[k] * re[k] + im[k] * im[k];
        }
    }
    let df = fs / len as f64;
    let band: Vec<usize> = (0..power.len())
        .filter(|&k| {
            let f = k as f64 * df;
            f >= f_lo && f <= f_hi
        })
        .collect();
    let total: f64 = band.iter().map(|&k| power[k]).sum();
    if total <= 0.0 {
        return None;
    }
    let peak = *band
        .iter()
        .max_by(|&&a, &&b| power[a].total_cmp(&power[b]))?;
    let fpk = peak as f64 * df;
    let half = (0.1 * fpk).max(2.0 * df);
    let near: f64 = band
        .iter()
        .filter(|&&k| (k as f64 * df - fpk).abs() <= half + 1e-9 * df)
        .map(|&k| power[k])
        .sum();
    Some((fpk, near / total))
}

/// Agreement between the two sensor triads of a six-channel station: the
/// largest absolute normalised cross-correlation, over lags of up to
/// `max_lag` samples, between the time derivative of the velocity triad
/// (central difference) and the acceleration triad, all three components
/// stacked. Ground motion appears on both triads and scores near 1; a
/// disturbance in one sensor's electronics appears on one triad only and
/// scores near 0. Absolute value, so the two sensors' sign conventions need
/// not agree. With `lowpass_hz`, the derivative and the acceleration both
/// pass the same causal 4th-order Butterworth low-pass first, so the
/// comparison is made in the band of interest rather than where
/// differentiation has amplified the velocity sensor's noise. `None` for
/// windows shorter than 3 samples or with no motion, or for a corner the
/// filter design refuses.
pub fn triad_agreement(
    vel: [&[f64]; 3],
    acc: [&[f64]; 3],
    fs: f64,
    max_lag: usize,
    lowpass_hz: Option<f64>,
) -> Option<f64> {
    let len = vel.iter().chain(acc.iter()).map(|c| c.len()).min()?;
    if len < 3 {
        return None;
    }
    // Derivative of each velocity component on samples 1..len-1, and the
    // acceleration on the same samples, both mean-removed.
    let m = len - 2;
    let lowpass = match lowpass_hz {
        Some(fc) => Some(crate::filter::butterworth(4, crate::filter::Band::LowPass, fc, fs).ok()?),
        None => None,
    };
    let prep = |x: Vec<f64>| -> Vec<f64> {
        let x: Vec<f64> = match &lowpass {
            Some(sections) => {
                let mut f = crate::filter::Sos::new(sections.clone());
                x.into_iter().map(|v| f.process(v)).collect()
            }
            None => x,
        };
        let mean = x.iter().sum::<f64>() / x.len() as f64;
        x.into_iter().map(|v| v - mean).collect()
    };
    let d: Vec<Vec<f64>> = vel
        .iter()
        .map(|v| {
            prep(
                (1..len - 1)
                    .map(|k| (v[k + 1] - v[k - 1]) * fs / 2.0)
                    .collect(),
            )
        })
        .collect();
    let a: Vec<Vec<f64>> = acc.iter().map(|x| prep(x[1..len - 1].to_vec())).collect();
    let mut best: Option<f64> = None;
    let max_lag = max_lag.min(m - 1);
    for lag in -(max_lag as i64)..=(max_lag as i64) {
        let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
        for (dc, ac) in d.iter().zip(a.iter()) {
            for (k, &x) in dc.iter().enumerate() {
                let j = k as i64 + lag;
                if j < 0 || j >= m as i64 {
                    continue;
                }
                let y = ac[j as usize];
                sxy += x * y;
                sxx += x * x;
                syy += y * y;
            }
        }
        if sxx > 0.0 && syy > 0.0 {
            let r = (sxy / (sxx * syy).sqrt()).abs();
            best = Some(best.map_or(r, |b: f64| b.max(r)));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concentration_separates_a_tone_from_a_pulse() {
        let fs = 250.0;
        let tone: Vec<f64> = (0..512)
            .map(|k| (2.0 * std::f64::consts::PI * 5.0 * k as f64 / fs).sin())
            .collect();
        let zero = vec![0.0; 512];
        let (f, c) = spectral_concentration(&zero, &tone, &zero, fs, 0.5, 27.0).unwrap();
        assert!((f - 5.0).abs() < fs / 512.0, "{f}");
        assert!(c > 0.95, "tone {c}");
        let mut pulse = vec![0.0; 512];
        pulse[256] = 1.0;
        let (_, c) = spectral_concentration(&pulse, &zero, &zero, fs, 0.5, 27.0).unwrap();
        // A flat spectrum: the share of a 20 % wide band at its peak is small.
        assert!(c < 0.3, "impulse {c}");
        assert_eq!(
            spectral_concentration(&zero, &zero, &zero, fs, 0.5, 27.0),
            None
        );
        assert_eq!(
            spectral_concentration(&zero[..500], &zero[..500], &zero[..500], fs, 0.5, 27.0),
            None
        );
    }

    #[test]
    fn triads_agree_on_motion_and_not_on_a_one_sensor_glitch() {
        let fs = 250.0;
        let v: Vec<f64> = (0..512)
            .map(|k| (2.0 * std::f64::consts::PI * 3.0 * k as f64 / fs).sin())
            .collect();
        let a: Vec<f64> = (0..512)
            .map(|k| {
                2.0 * std::f64::consts::PI
                    * 3.0
                    * (2.0 * std::f64::consts::PI * 3.0 * k as f64 / fs).cos()
            })
            .collect();
        let zero = vec![0.0; 512];
        let r = triad_agreement([&v, &zero, &zero], [&a, &zero, &zero], fs, 5, None).unwrap();
        assert!(r > 0.999, "motion {r}");
        // Opposite sign convention on the accelerometer: still agreement.
        let neg: Vec<f64> = a.iter().map(|x| -x).collect();
        let r = triad_agreement([&v, &zero, &zero], [&neg, &zero, &zero], fs, 5, None).unwrap();
        assert!(r > 0.999, "sign {r}");
        // A step on the velocity triad that the accelerometer does not see.
        let step: Vec<f64> = (0..512).map(|k| if k >= 200 { 1.0 } else { 0.0 }).collect();
        let r = triad_agreement([&step, &zero, &zero], [&a, &zero, &zero], fs, 5, None).unwrap();
        assert!(r < 0.2, "glitch {r}");
        assert_eq!(
            triad_agreement([&zero, &zero, &zero], [&a, &zero, &zero], fs, 5, None),
            None
        );
        // Low-passed comparison of the same motion still agrees.
        let r = triad_agreement([&v, &zero, &zero], [&a, &zero, &zero], fs, 5, Some(27.0)).unwrap();
        assert!(r > 0.999, "low-passed motion {r}");
        // An out-of-range corner is refused, not ignored.
        assert_eq!(
            triad_agreement([&v, &zero, &zero], [&a, &zero, &zero], fs, 5, Some(200.0)),
            None
        );
    }

    #[test]
    fn eigen3_reconstructs_the_matrix() {
        let m = [[4.0, 1.0, -2.0], [1.0, 3.0, 0.5], [-2.0, 0.5, 6.0]];
        let (l, v) = symmetric_eigen3(m);
        assert!(l[0] >= l[1] && l[1] >= l[2]);
        for i in 0..3 {
            for j in 0..3 {
                let r: f64 = (0..3).map(|k| v[i][k] * l[k] * v[j][k]).sum();
                assert!((r - m[i][j]).abs() < 1e-13, "{i}{j}: {r} vs {}", m[i][j]);
                let o: f64 = (0..3).map(|k| v[k][i] * v[k][j]).sum();
                let want = if i == j { 1.0 } else { 0.0 };
                assert!((o - want).abs() < 1e-14, "orthonormal {i}{j}");
            }
        }
    }

    #[test]
    fn pure_linear_motion_is_fully_rectilinear() {
        // Motion along azimuth 30 deg, incidence 40 deg.
        let (az, inc) = (30f64.to_radians(), 40f64.to_radians());
        let d = (inc.cos(), inc.sin() * az.cos(), inc.sin() * az.sin());
        let w: Vec<f64> = (0..400).map(|k| (k as f64 * 0.07).sin()).collect();
        let z: Vec<f64> = w.iter().map(|x| x * d.0).collect();
        let n: Vec<f64> = w.iter().map(|x| x * d.1).collect();
        let e: Vec<f64> = w.iter().map(|x| x * d.2).collect();
        let f = flinn(&z, &n, &e, 0.0).unwrap();
        assert!((f.rectilinearity - 1.0).abs() < 1e-6, "{f:?}");
        assert!(
            (f.azimuth_deg - 30.0).abs() < 1e-9 && (f.incidence_deg - 40.0).abs() < 1e-9,
            "{f:?}"
        );
    }

    #[test]
    fn degenerate_inputs() {
        assert_eq!(flinn(&[1.0], &[2.0], &[3.0], 0.0), None);
        assert_eq!(flinn(&[0.0; 10], &[0.0; 10], &[0.0; 10], 0.0), None);
    }
}
