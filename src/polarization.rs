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

#[cfg(test)]
mod tests {
    use super::*;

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
