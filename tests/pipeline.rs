//! End-to-end: a mock AnyShake Observer streams protocol-exact packets over
//! a real TCP socket into the full reader / ring / DSP pipeline.

use anyshake_spsc_bridge::pipeline::{run_session, Config, Event};
use anyshake_spsc_bridge::synth::{Arrival, MockStation, Synth};
use std::net::TcpListener;
use std::time::Duration;

const FS: u32 = 250;
const START_MS: i64 = 1_795_763_567_516;
const CHANNELS: [&str; 6] = ["EHZ", "EHE", "EHN", "ENZ", "ENE", "ENN"];
const EVENT_S: f64 = 60.0;

fn station(
    packet_samples: usize,
    seconds: usize,
    skip: Vec<usize>,
    corrupt: Vec<usize>,
) -> MockStation {
    let quake = Arrival {
        onset_s: EVENT_S,
        amplitude: 3000.0,
        freq_hz: 6.0,
        decay_s: 4.0,
    };
    let synths = (0..CHANNELS.len())
        .map(|c| {
            let arrivals = if c == 0 { vec![quake] } else { vec![] };
            Synth::new(100 + c as u64, f64::from(FS), 100.0, arrivals)
        })
        .collect();
    MockStation {
        channels: CHANNELS.to_vec(),
        sample_rate: FS,
        packet_samples,
        packets: seconds * FS as usize / packet_samples,
        start_ms: START_MS,
        synths,
        skip_packets: skip,
        corrupt_packets: corrupt,
        pace: Duration::from_micros(200),
    }
}

fn run(mock: MockStation, realtime: bool) -> (anyshake_spsc_bridge::pipeline::Report, Vec<Event>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let server = std::thread::spawn(move || mock.serve_one(&listener).unwrap());
    let cfg = Config {
        addr,
        realtime,
        ..Config::default()
    };
    let mut events = Vec::new();
    let report = run_session(&cfg, |e| events.push(e)).unwrap();
    server.join().unwrap();
    (report, events)
}

fn onset_s(e: &Event) -> Option<f64> {
    match e {
        Event::TriggerOn { channel, at_ms } if channel == "EHZ" => {
            Some((at_ms - START_MS as f64) / 1000.0)
        }
        _ => None,
    }
}

#[test]
fn realtime_stream_detects_the_event_with_a_clean_link() {
    // 100 ms packets (25 samples) for 120 s: 1200 packets x 6 channels.
    let (report, events) = run(station(25, 120, vec![], vec![]), true);
    assert_eq!(report.lines_ok, 1200 * 6);
    assert_eq!(
        report.checksum_errors + report.parse_errors + report.overlong_lines,
        0
    );
    assert_eq!(report.ring_overflows, 0);
    assert_eq!(report.blocks_processed, 1200 * 6);
    for (chan, c) in &report.continuity {
        assert_eq!((c.packets, c.gaps, c.overlaps), (1200, 0, 0), "{chan}");
        assert_eq!(c.completeness(), 1.0);
    }
    let onsets: Vec<f64> = events.iter().filter_map(onset_s).collect();
    assert_eq!(
        onsets.len(),
        1,
        "exactly one trigger, none at start-up: {events:?}"
    );
    assert!(
        (EVENT_S..EVENT_S + 0.25).contains(&onsets[0]),
        "onset at {} s",
        onsets[0]
    );
    let closed = events
        .iter()
        .filter(|e| matches!(e, Event::TriggerOff { .. }))
        .count();
    assert_eq!(closed, 1);
}

#[test]
fn one_second_events_give_the_same_detection() {
    let (report, events) = run(station(250, 120, vec![], vec![]), false);
    assert_eq!(report.lines_ok, 120 * 6);
    let onsets: Vec<f64> = events.iter().filter_map(onset_s).collect();
    assert_eq!(onsets.len(), 1);
    assert!((EVENT_S..EVENT_S + 0.25).contains(&onsets[0]));
}

#[test]
fn gaps_and_corruption_are_counted_exactly() {
    // Packet 300 never sent (all channels); packet 500's EHZ line corrupted.
    let (report, events) = run(station(25, 120, vec![300], vec![500]), true);
    assert_eq!(report.checksum_errors, 1);
    assert_eq!(report.lines_ok, 1199 * 6 - 1);
    let ehz = &report.continuity["EHZ"];
    assert_eq!((ehz.gaps, ehz.missing_samples), (2, 50));
    for chan in &CHANNELS[1..] {
        let c = &report.continuity[*chan];
        assert_eq!((c.gaps, c.missing_samples), (1, 25), "{chan}");
    }
    let gaps: Vec<(i64, i64)> = events
        .iter()
        .filter_map(|e| match e {
            Event::Gap {
                channel,
                at_ms,
                samples,
            } if channel == "EHZ" => Some((*at_ms - START_MS, *samples)),
            _ => None,
        })
        .collect();
    assert_eq!(gaps, [(301 * 100, 25), (501 * 100, 25)]);
    // The event at 60 s lies after both gaps and is still detected once the
    // detector has re-warmed (10 s LTA).
    assert_eq!(events.iter().filter_map(onset_s).count(), 1);
}
