//! Real-process kill test for the write-ahead log (milestone M2).
//!
//! The test binary relaunches itself as a writer process on a real log file:
//! it appends records, and at random syncs, acknowledges and checkpoints,
//! reporting each completed operation on stdout. The parent kills it with
//! SIGKILL a random 2 to 42 ms after it has opened the log, recovers the file in its own process, and
//! checks it against the reports, then starts the next writer on the same
//! file. Every record names its sequence number and the writer that wrote
//! it, and its content is a function of both, so a record surviving from an
//! earlier writer, or torn, cannot pass for a current one.
//!
//! After every kill:
//! 1. The recovered records are contiguous from the head, each intact and
//!    written by the writer that last reported appending that sequence
//!    number (or, for at most one record past the last report, by the
//!    writer just killed).
//! 2. Nothing reported as appended is lost (records before the head were
//!    acknowledged, or evicted and counted when the log was full): the
//!    operating system keeps every completed write of a killed process.
//! 3. The head is at or past the last reported checkpoint.
//!
//! `WAL_KILL_CASES` sets the number of kills (default 200).

#![cfg(unix)]

use anyshake_spsc_bridge::wal::{create_file, open_file, Wal};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const CAP: u64 = 64 * 1024;

fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The record a writer `inc` appends as `seq`: header (seq, inc, len) and a
/// body derived from all three.
fn payload(seq: u64, inc: u32) -> Vec<u8> {
    let len = (mix(seq ^ (u64::from(inc) << 40)) % 300) as usize;
    let mut p = Vec::with_capacity(16 + len);
    p.extend_from_slice(&seq.to_le_bytes());
    p.extend_from_slice(&inc.to_le_bytes());
    p.extend_from_slice(&(len as u32).to_le_bytes());
    let mut h = seq.wrapping_mul(31) ^ u64::from(inc);
    for _ in 0..len {
        h = mix(h);
        p.push(h as u8);
    }
    p
}

/// Decodes and checks a record; returns its writer.
fn writer_of(seq: u64, p: &[u8]) -> Result<u32, String> {
    if p.len() < 16 {
        return Err(format!("record {seq}: {} bytes", p.len()));
    }
    let s = u64::from_le_bytes(p[0..8].try_into().unwrap());
    let inc = u32::from_le_bytes(p[8..12].try_into().unwrap());
    if s != seq || payload(seq, inc) != p {
        return Err(format!(
            "record {seq}: content is not what writer {inc} appends"
        ));
    }
    Ok(inc)
}

/// The writer process: runs until killed.
#[test]
fn child_writer() {
    let Ok(path) = std::env::var("WAL_KILL_PATH") else {
        return; // an ordinary test run: nothing to do
    };
    let path = PathBuf::from(path);
    let inc: u32 = std::env::var("WAL_KILL_INC").unwrap().parse().unwrap();
    let (mut w, _) = if path.exists() {
        open_file(&path, CAP).unwrap()
    } else {
        create_file(&path, CAP).unwrap()
    };
    let out = std::io::stdout();
    let mut out = out.lock();
    let mut r = u64::from(inc).wrapping_mul(0xD1B5_4A32_D192_ED03);
    writeln!(out, "R {}", w.next_seq()).unwrap();
    out.flush().unwrap();
    loop {
        r = mix(r);
        match r % 100 {
            0..=79 => {
                let seq = w.next_seq();
                assert_eq!(w.append(&payload(seq, inc)).unwrap(), seq);
                writeln!(out, "A {seq}").unwrap();
            }
            80..=83 => {
                w.sync().unwrap();
                writeln!(out, "S {}", w.next_seq() - 1).unwrap();
            }
            84..=94 => {
                let (acked, next) = (w.acked().seq, w.next_seq());
                if next > acked {
                    w.ack(acked + mix(r) % (next - acked)).unwrap();
                }
            }
            _ => {
                w.checkpoint().unwrap();
                writeln!(out, "C {}", w.head().seq).unwrap();
            }
        }
        out.flush().unwrap();
    }
}

/// The tag and number a writer line ends with. The test harness may print
/// its own text before the first one on the same line ("test child_writer
/// ... R 1"), so only the last two words count.
fn tag(line: &str) -> Option<(&str, u64)> {
    let mut w = line.split_whitespace().rev();
    let v = w.next()?.parse().ok()?;
    let t = w.next()?;
    Some((t, v))
}

struct Report {
    appended: Vec<u64>,
    last_checkpoint: Option<u64>,
}

fn run_writer(exe: &Path, path: &Path, inc: u32, delay: Duration) -> Report {
    let mut child = Command::new(exe)
        .args(["child_writer", "--exact", "--nocapture", "--test-threads=1"])
        .env("WAL_KILL_PATH", path)
        .env("WAL_KILL_INC", inc.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn writer");
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let reader = std::thread::spawn(move || {
        for l in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(l).is_err() {
                break;
            }
        }
    });
    // The kill clock starts once the writer has opened the log, so a slow
    // start (process launch, a full sync on macOS) never wastes a run.
    let mut lines = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(left) {
            Ok(l) => {
                let ready = matches!(tag(&l), Some(("R", _)));
                lines.push(l);
                if ready {
                    break;
                }
            }
            Err(e) => {
                let _ = child.kill();
                panic!("writer {inc} not ready within 60 s: {e}");
            }
        }
    }
    std::thread::sleep(delay);
    child.kill().expect("SIGKILL");
    child.wait().expect("reap");
    reader.join().unwrap();
    lines.extend(rx.try_iter());
    let mut rep = Report {
        appended: Vec::new(),
        last_checkpoint: None,
    };
    for l in &lines {
        match tag(l) {
            Some(("A", seq)) => rep.appended.push(seq),
            Some(("C", seq)) => rep.last_checkpoint = Some(seq),
            _ => {}
        }
    }
    rep
}

#[test]
fn a_killed_writer_loses_nothing_it_reported_and_leaves_an_exact_prefix() {
    let cases: u32 = std::env::var("WAL_KILL_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200);
    let exe = std::env::current_exe().unwrap();
    let path = std::env::temp_dir().join(format!("wal-kill-{}.log", std::process::id()));
    let _ = std::fs::remove_file(&path);
    // Removes the log file however the test ends, failures included.
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _cleanup = Cleanup(path.clone());
    // Which writer last appended each sequence number.
    let mut owner: HashMap<u64, u32> = HashMap::new();
    let mut head_floor = 1u64;
    let (mut appended, mut unreported, mut checkpointed_runs, mut bytes) = (0u64, 0u64, 0u64, 0u64);
    let mut rng = 0x5EED_u64;
    for inc in 1..=cases {
        rng = mix(rng);
        let delay = Duration::from_micros(2_000 + rng % 40_000);
        let rep = run_writer(&exe, &path, inc, delay);
        for &s in &rep.appended {
            owner.insert(s, inc);
            bytes += (24 + payload(s, inc).len() as u64 + 7) & !7;
        }
        appended += rep.appended.len() as u64;
        if let Some(h) = rep.last_checkpoint {
            head_floor = head_floor.max(h);
            checkpointed_runs += 1;
        }
        // Recover in this process.
        let (w, r): (Wal<std::fs::File>, _) =
            open_file(&path, CAP).unwrap_or_else(|e| panic!("kill {inc}: log does not open: {e}"));
        assert!(
            r.first_seq >= head_floor,
            "kill {inc}: head {} behind the reported checkpoint {head_floor}",
            r.first_seq
        );
        let mut c = w.head();
        let mut last = c.seq - 1;
        while let Some((p, next)) = w.read(c).unwrap() {
            let by = writer_of(c.seq, &p).unwrap_or_else(|e| panic!("kill {inc}: {e}"));
            let want = owner.get(&c.seq).copied();
            match want {
                Some(o) => assert_eq!(
                    by, o,
                    "kill {inc}: record {} by writer {by}, last reported by {o}",
                    c.seq
                ),
                None => {
                    // Appended but killed before the report: only possible
                    // for the last record, and only by the writer killed.
                    assert_eq!(
                        by, inc,
                        "kill {inc}: unreported record {} by writer {by}",
                        c.seq
                    );
                    assert_eq!(
                        next.seq, r.next_seq,
                        "kill {inc}: unreported record {} not last",
                        c.seq
                    );
                    owner.insert(c.seq, inc);
                    unreported += 1;
                }
            }
            last = c.seq;
            c = next;
        }
        assert_eq!(last + 1, r.next_seq, "kill {inc}: contiguous to the tail");
        if let Some(&max) = rep.appended.iter().max() {
            assert!(
                last >= max,
                "kill {inc}: record {max} reported appended but lost (log ends at {last})"
            );
        }
        // Sequence numbers past the tail will be written again by the next
        // writer; forget their owners.
        owner.retain(|&s, _| s <= last);
        drop(w);
    }
    let laps = bytes as f64 / (CAP - 4096) as f64;
    eprintln!(
        "{cases} kills: {appended} reported appends, {unreported} appended but unreported, \
         {checkpointed_runs} runs with a checkpoint, about {laps:.0} laps of the log"
    );
    assert!(
        appended > u64::from(cases) * 10,
        "the writers must actually write"
    );
    std::fs::remove_file(&path).unwrap();
}
