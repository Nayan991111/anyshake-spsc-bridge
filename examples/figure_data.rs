//! Writes the data behind the README figures: this crate's own engine outputs
//! on the inputs the reference tests use. `tools/figures/make_figures.py`
//! recomputes the independent references (ObsPy, the committed hvsrpy
//! outputs), checks agreement, and only then draws.
//!
//! cargo run --release --example figure_data -- DIR

use anyshake_spsc_bridge::hvsr::{Hvsr, HvsrConfig, HvsrStats, Sesame};
use anyshake_spsc_bridge::ppsd::{Ppsd, PpsdConfig};
use anyshake_spsc_bridge::response::Response;
use anyshake_spsc_bridge::synth::{Arrival, Synth};
use anyshake_spsc_bridge::trigger::{ClassicStaLta, Hysteresis, RecursiveStaLta, Transition};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn reference(text: &str) -> HashMap<String, Vec<f64>> {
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

/// hvsrpy's split, as in tests/hvsr_reference.rs.
fn windows(x: &[f64], fs: f64, window_s: f64) -> Vec<&[f64]> {
    let spw = (window_s * fs) as usize + 1;
    (0..x.len() / (spw - 1))
        .map(|k| &x[k * (spw - 1)..k * (spw - 1) + spw])
        .collect()
}

fn write(dir: &Path, name: &str, body: &str) {
    std::fs::write(dir.join(name), body).expect("write");
}

fn hvsr(dir: &Path, r: &HashMap<String, Vec<f64>>, case: &str, data: &[Vec<f64>; 3]) {
    let get = |k: &str| &r[&format!("{case}_{k}")];
    let freqs = get("frequency").clone();
    let (fs, window_s) = (get("fs")[0], get("window_s")[0]);
    let cfg = HvsrConfig {
        frequencies: freqs.clone(),
        ..HvsrConfig::default()
    };
    let (wn, we, wz) = (
        windows(&data[0], fs, window_s),
        windows(&data[1], fs, window_s),
        windows(&data[2], fs, window_s),
    );
    let mut eng = Hvsr::new(fs, wn[0].len(), &cfg).unwrap();
    let curves: Vec<Vec<f64>> = (0..wn.len())
        .map(|k| eng.window_curve(wn[k], we[k], wz[k]))
        .collect();
    let st = HvsrStats::new(&freqs, &curves);
    let sigma_f = st.f0_std_normal().unwrap();
    let s = Sesame::assess(&freqs, &st, window_s, sigma_f).unwrap();
    let mut csv = String::from("frequency_hz,mean,std_ln");
    for k in 0..curves.len() {
        let _ = write!(csv, ",window_{k}");
    }
    csv.push('\n');
    for (j, f) in freqs.iter().enumerate() {
        let _ = write!(csv, "{f:.17e},{:.17e},{:.17e}", st.mean[j], st.std_ln[j]);
        for c in &curves {
            let _ = write!(csv, ",{:.17e}", c[j]);
        }
        csv.push('\n');
    }
    write(dir, &format!("hvsr_{case}.csv"), &csv);
    let b = |v: &[bool]| {
        v.iter()
            .map(|&x| u8::from(x).to_string())
            .collect::<Vec<_>>()
            .join(" ")
    };
    write(
        dir,
        &format!("hvsr_{case}_summary.txt"),
        &format!(
            "windows {}\nwindow_s {window_s}\nf0 {:.17e}\na0 {:.17e}\nf0_mean_lognormal {:.17e}\nsigma_f {:.17e}\nreliability {}\nclarity {}\n",
            curves.len(),
            s.f0,
            s.a0,
            st.f0_mean_lognormal().unwrap(),
            sigma_f,
            b(&s.reliability),
            b(&s.clarity)
        ),
    );
}

/// A synthetic day for the PPSD figure: 24 hourly segments at 100 SPS whose
/// noise level follows a daily cycle, with three local events.
fn ppsd_day(dir: &Path) {
    const FS: f64 = 100.0;
    let hour = (3600.0 * FS) as usize;
    let mut trace = Vec::with_capacity(24 * hour);
    for h in 0..24u64 {
        let level = 400.0 * (1.0 + 0.75 * (2.0 * std::f64::consts::PI * h as f64 / 24.0).sin());
        let arrivals = match h {
            3 => vec![(1200.0, 60_000.0, 2.5, 25.0)],
            11 => vec![(600.0, 150_000.0, 1.2, 60.0)],
            19 => vec![(2400.0, 30_000.0, 6.0, 8.0)],
            _ => vec![],
        }
        .into_iter()
        .map(|(onset_s, amplitude, freq_hz, decay_s)| Arrival {
            onset_s,
            amplitude,
            freq_hz,
            decay_s,
        })
        .collect();
        let mut s = Synth::new(5000 + h, FS, level, arrivals);
        let mut v = vec![0i32; hour];
        s.fill(&mut v);
        trace.extend(v);
    }
    let raw: Vec<u8> = trace.iter().flat_map(|v| v.to_le_bytes()).collect();
    std::fs::write(dir.join("ppsd_day.i32"), raw).expect("write");

    let response = Response::e_c111g_velocity();
    let cfg = PpsdConfig::default();
    let mut p = Ppsd::new(FS, &response, &cfg).unwrap();
    let (len, step) = (p.window_len(), p.window_len() / 2);
    let mut csv = String::from("start_sample");
    for t in p.period_centers() {
        let _ = write!(csv, ",{t:.17e}");
    }
    csv.push('\n');
    let mut start = 0;
    while start + len <= trace.len() {
        let w: Vec<f64> = trace[start..start + len]
            .iter()
            .map(|&v| f64::from(v))
            .collect();
        let got = p.process_window(&w);
        let _ = write!(csv, "{start}");
        for v in got {
            // f32 bit pattern, so the comparison with ObsPy is exact.
            let _ = write!(csv, ",{}", v.to_bits());
        }
        csv.push('\n');
        start += step;
    }
    write(dir, "ppsd_day_binned.csv", &csv);
    let mut h = String::new();
    let _ = writeln!(
        h,
        "db_edges {}",
        p.db_edges()
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(" ")
    );
    let _ = writeln!(
        h,
        "histogram {}",
        p.histogram()
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(" ")
    );
    // |H(f)|^2 of the response used, so the figure script can check that
    // ObsPy is given the same instrument.
    let freqs: Vec<f64> = (0..41)
        .map(|k| 0.01 * 5000f64.powf(k as f64 / 40.0))
        .collect();
    let _ = writeln!(
        h,
        "response_freqs {}",
        freqs
            .iter()
            .map(|f| format!("{f:.17e}"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let _ = writeln!(
        h,
        "response_power_gain {}",
        freqs
            .iter()
            .map(|&f| format!("{:.17e}", response.power_gain(f)))
            .collect::<Vec<_>>()
            .join(" ")
    );
    write(dir, "ppsd_day_histogram.txt", &h);
}

/// The trigger reference trace of tests/reference.rs, our classic and
/// recursive STA/LTA, and the classic picks at on 3.5 / off 1.5.
fn stalta(dir: &Path) {
    const FS: f64 = 100.0;
    const N: usize = 12_000;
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
    let (nsta, nlta) = (100, 1000);
    let mut c = ClassicStaLta::new(nsta, nlta).unwrap();
    let mut rr = RecursiveStaLta::new(nsta, nlta).unwrap();
    let mut h = Hysteresis::new(3.5, 1.5).unwrap();
    let mut csv = String::from("sample,counts,classic,recursive\n");
    let mut picks = String::new();
    for (i, &x) in v.iter().enumerate() {
        let a = c.update(f64::from(x)).unwrap_or(0.0);
        let b = rr.update(f64::from(x)).unwrap_or(0.0);
        if let Some(Transition::Off(t)) = h.update(i as u64, Some(a)) {
            let _ = writeln!(picks, "{} {}", t.on, t.off);
        }
        let _ = writeln!(csv, "{i},{x},{a:.17e},{b:.17e}");
    }
    if let Some(t) = h.finish() {
        let _ = writeln!(picks, "{} {}", t.on, t.off);
    }
    write(dir, "stalta.csv", &csv);
    write(dir, "stalta_picks.txt", &picks);
}

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| {
        eprintln!("usage: figure_data DIR");
        std::process::exit(2)
    }));
    std::fs::create_dir_all(&dir).expect("create dir");
    let r = reference(include_str!("../tests/data/hvsr_reference.txt"));
    hvsr(
        &dir,
        &r,
        "a",
        &stored(include_bytes!("../tests/data/hvsr_site_a.i16")),
    );
    hvsr(
        &dir,
        &r,
        "c",
        &stored(include_bytes!("../tests/data/hvsr_site_c.i16")),
    );
    ppsd_day(&dir);
    stalta(&dir);
    eprintln!("figure data written to {}", dir.display());
}
