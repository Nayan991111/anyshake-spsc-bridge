//! Checks the daemon's live H/V output (`--hvsr-out DIR`) recorded while
//! Observer ran on the Explorer simulator: each report's mean curve is
//! recomputed from the test signal at the window starts it lists and must
//! print identically, frequency by frequency. Every window start must name
//! its sample within the simulator's `--phase-ms` and `--jitter-ms`.
//!
//! ```text
//! cargo run --release --example hvsr_check -- --dir DIR [--seed 1] [--rate 250]
//!     [--phase-ms 0] [--jitter-ms 0]
//! ```
//!
//! Assumes the default spectral settings and `--hvsr EHN,EHE,EHZ`
//! (test-signal channels 3, 2, 1).

use anyshake_spsc_bridge::explorer::{SampleType, TestSignal, Timing};
use anyshake_spsc_bridge::hvsr::{Hvsr, HvsrConfig, HvsrStats};

fn main() {
    let (mut dir, mut seed, mut rate) = (String::new(), 1u64, 250u32);
    let mut timing = Timing::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let v = args.next().unwrap_or_default();
        match a.as_str() {
            "--dir" => dir = v,
            "--seed" => seed = v.parse().expect("--seed"),
            "--rate" => rate = v.parse().expect("--rate"),
            "--phase-ms" => timing.phase_ms = v.parse().expect("--phase-ms"),
            "--jitter-ms" => timing.jitter_ms = v.parse().expect("--jitter-ms"),
            _ => {
                eprintln!("usage: hvsr_check --dir DIR [--seed N] [--rate SPS] [--phase-ms MS] [--jitter-ms MS]");
                std::process::exit(2);
            }
        }
    }
    let text = std::fs::read_to_string(format!("{dir}/hvsr.csv")).unwrap_or_default();
    let mut lines = text.lines();
    let header: Vec<&str> = lines.next().unwrap_or("").split(',').collect();
    let cfg = HvsrConfig::default();
    let want_header: Vec<String> = cfg.frequencies.iter().map(|f| format!("{f:.6}")).collect();
    let (mut reports, mut bad) = (0u64, 0u64);
    if header.get(11..) != Some(&want_header.iter().map(String::as_str).collect::<Vec<_>>()[..]) {
        eprintln!("hvsr.csv: frequencies differ from the default settings");
        bad += 1;
    }
    let sig = TestSignal::new(seed, rate);
    for line in lines {
        let f: Vec<&str> = line.split(',').collect();
        reports += 1;
        let window_s: f64 = f[2].parse().expect("window_s");
        let n = (window_s * f64::from(rate)).round() as usize;
        let mut eng = Hvsr::new(f64::from(rate), n, &cfg).expect("settings");
        let mut curves = Vec::new();
        let mut off_grid = false;
        for t in f[10].split(' ') {
            let t: i64 = t.parse().expect("window start");
            let Some(n0) = timing.sample_index(t, rate) else {
                off_grid = true;
                break;
            };
            let comp = |ch: usize| {
                let mut v = vec![0i32; n];
                sig.fill(ch, SampleType::Int32, n0, &mut v);
                v.into_iter().map(f64::from).collect::<Vec<f64>>()
            };
            curves.push(eng.window_curve(&comp(3), &comp(2), &comp(1)));
        }
        let st = HvsrStats::new(&cfg.frequencies, &curves);
        let want: Vec<String> = st.mean.iter().map(|v| format!("{v:.6}")).collect();
        if off_grid {
            eprintln!("report from {}: a window start is further from the sample grid than {timing:?} allows", f[0]);
            bad += 1;
        } else if f[11..] == want.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            println!(
                "report from {}: {} windows, {} values identical",
                f[0],
                curves.len(),
                want.len()
            );
        } else {
            eprintln!("report from {}: mean curve differs", f[0]);
            bad += 1;
        }
    }
    println!("hvsr_check: {reports} reports, {bad} differing");
    let pass = reports > 0 && bad == 0;
    println!("hvsr_check: {}", if pass { "PASS" } else { "FAIL" });
    std::process::exit(if pass { 0 } else { 1 });
}
