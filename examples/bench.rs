//! Reproducible measurements of the ingestion and trigger path.
//!
//! ```text
//! cargo run --release --example bench
//! ```
//!
//! Method: every metric runs one discarded warm-up trial, then `TRIALS`
//! timed trials. Each trial times a batch of operations with one pair of
//! clock reads and reports the batch mean, so clock-read overhead (tens of
//! ns) never lands on a single operation. The report gives the median and
//! the 10th / 90th percentile across trials. The loopback rate is the
//! achieved multiple of real time (data seconds / wall seconds), not a
//! nominal pacing setting.
//!
//! Machine-readable records:
//! `csv,<id>,<unit>,<median>,<p10>,<p90>,<trials>` for timed metrics and
//! `loop,<id>,<achieved_x_realtime>,<ring_overflows>,<lines>` for loopback runs.

use anyshake_spsc_bridge::filter::{butterworth, mains_notches, Band, Sos};
use anyshake_spsc_bridge::forwarder::{encode_line, parse_line, Header};
use anyshake_spsc_bridge::pipeline::{run_session, Config};
use anyshake_spsc_bridge::ppsd::{Ppsd, PpsdConfig};
use anyshake_spsc_bridge::response::Response;
use anyshake_spsc_bridge::ring;
use anyshake_spsc_bridge::synth::{CommandHandling, MockStation, Synth};
use anyshake_spsc_bridge::trigger::{ClassicStaLta, Hysteresis};
use std::hint::black_box;
use std::net::TcpListener;
use std::process::Command;
use std::time::Instant;

const TRIALS: usize = 15;

struct Summary {
    median: f64,
    p10: f64,
    p90: f64,
}

/// Runs `trial` once to warm up, then `TRIALS` times; each call returns one
/// observation.
fn measure(mut trial: impl FnMut() -> f64) -> Summary {
    trial();
    let mut v: Vec<f64> = (0..TRIALS).map(|_| trial()).collect();
    v.sort_by(|a, b| a.total_cmp(b));
    let q = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
    Summary {
        median: q(0.5),
        p10: q(0.1),
        p90: q(0.9),
    }
}

fn report(id: &str, name: &str, unit: &str, s: &Summary) {
    println!(
        "{name:<46} {:>10.1} {unit:<9} (p10 {:.1}, p90 {:.1})",
        s.median, s.p10, s.p90
    );
    println!(
        "csv,{id},{unit},{:.3},{:.3},{:.3},{TRIALS}",
        s.median, s.p10, s.p90
    );
}

fn cmd(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    let s = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !s.is_empty()).then_some(s)
}

fn cpu_model() -> String {
    if cfg!(target_os = "macos") {
        return cmd("sysctl", &["-n", "machdep.cpu.brand_string"])
            .unwrap_or_else(|| "unknown".into());
    }
    let info = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let field = |key: &str| {
        info.lines()
            .find(|l| l.starts_with(key))
            .and_then(|l| l.split(':').nth(1))
            .map(|v| v.trim().to_owned())
    };
    field("model name")
        .or_else(|| field("CPU part").map(|p| format!("ARM CPU part {p}")))
        .unwrap_or_else(|| "unknown".into())
}

fn environment() {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);
    println!("cpu      : {}", cpu_model());
    println!("threads  : {cores} available");
    println!(
        "os/arch  : {}/{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    if cfg!(target_os = "macos") {
        if let Some(v) = cmd("sw_vers", &["-productVersion"]) {
            println!("macOS    : {v}");
        }
    }
    println!(
        "rustc    : {}",
        cmd("rustc", &["-V"]).unwrap_or_else(|| "unknown".into())
    );
    println!(
        "commit   : {}",
        cmd("git", &["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".into())
    );
    println!(
        "profile  : {}",
        if cfg!(debug_assertions) {
            "DEBUG (numbers invalid)"
        } else {
            "release"
        }
    );
    println!("trials   : 1 warm-up + {TRIALS}, median (p10, p90)\n");
}

fn line(n: usize) -> Vec<u8> {
    let mut s = Synth::new(1, 250.0, 2000.0, vec![]);
    let mut d = vec![0i32; n];
    s.fill(&mut d);
    let h = Header {
        channel_id: 1,
        network: "AS",
        station: "SHAKE",
        location: "00",
        channel: "EHZ",
        timestamp_ms: 1_795_763_567_516,
        sample_rate: 250,
    };
    let mut buf = Vec::new();
    encode_line(&mut buf, &h, &d);
    buf
}

fn parse_ns(n: usize) -> Summary {
    let l = line(n);
    let mut out = [0i32; 1024];
    let reps = 2_000_000 / n;
    measure(|| {
        let t = Instant::now();
        for _ in 0..reps {
            black_box(parse_line(black_box(&l), &mut out).unwrap());
        }
        t.elapsed().as_nanos() as f64 / reps as f64
    })
}

fn dsp_ns_per_sample() -> Summary {
    let fs = 250.0;
    let mut s = Synth::new(3, fs, 100.0, vec![]);
    let mut x = vec![0i32; 250_000];
    s.fill(&mut x);
    measure(|| {
        let mut sec = butterworth(4, Band::HighPass, 0.5, fs).unwrap();
        sec.extend(mains_notches(50.0, 30.0, fs).unwrap());
        let mut f = Sos::new(sec);
        let mut d = ClassicStaLta::new(250, 2500).unwrap();
        let mut h = Hysteresis::new(3.5, 1.5).unwrap();
        let t = Instant::now();
        for (i, &v) in x.iter().enumerate() {
            let r = d.update(f.process(f64::from(v)));
            black_box(h.update(i as u64, r));
        }
        t.elapsed().as_nanos() as f64 / x.len() as f64
    })
}

/// One-way handoff latency between two threads: half the mean round trip
/// of a value bounced through two rings. Threads are not pinned (macOS does
/// not allow it), so the scheduler chooses the cores.
fn pingpong_ns<T: Copy + Send + 'static>(value: T) -> Summary {
    const RT: usize = 100_000;
    measure(|| {
        let (mut ap, mut ac) = ring::channel::<T, 64>();
        let (mut bp, mut bc) = ring::channel::<T, 64>();
        let echo = std::thread::spawn(move || {
            for _ in 0..RT {
                let v = loop {
                    if let Some(v) = ac.pop() {
                        break v;
                    }
                    std::hint::spin_loop();
                };
                while bp.push(v).is_err() {}
            }
        });
        let t = Instant::now();
        for _ in 0..RT {
            while ap.push(value).is_err() {}
            while bc.pop().is_none() {
                std::hint::spin_loop();
            }
        }
        let ns = t.elapsed().as_nanos() as f64 / RT as f64 / 2.0;
        echo.join().unwrap();
        ns
    })
}

/// One PPSD window: 1 h at 250 SPS (24 segments of 131 072-point FFTs),
/// response correction, smoothing and histogram update. Milliseconds.
fn ppsd_window_ms() -> Summary {
    let mut p = Ppsd::new(250.0, &Response::e_c111g_velocity(), &PpsdConfig::default()).unwrap();
    let mut s = Synth::new(9, 250.0, 1000.0, vec![]);
    let mut raw = vec![0i32; p.window_len()];
    s.fill(&mut raw);
    let x: Vec<f64> = raw.iter().map(|&v| f64::from(v)).collect();
    measure(|| {
        let t = Instant::now();
        black_box(p.process_window(black_box(&x)));
        t.elapsed().as_secs_f64() * 1e3
    })
}

/// Streams `seconds` of 6-channel 250 SPS realtime data over loopback at
/// `speed` x real time (0 = unpaced). Returns (achieved x real time,
/// ring overflows, lines received).
fn loopback(seconds: usize, speed: f64) -> (f64, u64, u64) {
    let mock = MockStation {
        channels: vec!["EHZ", "EHE", "EHN", "ENZ", "ENE", "ENN"],
        sample_rate: 250,
        realtime_samples: 25,
        seconds,
        start_ms: 0,
        late_ms: 0,
        synths: (0..6)
            .map(|c| Synth::new(c, 250.0, 100.0, vec![]))
            .collect(),
        skip_packets: vec![],
        corrupt_packets: vec![],
        speed,
        command: CommandHandling::Observer,
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let server = std::thread::spawn(move || mock.serve_one(&listener).unwrap());
    let cfg = Config {
        addr,
        trigger_channels: vec!["EHZ".into(), "EHN".into(), "EHE".into()],
        ..Config::default()
    };
    let t = Instant::now();
    let r = run_session(&cfg, |_| {}).unwrap();
    let wall = t.elapsed().as_secs_f64();
    let (_, realtime) = server.join().unwrap();
    assert!(realtime, "mock did not switch to realtime");
    (seconds as f64 / wall, r.ring_overflows, r.lines_ok)
}

fn main() {
    environment();
    let metrics: [(&str, &str, &str, Summary); 6] = [
        (
            "parse_25",
            "parse_line, 25-sample line (100 ms packet)",
            "ns/line",
            parse_ns(25),
        ),
        (
            "parse_250",
            "parse_line, 250-sample line (1 s event)",
            "ns/line",
            parse_ns(250),
        ),
        (
            "dsp",
            "HP4 + 2 notches + STA/LTA + hysteresis",
            "ns/sample",
            dsp_ns_per_sample(),
        ),
        (
            "spsc_8b",
            "SPSC one-way handoff, 8 B payload",
            "ns",
            pingpong_ns(0u64),
        ),
        (
            "ppsd_1h_250sps",
            "PPSD window, 1 h at 250 SPS (24 x 131072 FFT)",
            "ms",
            ppsd_window_ms(),
        ),
        (
            "spsc_4kib",
            "SPSC one-way handoff, 4 KiB block payload",
            "ns",
            pingpong_ns([0i32; 1024]),
        ),
    ];
    for (id, name, unit, s) in &metrics {
        report(id, name, unit, s);
    }
    println!();
    println!("loopback, 6 ch x 250 SPS realtime, triggers on EHZ/EHN/EHE:");
    for (seconds, speed) in [(120, 100.0), (300, 1000.0), (600, 0.0)] {
        let (achieved, overflows, lines) = loopback(seconds, speed);
        let (label, id) = if speed == 0.0 {
            ("unpaced".to_owned(), "unpaced".to_owned())
        } else {
            (format!("paced {speed:.0}x"), format!("paced_{speed:.0}x"))
        };
        println!(
            "  {label:<12} achieved {achieved:>8.0}x real time  lines {lines:>6}  ring overflows {overflows}"
        );
        println!("loop,{id},{achieved:.1},{overflows},{lines}");
    }
}
