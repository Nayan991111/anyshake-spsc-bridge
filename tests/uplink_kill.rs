//! Real-process kill test for store and forward (milestone M2).
//!
//! The test binary relaunches itself as a spooling process: it opens the
//! log, offers a deterministic block stream (block `seq - 1` as sequence
//! number `seq`) and delivers it through a relay to an in-process sink,
//! reporting the last durable sequence number as it goes. The parent cuts
//! the relay at random, SIGKILLs the process a random 40 to 300 ms after it
//! has opened the log, and starts the next one on the same file.
//!
//! Checked:
//! 1. After every kill, recovery keeps every record reported durable.
//! 2. At the end, one last spool on the same file drains the backlog, and
//!    the sink holds every sequence number from 1 to the last appended,
//!    exactly once, in order, each the block it names: nothing durable was
//!    lost and nothing was delivered under a sequence number that recovery
//!    later gave to other data.
//!
//! `UPLINK_KILL_CASES` sets the number of kills (default 30).

#![cfg(unix)]

mod common;

use anyshake_spsc_bridge::uplink::Spool;
use common::*;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const CAP: u64 = 4 << 20;

/// The spooling process: runs until killed.
#[test]
fn child_spooler() {
    let (Ok(path), Ok(sink)) = (
        std::env::var("UPLINK_KILL_LOG"),
        std::env::var("UPLINK_KILL_SINK"),
    ) else {
        return; // an ordinary test run: nothing to do
    };
    let (sp, rec, _) = Spool::start(&cfg(path.into(), CAP, Some(sink)), quiet()).unwrap();
    let out = std::io::stdout();
    let mut out = out.lock();
    writeln!(out, "R {}", rec.next_seq).unwrap();
    out.flush().unwrap();
    let tx = sp.sender();
    let mut seq = rec.next_seq;
    let mut last = Instant::now();
    loop {
        let (c, t, f, s) = block(seq - 1);
        tx.offer(&c, t, f, &s);
        seq += 1;
        std::thread::sleep(Duration::from_micros(200));
        if last.elapsed() >= Duration::from_millis(5) {
            let st = sp.stats();
            assert_eq!(
                st.queue_full, 0,
                "the stream must stay in step with the log"
            );
            writeln!(out, "D {}", st.durable - 1).unwrap();
            out.flush().unwrap();
            last = Instant::now();
        }
    }
}

fn tag(line: &str) -> Option<(&str, u64)> {
    let mut w = line.split_whitespace().rev();
    let v = w.next()?.parse().ok()?;
    let t = w.next()?;
    Some((t, v))
}

/// Runs one spooler, kills it after `delay`; returns (ready seq, last durable).
fn run(exe: &Path, log: &Path, sink: &str, delay: Duration) -> (u64, u64) {
    let mut child = Command::new(exe)
        .args([
            "child_spooler",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("UPLINK_KILL_LOG", log)
        .env("UPLINK_KILL_SINK", sink)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn spooler");
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let reader = std::thread::spawn(move || {
        for l in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(l).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    let ready = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(l) => {
                if let Some(("R", n)) = tag(&l) {
                    break n;
                }
            }
            Err(e) => {
                let _ = child.kill();
                panic!("spooler not ready within 60 s: {e}");
            }
        }
    };
    std::thread::sleep(delay);
    child.kill().expect("SIGKILL");
    child.wait().expect("reap");
    reader.join().unwrap();
    let durable = rx
        .try_iter()
        .filter_map(|l| match tag(&l) {
            Some(("D", n)) => Some(n),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    (ready, durable)
}

#[test]
fn killed_spoolers_lose_nothing_durable_and_the_sink_gets_each_record_once() {
    let cases: u32 = std::env::var("UPLINK_KILL_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30);
    let exe = std::env::current_exe().unwrap();
    let d = Dir::new("kill");
    let store = d.file("sink.bin");
    let log = d.file("log.wal");
    let relay = Relay::new(start_sink(&store));
    let mut r = 0x0005_DEEC_E66D_u64;
    let mut rnd = |n: u64| {
        r ^= r << 13;
        r ^= r >> 7;
        r ^= r << 17;
        r % n
    };
    let mut durable_max = 0u64;
    let mut cuts = 0;
    for i in 0..cases {
        let down = rnd(3) == 0;
        if down {
            relay.cut();
            cuts += 1;
        } else {
            relay.restore();
        }
        let (ready, durable) = run(
            &exe,
            &log,
            &relay.addr,
            Duration::from_millis(40 + rnd(260)),
        );
        assert!(
            ready > durable_max,
            "kill {i}: recovery resumed at {ready}, but {durable_max} was reported durable"
        );
        durable_max = durable_max.max(durable);
    }
    relay.restore();
    let (sp, rec, id) = Spool::start(&cfg(log, CAP, Some(relay.addr.clone())), quiet()).unwrap();
    assert!(rec.next_seq > durable_max);
    let s = sp.finish(Duration::from_secs(30));
    assert_eq!(s.undelivered(), 0, "{s:?}");
    assert_eq!(s.evicted, 0, "the log is large enough for the whole run");
    let n = rec.next_seq - 1;
    assert_exactly(&received(&store, id, 0), n);
    eprintln!(
        "uplink_kill: {cases} kills ({cuts} with the link cut), {n} records, last durable report {durable_max}, all delivered once"
    );
}
