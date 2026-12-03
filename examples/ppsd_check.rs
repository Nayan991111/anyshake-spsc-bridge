//! Checks the daemon's live PPSD output (`--ppsd-out DIR`) recorded while
//! Observer ran on the Explorer simulator: every window is recomputed
//! offline from the test signal at the window's start time and must print
//! identically, period by period. The start time must name its sample
//! within the simulator's `--phase-ms` and `--jitter-ms`.
//!
//! ```text
//! cargo run --release --example ppsd_check -- --dir DIR [--seed 1] [--rate 250] [--length 3600]
//!     [--phase-ms 0] [--jitter-ms 0]
//! ```

use anyshake_spsc_bridge::explorer::{SampleType, TestSignal, Timing};
use anyshake_spsc_bridge::ppsd::{Ppsd, PpsdConfig};
use anyshake_spsc_bridge::response::Response;

fn main() {
    let (mut dir, mut seed, mut rate, mut length) = (String::new(), 1u64, 250u32, 3600.0f64);
    let mut timing = Timing::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let v = args.next().unwrap_or_default();
        match a.as_str() {
            "--dir" => dir = v,
            "--seed" => seed = v.parse().expect("--seed"),
            "--rate" => rate = v.parse().expect("--rate"),
            "--length" => length = v.parse().expect("--length"),
            "--phase-ms" => timing.phase_ms = v.parse().expect("--phase-ms"),
            "--jitter-ms" => timing.jitter_ms = v.parse().expect("--jitter-ms"),
            _ => {
                eprintln!("usage: ppsd_check --dir DIR [--seed N] [--rate SPS] [--length S] [--phase-ms MS] [--jitter-ms MS]");
                std::process::exit(2);
            }
        }
    }
    let codes = ["EHZ", "EHE", "EHN", "ENZ", "ENE", "ENN"];
    let cfg = PpsdConfig {
        ppsd_length_s: length,
        ..PpsdConfig::default()
    };
    let sig = TestSignal::new(seed, rate);
    let (mut windows, mut bad) = (0u64, 0u64);
    for (i, code) in codes.iter().enumerate() {
        let path = format!("{dir}/ppsd_{code}.csv");
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let (id, t, resp) = if i < 3 {
            (i + 1, SampleType::Int32, Response::e_c111g_velocity())
        } else {
            (i + 1, SampleType::Int16, Response::e_c111g_acceleration())
        };
        let mut p = Ppsd::new(f64::from(rate), &resp, &cfg).expect("PPSD config");
        let mut lines = text.lines();
        let header: Vec<String> = p
            .period_centers()
            .iter()
            .map(|t| format!("{t:.6}"))
            .collect();
        let got_header: Vec<&str> = lines.next().unwrap_or("").split(',').skip(2).collect();
        if got_header != header {
            eprintln!("{path}: period bins differ from the engine's");
            bad += 1;
            continue;
        }
        for line in lines {
            let f: Vec<&str> = line.split(',').collect();
            let start_ms: i64 = f[1].parse().expect("start_ms");
            windows += 1;
            let Some(n0) = timing.sample_index(start_ms, rate) else {
                eprintln!(
                    "{code} {}: start further from the sample grid than {timing:?} allows",
                    f[0]
                );
                bad += 1;
                continue;
            };
            let mut x = vec![0i32; p.window_len()];
            sig.fill(id, t, n0, &mut x);
            let w: Vec<f64> = x.iter().map(|&v| f64::from(v)).collect();
            let want: Vec<String> = p
                .process_window(&w)
                .iter()
                .map(|v| format!("{v:.2}"))
                .collect();
            if f[2..] != want.iter().map(String::as_str).collect::<Vec<_>>()[..] {
                eprintln!("{code} {}: PSD differs from the offline engine", f[0]);
                bad += 1;
            } else {
                println!("{code} {}: {} bins identical", f[0], want.len());
            }
        }
    }
    println!("ppsd_check: {windows} windows, {bad} differing");
    let pass = windows > 0 && bad == 0;
    println!("ppsd_check: {}", if pass { "PASS" } else { "FAIL" });
    std::process::exit(if pass { 0 } else { 1 });
}
