//! Stand-in for AnyShake Observer's Forwarder, for testing without hardware.
//!
//! ```text
//! cargo run --release --example mock_observer -- [--port 30000] [--seconds 600] [--speed 1]
//! ```
//!
//! Streams 6 channels at 250 SPS, byte-identical to Observer's format: 1 s
//! events, or 100 ms packets after an exact `AT+REALTIME=1\r\n`, with a synthetic M~local event on EHZ at t = 60 s.
//! `--speed N` sends N times faster than real time (0 = unpaced).

use anyshake_spsc_bridge::synth::{Arrival, CommandHandling, MockStation, Synth};
use std::net::TcpListener;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    let mut port = 30000u16;
    let mut seconds = 600usize;
    let mut speed = 1.0f64;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let v = args.next().unwrap_or_default();
        match a.as_str() {
            "--port" => port = v.parse().expect("--port"),
            "--seconds" => seconds = v.parse().expect("--seconds"),
            "--speed" => speed = v.parse().expect("--speed"),
            _ => {
                eprintln!("usage: mock_observer [--port P] [--seconds S] [--speed N]");
                std::process::exit(2);
            }
        }
    }
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let quake = Arrival {
        onset_s: 60.0,
        amplitude: 3000.0,
        freq_hz: 6.0,
        decay_s: 4.0,
    };
    let mock = MockStation {
        channels: vec!["EHZ", "EHE", "EHN", "ENZ", "ENE", "ENN"],
        sample_rate: 250,
        realtime_samples: 25,
        seconds,
        start_ms: now_ms,
        late_ms: 0,
        synths: (0..6)
            .map(|c| {
                Synth::new(
                    100 + c,
                    250.0,
                    100.0,
                    if c == 0 { vec![quake] } else { vec![] },
                )
            })
            .collect(),
        skip_packets: vec![],
        corrupt_packets: vec![],
        speed,
        command: CommandHandling::Observer,
    };
    let listener = TcpListener::bind(("127.0.0.1", port)).expect("bind");
    eprintln!("mock_observer listening on 127.0.0.1:{port}, {seconds} s of data at {speed}x");
    let (lines, realtime) = mock.serve_one(&listener).expect("serve");
    let mode = if realtime {
        "realtime (100 ms packets)"
    } else {
        "normal (1 s events)"
    };
    eprintln!("mock_observer done, {lines} lines sent, mode {mode}");
}
