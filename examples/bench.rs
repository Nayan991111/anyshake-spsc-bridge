//! Micro- and system-level measurements. Run with
//! `cargo run --release --example bench`.
//!
//! Reports median of repeated runs. Numbers depend on the machine; the
//! station figure must be measured on the station host itself.

use anyshake_spsc_bridge::filter::{butterworth, mains_notches, Band, Sos};
use anyshake_spsc_bridge::forwarder::{encode_line, parse_line, Header};
use anyshake_spsc_bridge::pipeline::{run_session, Config};
use anyshake_spsc_bridge::ring;
use anyshake_spsc_bridge::synth::{MockStation, Synth};
use anyshake_spsc_bridge::trigger::{ClassicStaLta, Hysteresis};
use std::hint::black_box;
use std::net::TcpListener;
use std::time::{Duration, Instant};

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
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

fn bench_parse(n: usize) -> f64 {
    let l = line(n);
    let mut out = [0i32; 1024];
    let reps = 200_000 / n.max(1) * 25;
    median(
        (0..9)
            .map(|_| {
                let t = Instant::now();
                for _ in 0..reps {
                    black_box(parse_line(black_box(&l), &mut out).unwrap());
                }
                t.elapsed().as_nanos() as f64 / reps as f64
            })
            .collect(),
    )
}

fn bench_dsp() -> f64 {
    let fs = 250.0;
    let mut sec = butterworth(4, Band::HighPass, 0.5, fs).unwrap();
    sec.extend(mains_notches(50.0, 30.0, fs).unwrap());
    let mut f = Sos::new(sec);
    let mut d = ClassicStaLta::new(250, 2500).unwrap();
    let mut h = Hysteresis::new(3.5, 1.5).unwrap();
    let mut s = Synth::new(3, fs, 100.0, vec![]);
    let mut x = vec![0i32; 250_000];
    s.fill(&mut x);
    median(
        (0..9)
            .map(|_| {
                let t = Instant::now();
                for (i, &v) in x.iter().enumerate() {
                    let r = d.update(f.process(f64::from(v)));
                    black_box(h.update(i as u64, r));
                }
                t.elapsed().as_nanos() as f64 / x.len() as f64
            })
            .collect(),
    )
}

fn bench_ring_pingpong<T: Copy + Send + 'static>(value: T) -> f64 {
    const RT: usize = 200_000;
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
}

fn peak_rss_kib() -> Option<u64> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    let l = s.lines().find(|l| l.starts_with("VmHWM:"))?;
    l.split_whitespace().nth(1)?.parse().ok()
}

fn bench_pipeline() -> (f64, u64, u64) {
    let seconds = 600;
    let mock = MockStation {
        channels: vec!["EHZ", "EHE", "EHN", "ENZ", "ENE", "ENN"],
        sample_rate: 250,
        packet_samples: 25,
        packets: seconds * 10,
        start_ms: 0,
        synths: (0..6)
            .map(|c| Synth::new(c, 250.0, 100.0, vec![]))
            .collect(),
        skip_packets: vec![],
        corrupt_packets: vec![],
        pace: Duration::ZERO,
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
    server.join().unwrap();
    (seconds as f64 / wall, r.ring_overflows, r.lines_ok)
}

fn main() {
    println!(
        "parse_line, 25-sample line (100 ms packet) : {:>8.1} ns/line",
        bench_parse(25)
    );
    println!(
        "parse_line, 250-sample line (1 s event)    : {:>8.1} ns/line",
        bench_parse(250)
    );
    println!(
        "HP4 + 2 notches + STA/LTA + hysteresis     : {:>8.2} ns/sample",
        bench_dsp()
    );
    println!(
        "SPSC one-way handoff, 8 B payload          : {:>8.1} ns",
        bench_ring_pingpong(0u64)
    );
    println!(
        "SPSC one-way handoff, 4 KiB block payload  : {:>8.1} ns",
        bench_ring_pingpong([0i32; 1024])
    );
    let (speedup, overflows, lines) = bench_pipeline();
    println!(
        "end-to-end loopback, 6 ch @ 250 SPS, 3 triggered: {:.0}x real time ({lines} lines, {overflows} ring overflows)",
        speedup
    );
    if let Some(kib) = peak_rss_kib() {
        println!(
            "peak resident memory of this process        : {:>8} KiB",
            kib
        );
    }
}
