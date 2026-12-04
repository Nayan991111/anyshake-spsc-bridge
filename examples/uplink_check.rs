//! Checks what the uplink delivered to `wal_sink` against the Explorer
//! simulator's test signal: every record once, sequence numbers unbroken,
//! every channel continuous, every sample exact.
//!
//! ```text
//! cargo run --release --example uplink_check -- --store sink.bin
//!     [--expect N] [--expect-digest HEX] [--seed 1] [--codes EHZ,EHE,EHN,ENZ,ENE,ENN]
//!     [--phase-ms 0] [--jitter-ms 0]
//! ```
//!
//! `--expect N` and `--expect-digest HEX` also require exactly the daemon's
//! `appended=` record count and `digest=`: the delivered stream is then the
//! logged stream, record for record.
//! Passes (exit 0) only if the store holds one log whose records run from
//! sequence 1 without a break.

use anyshake_spsc_bridge::continuity::{Continuity, ContinuityTracker};
use anyshake_spsc_bridge::explorer::{SignalCheck, Timing};
use anyshake_spsc_bridge::uplink::{decode_block, digest, SinkStore};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn main() {
    let mut store: Option<PathBuf> = None;
    let mut expect: Option<u64> = None;
    let mut expect_digest: Option<u64> = None;
    let mut seed = 1u64;
    let mut codes = "EHZ,EHE,EHN,ENZ,ENE,ENN".to_owned();
    let mut timing = Timing::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let v = args.next().unwrap_or_default();
        match a.as_str() {
            "--store" => store = Some(PathBuf::from(v)),
            "--expect" => expect = Some(v.parse().expect("--expect")),
            "--expect-digest" => {
                expect_digest = Some(u64::from_str_radix(&v, 16).expect("--expect-digest HEX"))
            }
            "--seed" => seed = v.parse().expect("--seed"),
            "--codes" => codes = v,
            "--phase-ms" => timing.phase_ms = v.parse().expect("--phase-ms"),
            "--jitter-ms" => timing.jitter_ms = v.parse().expect("--jitter-ms"),
            _ => {
                eprintln!("usage: uplink_check --store FILE [--expect N] [--seed N] [--codes C,..] [--phase-ms MS] [--jitter-ms MS]");
                std::process::exit(2);
            }
        }
    }
    let store = store.expect("--store FILE");
    let recs = SinkStore::read_all(&store).unwrap_or_else(|e| {
        eprintln!("uplink_check: {}: {e}", store.display());
        std::process::exit(1)
    });
    let codes: Vec<&str> = codes.split(',').collect();
    let mut check = SignalCheck::new(seed, &codes).with_timing(timing);
    let mut cont: BTreeMap<String, ContinuityTracker> = BTreeMap::new();
    let mut ids: BTreeMap<u64, (u64, u64, u64)> = BTreeMap::new(); // first, last, count
    let (mut breaks, mut undecodable, mut reported) = (0u64, 0u64, 0u32);
    let mut h = 0u64;
    for r in &recs {
        h = digest(h, &r.payload);
        let e = ids.entry(r.id).or_insert((r.seq, r.seq - 1, 0));
        if r.seq != e.1 + 1 {
            breaks += 1;
            if reported < 5 {
                reported += 1;
                eprintln!("sequence break: log {:016x} {} -> {}", r.id, e.1, r.seq);
            }
        }
        e.1 = r.seq;
        e.2 += 1;
        let b = match decode_block(&r.payload) {
            Ok(b) => b,
            Err(err) => {
                undecodable += 1;
                eprintln!("seq {}: {err}", r.seq);
                continue;
            }
        };
        if let Some(i) = check.check(&b.channel, b.t0_ms, b.fs, &b.samples) {
            if reported < 5 {
                reported += 1;
                eprintln!(
                    "mismatch: seq {} {} t={} sample {i}",
                    r.seq, b.channel, b.t0_ms
                );
            }
        }
        let c = cont.entry(b.channel.clone()).or_default();
        if let Continuity::Gap { samples } = c.observe(b.t0_ms, b.fs, b.samples.len()) {
            eprintln!(
                "gap: {} missing {samples} samples before t={}",
                b.channel, b.t0_ms
            );
        }
    }
    for (id, (first, last, n)) in &ids {
        println!("uplink_check: log {id:016x}: {n} records, seq {first}..={last}");
    }
    println!(
        "uplink_check: {} records, {breaks} sequence breaks, {undecodable} undecodable, {} samples compared, {} mismatches, {} off-grid, {} unknown channel",
        recs.len(),
        check.samples,
        check.mismatches,
        check.off_grid,
        check.unknown_channel
    );
    for (ch, c) in &cont {
        println!(
            "  {ch}: {} samples, {} gaps ({} missing), {} overlaps",
            c.samples, c.gaps, c.missing_samples, c.overlaps
        );
    }
    let mut pass = check.passed() && breaks == 0 && undecodable == 0 && check.unknown_channel == 0;
    if ids.len() != 1 || ids.values().any(|v| v.0 != 1) {
        println!("uplink_check: expected one log starting at sequence 1");
        pass = false;
    }
    if cont.values().any(|c| c.gaps > 0 || c.overlaps > 0) {
        println!("uplink_check: gaps or overlaps in the delivered stream");
        pass = false;
    }
    println!("uplink_check: digest {h:016x}");
    if let Some(d) = expect_digest {
        if d != h {
            println!("uplink_check: digest differs from the daemon's {d:016x}");
            pass = false;
        }
    }
    if let Some(n) = expect {
        if recs.len() as u64 != n {
            println!(
                "uplink_check: {} records delivered, the daemon logged {n}",
                recs.len()
            );
            pass = false;
        }
    }
    println!("uplink_check: {}", if pass { "PASS" } else { "FAIL" });
    std::process::exit(if pass { 0 } else { 1 });
}
