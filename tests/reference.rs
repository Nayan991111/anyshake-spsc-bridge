//! Numerical agreement with SciPy and ObsPy.
//!
//! `tests/data/reference.txt` is produced by `tools/gen_reference.py`; the
//! constants here must match that script.

use anyshake_spsc_bridge::filter::{butterworth, notch, Band, Sos};
use anyshake_spsc_bridge::synth::{Arrival, Synth};
use anyshake_spsc_bridge::trigger::{ClassicStaLta, Hysteresis, RecursiveStaLta, Transition};
use std::collections::HashMap;
use std::f64::consts::PI;

const FS: f64 = 100.0;
const N: usize = 12_000;
const NSTA: usize = 100;
const NLTA: usize = 1000;
const STEP: usize = 10;

fn reference() -> HashMap<String, Vec<f64>> {
    let text = include_str!("data/reference.txt");
    let mut out = HashMap::new();
    let mut lines = text.lines().filter(|l| !l.starts_with('#'));
    while let Some(head) = lines.next() {
        let head = head.strip_prefix('[').expect("section header");
        let (name, count) = head.split_once("] ").expect("name and count");
        let count: usize = count.parse().unwrap();
        let values = (0..count)
            .map(|_| lines.next().unwrap().parse::<f64>().unwrap())
            .collect();
        out.insert(name.to_owned(), values);
    }
    out
}

fn trace() -> Vec<i32> {
    let arrivals = vec![
        Arrival {
            onset_s: 60.0,
            amplitude: 2000.0,
            freq_hz: 5.0,
            decay_s: 3.0,
        },
        Arrival {
            onset_s: 90.0,
            amplitude: 800.0,
            freq_hz: 8.0,
            decay_s: 1.5,
        },
    ];
    let mut s = Synth::new(2026, FS, 100.0, arrivals);
    let mut v = vec![0i32; N];
    s.fill(&mut v);
    v
}

fn assert_close(name: &str, got: &[f64], want: &[f64], rel: f64) {
    assert_eq!(got.len(), want.len(), "{name}: length");
    let scale = want.iter().fold(0.0f64, |m, v| m.max(v.abs())).max(1e-300);
    let worst = got
        .iter()
        .zip(want)
        .map(|(g, w)| (g - w).abs() / scale)
        .fold(0.0, f64::max);
    eprintln!("{name}: worst error {worst:.2e} of full scale (limit {rel:.0e})");
    assert!(
        worst <= rel,
        "{name}: worst error {worst:e} of full scale exceeds {rel:e}"
    );
}

#[test]
fn rust_and_python_generators_agree_bit_for_bit() {
    let r = reference();
    let want: Vec<i32> = r["trace"].iter().map(|&v| v as i32).collect();
    assert_eq!(trace(), want);
}

#[test]
fn classic_sta_lta_matches_obspy() {
    let r = reference();
    let mut d = ClassicStaLta::new(NSTA, NLTA).unwrap();
    let cf: Vec<f64> = trace()
        .iter()
        .map(|&x| d.update(f64::from(x)).unwrap_or(0.0))
        .collect();
    let sub: Vec<f64> = cf.iter().step_by(STEP).copied().collect();
    assert_close("classic", &sub, &r["classic_every10"], 1e-10);

    let mut h = Hysteresis::new(3.5, 1.5).unwrap();
    let mut picks = Vec::new();
    for (i, &v) in cf.iter().enumerate() {
        if let Some(Transition::Off(t)) = h.update(i as u64, Some(v)) {
            picks.extend([t.on as f64, t.off as f64]);
        }
    }
    if let Some(t) = h.finish() {
        picks.extend([t.on as f64, t.off as f64]);
    }
    assert_eq!(picks, r["classic_picks"], "trigger_onset picks");
}

#[test]
fn recursive_sta_lta_matches_obspy() {
    let r = reference();
    let mut d = RecursiveStaLta::new(NSTA, NLTA).unwrap();
    let cf: Vec<f64> = trace()
        .iter()
        .map(|&x| d.update(f64::from(x)).unwrap_or(0.0))
        .collect();
    let sub: Vec<f64> = cf.iter().step_by(STEP).copied().collect();
    assert_close("recursive", &sub, &r["recursive_every10"], 1e-12);
}

#[test]
fn filters_match_scipy() {
    let r = reference();
    let fs = 250.0;
    let input: Vec<f64> = (0..5000)
        .map(|n| {
            let t = n as f64 / fs;
            (if n == 0 { 1000.0 } else { 0.0 })
                + (if n >= 100 { 500.0 } else { 0.0 })
                + 1000.0 * (2.0 * PI * 0.1 * t).sin()
                + 300.0 * (2.0 * PI * 50.0 * t).sin()
                + 50.0 * (2.0 * PI * 7.3 * t).sin()
        })
        .collect();
    let freqs = [
        0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 20.0, 49.0, 50.0, 51.0, 100.0, 120.0,
    ];
    let designs = [
        ("hp4_0.5", butterworth(4, Band::HighPass, 0.5, fs).unwrap()),
        ("lp3_20", butterworth(3, Band::LowPass, 20.0, fs).unwrap()),
        ("notch50_q30", vec![notch(50.0, 30.0, fs).unwrap()]),
    ];
    for (name, sections) in designs {
        let mut f = Sos::new(sections);
        let mags: Vec<f64> = freqs.iter().map(|&hz| f.magnitude(hz, fs)).collect();
        assert_close(
            &format!("{name} |H|"),
            &mags,
            &r[&format!("{name}_mag")],
            1e-10,
        );
        let out: Vec<f64> = input.iter().map(|&x| f.process(x)).collect();
        let sub: Vec<f64> = out.iter().step_by(STEP).copied().collect();
        assert_close(
            &format!("{name} output"),
            &sub,
            &r[&format!("{name}_out_every10")],
            1e-9,
        );
    }
    // The notch is a single section, so its coefficients must agree directly.
    let n = notch(50.0, 30.0, fs).unwrap();
    let mine = [n.b[0], n.b[1], n.b[2], n.a[0], n.a[1]];
    assert_close(
        "notch coefficients",
        &mine,
        &r["notch50_q30_coeffs_b0b1b2a1a2"],
        1e-14,
    );
}
