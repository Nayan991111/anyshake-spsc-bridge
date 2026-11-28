//! Peterson (1993) New Low / New High Noise Models, ground acceleration
//! power in dB re 1 (m/s²)²/Hz, defined for periods 0.1 s to 100 000 s.
//!
//! Each model is piecewise `A + B · log10(T)` on period intervals starting at
//! the tabulated periods (Peterson, USGS Open-File Report 93-322, Table 1).

/// (period start s, A, B) rows of the NLNM.
const NLNM: [(f64, f64, f64); 21] = [
    (0.10, -162.36, 5.64),
    (0.17, -166.7, 0.0),
    (0.40, -170.0, -8.30),
    (0.80, -166.4, 28.90),
    (1.24, -168.60, 52.48),
    (2.40, -159.98, 29.81),
    (4.30, -141.10, 0.0),
    (5.00, -71.36, -99.77),
    (6.00, -97.26, -66.49),
    (10.00, -132.18, -31.57),
    (12.00, -205.27, 36.16),
    (15.60, -37.65, -104.33),
    (21.90, -114.37, -47.10),
    (31.60, -160.58, -16.28),
    (45.00, -187.50, 0.0),
    (70.00, -216.47, 15.70),
    (101.00, -185.00, 0.0),
    (154.00, -168.34, -7.61),
    (328.00, -217.43, 11.90),
    (600.00, -258.28, 26.60),
    (10000.0, -346.88, 48.75),
];

/// (period start s, A, B) rows of the NHNM.
const NHNM: [(f64, f64, f64); 11] = [
    (0.10, -108.73, -17.23),
    (0.22, -150.34, -80.50),
    (0.32, -122.31, -23.87),
    (0.80, -116.85, 32.51),
    (3.80, -108.48, 18.08),
    (4.60, -74.66, -32.95),
    (6.30, 0.66, -127.18),
    (7.90, -93.37, -22.42),
    (15.40, 73.54, -162.98),
    (20.00, -151.52, 10.01),
    (354.80, -206.66, 31.63),
];

const T_MAX: f64 = 100_000.0;

fn eval(table: &[(f64, f64, f64)], period_s: f64) -> Option<f64> {
    if !(table[0].0..=T_MAX).contains(&period_s) {
        return None;
    }
    let &(_, a, b) = table.iter().rev().find(|row| row.0 <= period_s)?;
    Some(a + b * period_s.log10())
}

/// NLNM at `period_s`, or `None` outside 0.1 to 100 000 s.
pub fn nlnm_db(period_s: f64) -> Option<f64> {
    eval(&NLNM, period_s)
}

/// NHNM at `period_s`, or `None` outside 0.1 to 100 000 s.
pub fn nhnm_db(period_s: f64) -> Option<f64> {
    eval(&NHNM, period_s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_and_ordering() {
        assert_eq!(nlnm_db(0.05), None);
        assert_eq!(nhnm_db(200_000.0), None);
        // The high model lies above the low model everywhere.
        let mut t = 0.1;
        while t <= T_MAX {
            assert!(nhnm_db(t).unwrap() > nlnm_db(t).unwrap(), "T = {t}");
            t *= 1.1;
        }
    }

    #[test]
    fn tabulated_breakpoint_values() {
        // At T = 1 s, log10(T) = 0, so the value is the row's A.
        assert!((nlnm_db(1.0).unwrap() - (-166.4)).abs() < 1e-12);
        assert!((nhnm_db(1.0).unwrap() - (-116.85)).abs() < 1e-12);
    }
}
