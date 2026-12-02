//! H/V against hvsrpy 2.1.0 (`tools/gen_hvsr_reference.py`): the same
//! windows, window by window, then the statistics and the SESAME verdicts.
//! Case A: a resonator with a known 2 Hz peak; case B: no resonance;
//! case C: a damped soil layer over a half-space (Vs 200 m/s, H 25 m).

use anyshake_spsc_bridge::explorer::{SampleType, TestSignal};
use anyshake_spsc_bridge::hvsr::{geomspace, Hvsr, HvsrConfig, HvsrStats, Sesame};
use std::collections::HashMap;

fn reference() -> HashMap<String, Vec<f64>> {
    let text = include_str!("data/hvsr_reference.txt");
    let mut out = HashMap::new();
    let mut lines = text.lines().filter(|l| !l.starts_with('#'));
    while let Some(head) = lines.next() {
        let (name, count) = head.strip_prefix('[').unwrap().split_once("] ").unwrap();
        let n: usize = count.parse().unwrap();
        let v = (0..n)
            .map(|_| lines.next().unwrap().parse().unwrap())
            .collect();
        out.insert(name.to_owned(), v);
    }
    out
}

fn stored(raw: &[u8]) -> [Vec<f64>; 3] {
    let n = raw.len() / 6;
    let comp = |k: usize| {
        raw[2 * k * n..2 * (k + 1) * n]
            .chunks_exact(2)
            .map(|b| f64::from(i16::from_le_bytes([b[0], b[1]])))
            .collect()
    };
    [comp(0), comp(1), comp(2)]
}

fn site_a() -> [Vec<f64>; 3] {
    stored(include_bytes!("data/hvsr_site_a.i16"))
}

fn site_c() -> [Vec<f64>; 3] {
    stored(include_bytes!("data/hvsr_site_c.i16"))
}

fn site_b() -> [Vec<f64>; 3] {
    let s = TestSignal::new(5, 100);
    let n = 24_001;
    let comp = |ch: usize| {
        (0..n)
            .map(|i| f64::from(s.value(ch, SampleType::Int32, i as i64)))
            .collect()
    };
    [comp(1), comp(2), comp(3)]
}

/// hvsrpy's split: windows of round(L fs) + 1 samples, consecutive windows
/// sharing one sample.
fn windows(x: &[f64], fs: f64, window_s: f64) -> Vec<&[f64]> {
    let spw = (window_s * fs) as usize + 1;
    (0..x.len() / (spw - 1))
        .map(|k| &x[k * (spw - 1)..k * (spw - 1) + spw])
        .collect()
}

fn rel(a: f64, b: f64) -> f64 {
    (a - b).abs() / b.abs().max(1e-300)
}

fn check(case: &str, data: [Vec<f64>; 3]) {
    let r = reference();
    let get = |k: &str| &r[&format!("{case}_{k}")];
    let freqs = get("frequency").clone();
    let (fs, window_s) = (get("fs")[0], get("window_s")[0]);
    let cfg = HvsrConfig {
        frequencies: freqs.clone(),
        ..HvsrConfig::default()
    };
    let [ns, ew, vt] = &data;
    let (wn, we, wz) = (
        windows(ns, fs, window_s),
        windows(ew, fs, window_s),
        windows(vt, fs, window_s),
    );
    let mut eng = Hvsr::new(fs, wn[0].len(), &cfg).unwrap();
    assert_eq!(eng.window_len() as f64, get("window_len")[0]);
    assert_eq!(eng.nfft() as f64, get("nfft")[0]);

    let curves: Vec<Vec<f64>> = (0..wn.len())
        .map(|k| eng.window_curve(wn[k], we[k], wz[k]))
        .collect();
    let want = get("curves");
    assert_eq!(curves.len() * freqs.len(), want.len());
    let mut worst = 0.0f64;
    for (k, c) in curves.iter().enumerate() {
        for (j, &v) in c.iter().enumerate() {
            worst = worst.max(rel(v, want[k * freqs.len() + j]));
        }
    }
    eprintln!("{case}: per-window H/V worst relative difference {worst:.1e}");
    assert!(worst < 1e-9, "{case}: {worst:e}");

    let st = HvsrStats::new(&freqs, &curves);
    let (mut wm, mut ws) = (0.0f64, 0.0f64);
    for j in 0..freqs.len() {
        wm = wm.max(rel(st.mean[j], get("mean")[j]));
        ws = ws.max((st.std_ln[j] - get("std_ln")[j]).abs());
    }
    eprintln!("{case}: mean curve {wm:.1e} relative, std of ln {ws:.1e} absolute");
    assert!(wm < 1e-9 && ws < 1e-9);
    let f0: Vec<f64> = st.window_f0.iter().map(|f| f.unwrap()).collect();
    assert_eq!(
        &f0,
        get("window_f0"),
        "{case}: window peaks on the same grid points"
    );
    assert!(rel(st.f0_mean_lognormal().unwrap(), get("f0_mean_lognormal")[0]) < 1e-12);
    let sigma_f = st.f0_std_normal().unwrap();
    assert!(rel(sigma_f, get("f0_std_normal")[0]) < 1e-12);

    let s = Sesame::assess(&freqs, &st, window_s, sigma_f).unwrap();
    let as_f = |b: &[bool]| {
        b.iter()
            .map(|&x| f64::from(u8::from(x)))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        &as_f(&s.reliability),
        get("reliability"),
        "{case}: reliability"
    );
    assert_eq!(&as_f(&s.clarity), get("clarity"), "{case}: clarity");
    eprintln!(
        "{case}: f0 = {:.3} Hz, A0 = {:.2}, reliability {:?}, clarity {:?}",
        s.f0, s.a0, s.reliability, s.clarity
    );
}

#[test]
fn site_with_a_2_hz_resonance_matches_hvsrpy_and_passes_sesame() {
    check("a", site_a());
    let r = reference();
    assert!(r["a_reliability"].iter().all(|&v| v == 1.0));
    assert!(r["a_clarity"].iter().all(|&v| v == 1.0));
    // The resonator 1 / (1 - 2 r cos(w0) z^-1 + r^2 z^-2), r = 1 - w0 / (2Q),
    // peaks where cos(w) = (1 + r^2) cos(w0) / (2 r): 1.984 Hz for 2 Hz, Q = 4.
    let w0 = 2.0 * std::f64::consts::PI * 2.0 / 100.0;
    let rr = 1.0 - w0 / 8.0;
    let f_res =
        ((1.0 + rr * rr) * w0.cos() / (2.0 * rr)).acos() * 100.0 / (2.0 * std::f64::consts::PI);
    assert!((f_res - 1.9841).abs() < 1e-4, "{f_res}");
    // With 12 windows the estimate scatters: require the mean-curve peak
    // within two standard deviations of the window peaks (sigma_f).
    let f0 = r["a_frequency"][anyshake_spsc_bridge::hvsr::peak_index(&r["a_mean"]).unwrap()];
    let sigma_f = r["a_f0_std_normal"][0];
    assert!(
        (f0 - f_res).abs() < 2.0 * sigma_f,
        "f0 {f0}, resonance {f_res}, sigma_f {sigma_f}"
    );
}

#[test]
fn site_without_resonance_matches_hvsrpy_and_is_not_clear() {
    check("b", site_b());
    let clear = reference()["b_clarity"]
        .iter()
        .filter(|&&v| v == 1.0)
        .count();
    assert!(clear < 5);
}

#[test]
fn geomspace_matches_numpy() {
    let r = reference();
    for (a, b) in geomspace(0.2, 40.0, 150).iter().zip(&r["a_frequency"]) {
        assert!(rel(*a, *b) < 1e-14, "{a} vs {b}");
    }
}

/// The damped-layer transfer function |1 / (cos(k* H) + i a* sin(k* H))|.
fn layer_amplification(f: f64) -> f64 {
    let (vs, h, a, xi) = (200.0f64, 25.0f64, 0.25f64, 0.05f64);
    // k* H = w H / (Vs (1 + i xi)) = w H (1 - i xi) / (Vs (1 + xi^2)).
    let c = 2.0 * std::f64::consts::PI * f * h / (vs * (1.0 + xi * xi));
    let (re, im) = (c, -c * xi);
    // cos and sin of a complex argument.
    let (cos_re, cos_im) = (re.cos() * im.cosh(), -re.sin() * im.sinh());
    let (sin_re, sin_im) = (re.sin() * im.cosh(), re.cos() * im.sinh());
    // i a (1 + i xi) = -a xi + i a.
    let (mr, mi) = (-a * xi, a);
    let (pr, pi) = (mr * sin_re - mi * sin_im, mr * sin_im + mi * sin_re);
    1.0 / (cos_re + pr).hypot(cos_im + pi)
}

#[test]
fn layered_site_matches_hvsrpy_and_recovers_the_layer_resonance() {
    check("c", site_c());
    let r = reference();
    let f = &r["c_frequency"];
    // The analytic peak of the damped layer, by a fine scan.
    let f_true = (0..200_000)
        .map(|i| 0.5 + i as f64 * 1e-4)
        .max_by(|&x, &y| layer_amplification(x).total_cmp(&layer_amplification(y)))
        .unwrap();
    assert!((f_true - 1.965).abs() < 1e-3, "{f_true}");
    // Recovered to within one step of the output grid (3.1%).
    let f0 = f[anyshake_spsc_bridge::hvsr::peak_index(&r["c_mean"]).unwrap()];
    let step = (f[1] / f[0]).ln();
    assert!((f0 / f_true).ln().abs() < step, "f0 {f0} vs layer {f_true}");
    // Reliable, and clear by SESAME's five-of-six rule.
    assert!(r["c_reliability"].iter().all(|&v| v == 1.0));
    assert!(r["c_clarity"].iter().filter(|&&v| v == 1.0).count() >= 5);
}
