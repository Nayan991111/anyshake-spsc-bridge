//! End-to-end: a mock AnyShake Observer streams protocol-exact packets over
//! a real TCP socket into the full reader / ring / DSP pipeline.

use anyshake_spsc_bridge::hvsr::{
    geomspace, Hvsr, HvsrConfig, HvsrLiveConfig, HvsrReport, HvsrStats,
};
use anyshake_spsc_bridge::pipeline::{run_session, Config, Event, RealtimeStatus, Report};
use anyshake_spsc_bridge::ppsd::{Ppsd, PpsdConfig};
use anyshake_spsc_bridge::response::Response;
use anyshake_spsc_bridge::synth::{Arrival, CommandHandling, MockStation, Synth};
use std::io;
use std::net::TcpListener;

const FS: u32 = 250;
const START_MS: i64 = 1_795_763_567_516;
const CHANNELS: [&str; 6] = ["EHZ", "EHE", "EHN", "ENZ", "ENE", "ENN"];
const EVENT_S: f64 = 60.0;

/// 120 s of 6-channel data; 100 ms (25-sample) packets once realtime is on.
fn station(command: CommandHandling, skip: Vec<usize>, corrupt: Vec<usize>) -> MockStation {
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
        realtime_samples: 25,
        seconds: 120,
        start_ms: START_MS,
        late_ms: 0,
        synths,
        skip_packets: skip,
        corrupt_packets: corrupt,
        speed: 500.0,
        command,
    }
}

fn run(mock: MockStation, realtime: bool) -> (Report, Vec<Event>, bool) {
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
    let (_, mock_realtime) = server.join().unwrap();
    (report, events, mock_realtime)
}

fn onset_s(e: &Event) -> Option<f64> {
    match e {
        Event::TriggerOn {
            channel,
            at_ms,
            censored: false,
        } if channel == "EHZ" => Some((at_ms - START_MS as f64) / 1000.0),
        _ => None,
    }
}

fn realtime_events(events: &[Event]) -> Vec<RealtimeStatus> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Realtime(s) => Some(*s),
            _ => None,
        })
        .collect()
}

fn assert_single_detection(events: &[Event]) {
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
}

#[test]
fn realtime_switch_is_confirmed_and_the_event_detected() {
    let (report, events, mock_realtime) =
        run(station(CommandHandling::Observer, vec![], vec![]), true);
    assert!(
        mock_realtime,
        "mock must have switched on the exact command"
    );
    assert_eq!(
        realtime_events(&events),
        [RealtimeStatus::Confirmed {
            samples_per_packet: 25
        }]
    );
    assert_eq!(
        report.realtime,
        Some(RealtimeStatus::Confirmed {
            samples_per_packet: 25
        })
    );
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
    assert_single_detection(&events);
    let closed = events
        .iter()
        .filter(|e| matches!(e, Event::TriggerOff { .. }))
        .count();
    assert_eq!(closed, 1);
}

#[test]
fn ignored_realtime_request_is_reported_unconfirmed_and_detection_still_works() {
    let (report, events, mock_realtime) =
        run(station(CommandHandling::Ignore, vec![], vec![]), true);
    assert!(!mock_realtime);
    assert_eq!(realtime_events(&events), [RealtimeStatus::Unconfirmed]);
    assert_eq!(report.realtime, Some(RealtimeStatus::Unconfirmed));
    assert_eq!(report.lines_ok, 120 * 6);
    assert_single_detection(&events);
}

#[test]
fn no_verdict_when_realtime_is_not_requested() {
    let (report, events, mock_realtime) =
        run(station(CommandHandling::Observer, vec![], vec![]), false);
    assert!(!mock_realtime);
    assert!(realtime_events(&events).is_empty());
    assert_eq!(report.realtime, None);
    assert_eq!(report.lines_ok, 120 * 6);
    assert_single_detection(&events);
}

#[test]
fn gaps_and_corruption_are_counted_exactly() {
    // Packet 300 never sent (all channels); packet 500's EHZ line corrupted.
    let (report, events, _) = run(
        station(CommandHandling::Observer, vec![300], vec![500]),
        true,
    );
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
    // The second gap restarts the 10 s warm-up at 50.1 s, so the event at
    // 60 s is already under way when the first ratio exists (60.096 s). It
    // is detected, and flagged as censored: its onset is only an upper bound.
    assert_eq!(events.iter().filter_map(onset_s).count(), 0);
    let censored: Vec<f64> = events
        .iter()
        .filter_map(|e| match e {
            Event::TriggerOn {
                channel,
                at_ms,
                censored: true,
            } if channel == "EHZ" => Some((at_ms - START_MS as f64) / 1000.0),
            _ => None,
        })
        .collect();
    assert_eq!(censored.len(), 1, "{events:?}");
    assert!((censored[0] - 60.096).abs() < 0.002, "{censored:?}");
}

/// A setting that is invalid for the stream's rate (a high-pass corner above
/// Nyquist) must end the session with an error, not leave the reader
/// counting overflows on a stream that never ends.
#[test]
fn invalid_setting_ends_the_session_promptly() {
    let mut mock = station(CommandHandling::Observer, vec![], vec![]);
    mock.seconds = 3600;
    mock.speed = 1.0; // an hour at real time: never ends on its own
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let _ = mock.serve_one(&listener); // fails once the client hangs up
    });
    let cfg = Config {
        addr,
        highpass_hz: 200.0,
        ..Config::default()
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(run_session(&cfg, |_| {}).map(|_| ()));
    });
    let r = rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("session must end within 10 s");
    assert_eq!(r.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
}

/// Runs a session with live PPSD on `ppsd` channels (60 s windows).
fn run_ppsd(mock: MockStation, ppsd: &[&str]) -> io::Result<(Report, Vec<Event>)> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let server = std::thread::spawn(move || {
        let _ = mock.serve_one(&listener);
    });
    let cfg = Config {
        addr,
        ppsd_channels: ppsd.iter().map(|c| (*c).to_owned()).collect(),
        ppsd: PpsdConfig {
            ppsd_length_s: 60.0,
            ..PpsdConfig::default()
        },
        ..Config::default()
    };
    let mut events = Vec::new();
    let r = run_session(&cfg, |e| events.push(e));
    server.join().unwrap();
    r.map(|report| (report, events))
}

fn ppsd_windows(events: &[Event], channel: &str) -> Vec<(i64, Vec<f32>)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Ppsd {
                channel: c,
                start_ms,
                psd_db,
                ..
            } if c == channel => Some((*start_ms - START_MS, psd_db.clone())),
            _ => None,
        })
        .collect()
}

/// The live PPSD must equal the engine run offline on the very samples the
/// mock sent, window by window, with the right start times.
#[test]
fn live_ppsd_equals_offline_ppsd_on_the_same_samples() {
    let mock = station(CommandHandling::Observer, vec![], vec![]);
    let traces: Vec<Vec<i32>> = mock
        .synths
        .iter()
        .map(|s| {
            let mut s = s.clone();
            let mut v = vec![0i32; 120 * FS as usize];
            s.fill(&mut v);
            v
        })
        .collect();
    let (_, events) = run_ppsd(mock, &["EHZ", "ENZ"]).unwrap();
    let cfg = PpsdConfig {
        ppsd_length_s: 60.0,
        ..PpsdConfig::default()
    };
    for (idx, code, resp) in [
        (0, "EHZ", Response::e_c111g_velocity()),
        (3, "ENZ", Response::e_c111g_acceleration()),
    ] {
        let live = ppsd_windows(&events, code);
        let starts: Vec<i64> = live.iter().map(|(t, _)| *t).collect();
        assert_eq!(starts, [0, 30_000, 60_000], "{code}");
        let mut offline = Ppsd::new(f64::from(FS), &resp, &cfg).unwrap();
        for (t, psd) in &live {
            let s0 = (*t as usize) * FS as usize / 1000;
            let w: Vec<f64> = traces[idx][s0..s0 + offline.window_len()]
                .iter()
                .map(|&v| f64::from(v))
                .collect();
            assert_eq!(psd, &offline.process_window(&w), "{code} window at {t} ms");
        }
    }
    // Channels without PPSD produce none.
    assert!(ppsd_windows(&events, "EHE").is_empty());
}

/// A window never spans a gap: the stream restarts after it.
#[test]
fn live_ppsd_windows_never_span_a_gap() {
    // Packet 300 (30.0 s) missing on all channels; packet 500's EHZ line
    // corrupted, so EHZ also has a gap at 50.0 s.
    let (_, events) = run_ppsd(
        station(CommandHandling::Observer, vec![300], vec![500]),
        &["EHZ", "EHE"],
    )
    .unwrap();
    let starts = |c| -> Vec<i64> { ppsd_windows(&events, c).iter().map(|(t, _)| *t).collect() };
    assert_eq!(
        starts("EHE"),
        [30_100],
        "one 60 s window fits in 30.1-120 s"
    );
    assert_eq!(
        starts("EHZ"),
        [50_100],
        "one 60 s window fits in 50.1-120 s"
    );
}

#[test]
fn ppsd_on_a_channel_without_a_known_response_ends_the_session() {
    let mut mock = station(CommandHandling::Observer, vec![], vec![]);
    mock.channels[0] = "EXZ";
    let err = run_ppsd(mock, &["EXZ"]).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    assert!(err.to_string().contains("instrument code"), "{err}");
}

/// Live H/V through the full pipeline on a device-like clock: stamps 1 ms
/// off the 4 ms sample grid and up to 2 ms late (the firmware's own interval
/// tolerance). Windows during a trigger are rejected, no gap is invented, and
/// every reported curve statistic equals the engine run directly on the
/// samples the mock sent.
#[test]
fn live_hvsr_on_a_device_clock_rejects_triggered_windows_and_equals_direct_computation() {
    let mut mock = station(CommandHandling::Observer, vec![], vec![]);
    let start = START_MS + 1;
    mock.start_ms = start;
    mock.late_ms = 2;
    let traces: Vec<Vec<f64>> = mock
        .synths
        .iter()
        .map(|s| {
            let mut s = s.clone();
            let mut v = vec![0i32; 120 * FS as usize];
            s.fill(&mut v);
            v.into_iter().map(f64::from).collect()
        })
        .collect();
    let live = HvsrLiveConfig {
        window_s: 10.0,
        windows_per_report: 4,
        hvsr: HvsrConfig {
            frequencies: geomspace(0.5, 40.0, 60),
            min_fft_len: 1024,
            ..HvsrConfig::default()
        },
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let server = std::thread::spawn(move || {
        let _ = mock.serve_one(&listener);
    });
    let cfg = Config {
        addr,
        hvsr_channels: Some(["EHN".into(), "EHE".into(), "EHZ".into()]),
        hvsr: live.clone(),
        ..Config::default()
    };
    let mut events = Vec::new();
    run_session(&cfg, |e| events.push(e)).unwrap();
    server.join().unwrap();

    let triggers: Vec<(f64, f64)> = events
        .iter()
        .filter_map(|e| match e {
            Event::TriggerOff { on_ms, off_ms, .. } => Some((*on_ms, *off_ms)),
            _ => None,
        })
        .collect();
    assert!(!triggers.is_empty(), "the event at 60 s triggers");
    let reports: Vec<&HvsrReport> = events
        .iter()
        .filter_map(|e| match e {
            Event::Hvsr(r) => Some(r.as_ref()),
            _ => None,
        })
        .collect();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Gap { .. } | Event::Overlap { .. })),
        "stamp jitter within the firmware's tolerance is not a gap"
    );
    // 12 complete 10 s windows from the first sample; the trigger costs one
    // or two, leaving two reports of four.
    assert_eq!(reports.len(), 2, "{reports:?}");
    assert!(reports.iter().map(|r| r.rejected).sum::<usize>() >= 1);
    let mut eng = Hvsr::new(f64::from(FS), 2500, &live.hvsr).unwrap();
    for r in &reports {
        assert_eq!(r.window_starts_ms.len(), 4);
        let mut curves = Vec::new();
        for &w in &r.window_starts_ms {
            let i = ((w - start) * i64::from(FS) / 1000) as usize;
            assert_eq!(
                i % 2500,
                0,
                "windows start every 2500 samples from the first"
            );
            let (a, b) = (w as f64, w as f64 + 10_000.0);
            assert!(
                triggers.iter().all(|&(on, off)| off < a || on >= b),
                "window at {w} overlaps a trigger"
            );
            let seg = |c: usize| &traces[c][i..i + 2500];
            curves.push(eng.window_curve(seg(2), seg(1), seg(0)));
        }
        assert_eq!(r.stats, HvsrStats::new(&r.frequencies, &curves));
    }
}
