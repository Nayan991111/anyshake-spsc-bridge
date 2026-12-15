//! Agreement with ObsPy's `obspy.signal.polarization.flinn` on P, SH,
//! Rayleigh, building-sway, isotropic and raw-count cases. Reference data
//! and the input samples themselves: `tools/gen_polarization_reference.py`.

use anyshake_spsc_bridge::polarization::flinn;

fn nums(line: &str) -> Vec<f64> {
    line.split_whitespace()
        .map(|x| x.parse().unwrap())
        .collect()
}

/// Angular difference modulo 180 deg (the azimuth's own period).
fn az_diff(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(180.0);
    d.min(180.0 - d)
}

#[test]
fn flinn_matches_obspy() {
    let text = include_str!("data/polarization_reference.txt");
    let lines: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
    let mut cases = 0;
    let (mut worst_angle, mut worst_ratio, mut worst_eig) = (0.0f64, 0.0f64, 0.0f64);
    let mut i = 0;
    while i < lines.len() {
        let name = lines[i];
        assert!(name.starts_with('['), "bad layout at {name}");
        let (z, n, e) = (nums(lines[i + 1]), nums(lines[i + 2]), nums(lines[i + 3]));
        let want = nums(lines[i + 4]);
        let want_eig = nums(lines[i + 5]);
        let f = flinn(&z, &n, &e, 0.0).expect(name);
        let da = az_diff(f.azimuth_deg, want[0]);
        let di = (f.incidence_deg - want[1]).abs();
        let dr = (f.rectilinearity - want[2]).abs();
        let dp = (f.planarity - want[3]).abs();
        let de = (0..3)
            .map(|k| (f.eigenvalues[k] - want_eig[k]).abs() / want_eig[0])
            .fold(0.0, f64::max);
        println!(
            "{name:<24} az {:>9.4} inc {:>7.4} rect {:.6} plan {:.6} | d_az {da:.1e} d_inc {di:.1e} d_rect {dr:.1e} d_plan {dp:.1e} d_eig/l0 {de:.1e}",
            f.azimuth_deg, f.incidence_deg, f.rectilinearity, f.planarity
        );
        assert!(da < 1e-9 && di < 1e-9, "{name}: angles {f:?} vs {want:?}");
        assert!(dr < 1e-12 && dp < 1e-12, "{name}: ratios {f:?} vs {want:?}");
        assert!(
            de < 1e-13,
            "{name}: eigenvalues {:?} vs {want_eig:?}",
            f.eigenvalues
        );
        worst_angle = worst_angle.max(da).max(di);
        worst_ratio = worst_ratio.max(dr).max(dp);
        worst_eig = worst_eig.max(de);
        cases += 1;
        i += 6;
    }
    assert_eq!(cases, 8);
    println!("{cases} cases: worst angle {worst_angle:.1e} deg, worst rect/plan {worst_ratio:.1e}, worst eigenvalue {worst_eig:.1e} of l0");
}
