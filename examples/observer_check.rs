//! Checks what AnyShake Observer forwards against the Explorer simulator's
//! test signal, sample by sample, while Observer runs on `explorer_sim`.
//!
//! ```text
//! cargo run --release --example observer_check -- [--addr 127.0.0.1:30000]
//!     [--seed 1] [--seconds 120] [--codes EHZ,EHE,EHN,ENZ,ENE,ENN] [--normal]
//!     [--phase-ms 0] [--jitter-ms 0]
//! ```
//!
//! Requests realtime packets (`AT+REALTIME=1`) unless `--normal` is given.
//! Passes (exit 0) only if every sample matches, every timestamp names its
//! sample within the simulator's `--phase-ms` and `--jitter-ms`, and no
//! channel has a gap or overlap. Valid for the simulator's
//! GNSS mode, where Observer stamps samples with the device's time.

use anyshake_spsc_bridge::continuity::{Continuity, ContinuityTracker};
use anyshake_spsc_bridge::explorer::{SignalCheck, Timing};
use anyshake_spsc_bridge::forwarder::{parse_line, Frame, LineFramer, CMD_REALTIME_ON};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

fn main() {
    let mut addr = "127.0.0.1:30000".to_owned();
    let mut seed = 1u64;
    let mut seconds = 120u64;
    let mut codes = "EHZ,EHE,EHN,ENZ,ENE,ENN".to_owned();
    let mut realtime = true;
    let mut timing = Timing::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--normal" {
            realtime = false;
            continue;
        }
        let v = args.next().unwrap_or_default();
        match a.as_str() {
            "--addr" => addr = v,
            "--seed" => seed = v.parse().expect("--seed"),
            "--seconds" => seconds = v.parse().expect("--seconds"),
            "--codes" => codes = v,
            "--phase-ms" => timing.phase_ms = v.parse().expect("--phase-ms"),
            "--jitter-ms" => timing.jitter_ms = v.parse().expect("--jitter-ms"),
            _ => {
                eprintln!("usage: observer_check [--addr A] [--seed N] [--seconds S] [--codes C,..] [--normal] [--phase-ms MS] [--jitter-ms MS]");
                std::process::exit(2);
            }
        }
    }
    let codes: Vec<&str> = codes.split(',').collect();
    let mut check = SignalCheck::new(seed, &codes).with_timing(timing);
    let mut cont: BTreeMap<String, ContinuityTracker> = BTreeMap::new();
    let mut s = TcpStream::connect(&addr).unwrap_or_else(|e| {
        eprintln!("observer_check: cannot connect to {addr}: {e}");
        std::process::exit(1)
    });
    s.set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    if realtime {
        s.write_all(CMD_REALTIME_ON).unwrap();
    }
    let (mut lines, mut bad_lines, mut reported) = (0u64, 0u64, 0u32);
    let mut framer = LineFramer::new(64 * 1024);
    let mut out = vec![0i32; 8192];
    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end {
        let spare = framer.spare();
        match s.read(spare) {
            Ok(0) => {
                eprintln!("observer_check: Observer closed the connection");
                break;
            }
            Ok(n) => framer.commit(n),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => {
                eprintln!("observer_check: {e}");
                break;
            }
        }
        while let Some(f) = framer.next_frame() {
            let Frame::Line(line) = f else {
                bad_lines += 1;
                continue;
            };
            let p = match parse_line(line, &mut out) {
                Ok(p) => p,
                Err(_) => {
                    bad_lines += 1;
                    continue;
                }
            };
            lines += 1;
            let h = &p.header;
            let data = &out[..p.len];
            if let Some(i) = check.check(h.channel, h.timestamp_ms, h.sample_rate, data) {
                if reported < 5 {
                    reported += 1;
                    eprintln!("mismatch: {} t={} sample {i}", h.channel, h.timestamp_ms);
                }
            }
            let c = cont.entry(h.channel.to_owned()).or_default();
            if let Continuity::Gap { samples } = c.observe(h.timestamp_ms, h.sample_rate, p.len) {
                eprintln!(
                    "gap: {} missing {samples} samples before t={}",
                    h.channel, h.timestamp_ms
                );
            }
        }
    }
    println!(
        "observer_check: {lines} lines ({bad_lines} unparseable), {} samples compared, {} mismatches, {} off-grid, {} unknown channel",
        check.samples, check.mismatches, check.off_grid, check.unknown_channel
    );
    for (ch, c) in &cont {
        println!(
            "  {ch}: {} samples, {} gaps ({} missing), {} overlaps",
            c.samples, c.gaps, c.missing_samples, c.overlaps
        );
    }
    let discontinuous = cont.values().any(|c| c.gaps > 0 || c.overlaps > 0);
    if discontinuous {
        println!("observer_check: gaps or overlaps on a loss-free local link");
    }
    let pass = check.passed() && bad_lines == 0 && !discontinuous;
    println!("observer_check: {}", if pass { "PASS" } else { "FAIL" });
    std::process::exit(if pass { 0 } else { 1 });
}
