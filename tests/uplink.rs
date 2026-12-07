//! Store and forward over real sockets and real files: link cuts, sink
//! supersession, daemon restarts, eviction and a lying sink.
#![cfg(unix)]

mod common;

use anyshake_spsc_bridge::uplink::{
    decode_block, encode_block, read_have, read_hello, write_have, SinkStore, Spool, SpoolStats,
};
use common::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

fn offer(sp: &Spool, range: std::ops::Range<u64>, pace: Duration) {
    let tx = sp.sender();
    for k in range {
        let (c, t, f, s) = block(k);
        tx.offer(&c, t, f, &s);
        if !pace.is_zero() {
            thread::sleep(pace);
        }
    }
}

#[test]
fn block_codec_round_trips_and_rejects_damage() {
    let s: Vec<i32> = vec![i32::MIN, -1, 0, 1, i32::MAX];
    let b = encode_block("EHZ", -5, 250, &s);
    let r = decode_block(&b).unwrap();
    assert_eq!(
        (r.channel.as_str(), r.t0_ms, r.fs, &r.samples[..]),
        ("EHZ", -5, 250, &s[..])
    );
    assert!(decode_block(&b[..b.len() - 1]).is_err());
    let mut v = b.clone();
    v[0] = 2;
    assert!(decode_block(&v).is_err());
    let mut long = b.clone();
    long.extend_from_slice(&[0; 4]);
    assert!(decode_block(&long).is_err());
}

#[test]
fn sink_store_cuts_a_torn_tail_and_drops_duplicates() {
    let d = Dir::new("store");
    let p = d.file("sink.bin");
    let mut st = SinkStore::open(&p).unwrap();
    let (t, have) = st.claim(7);
    assert_eq!(have, 0);
    let batch: Vec<(u64, Vec<u8>)> = (1..=5).map(|s| (s, vec![s as u8; 10])).collect();
    assert_eq!(st.commit(7, t, &batch).unwrap(), 5);
    assert_eq!(st.commit(7, t, &batch[2..]).unwrap(), 5);
    assert_eq!(st.duplicates, 3);
    drop(st);
    // A crash in the middle of the next write leaves half a record.
    let len = std::fs::metadata(&p).unwrap().len();
    let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
    f.write_all(b"SNK1\x0a\x00\x00\x00partial").unwrap();
    drop(f);
    let st = SinkStore::open(&p).unwrap();
    assert_eq!(st.have(7), 5);
    assert_eq!(st.truncated, 15);
    assert_eq!(std::fs::metadata(&p).unwrap().len(), len);
    // A flipped payload byte ends the store at the damaged record.
    drop(st);
    let mut bytes = std::fs::read(&p).unwrap();
    bytes[24 + 10 + 4 + 24 + 3] ^= 1; // payload of the second record
    std::fs::write(&p, &bytes).unwrap();
    assert_eq!(SinkStore::read_all(&p).unwrap().len(), 1);
}

#[test]
fn a_superseded_session_cannot_commit() {
    let d = Dir::new("claim");
    let mut st = SinkStore::open(&d.file("s.bin")).unwrap();
    let (old, _) = st.claim(1);
    let (new, _) = st.claim(1);
    assert!(st.commit(1, old, &[(1, vec![1])]).is_err());
    assert_eq!(st.commit(1, new, &[(1, vec![1])]).unwrap(), 1);
    // Claims are per log.
    let (other, have) = st.claim(2);
    assert_eq!(have, 0);
    assert_eq!(st.commit(2, other, &[(1, vec![2])]).unwrap(), 1);
}

#[test]
fn link_cuts_delay_delivery_but_lose_nothing() {
    let d = Dir::new("cuts");
    let store = d.file("sink.bin");
    let relay = Relay::new(start_sink(&store));
    let (sp, rec, id) = Spool::start(
        &cfg(d.file("log.wal"), 1 << 20, Some(relay.addr.clone())),
        quiet(),
    )
    .unwrap();
    assert_eq!((rec.first_seq, rec.next_seq), (1, 1));
    let n = 3000;
    let feeder = {
        let tx = sp.sender();
        thread::spawn(move || {
            for k in 0..n {
                let (c, t, f, s) = block(k);
                tx.offer(&c, t, f, &s);
                thread::sleep(Duration::from_micros(300));
            }
        })
    };
    for _ in 0..4 {
        thread::sleep(Duration::from_millis(120));
        relay.cut();
        thread::sleep(Duration::from_millis(150));
        relay.restore();
    }
    feeder.join().unwrap();
    let s = sp.finish(Duration::from_secs(20));
    assert_eq!(s.failed, None);
    assert_eq!((s.appended, s.queue_full, s.evicted), (n, 0, 0));
    assert_eq!(s.undelivered(), 0, "{s:?}");
    assert!(
        s.connects >= 2,
        "the link was cut, so it reconnected: {s:?}"
    );
    assert_exactly(&received(&store, id, 0), n);
}

#[test]
fn a_restarted_daemon_delivers_what_it_logged_while_the_sink_was_down() {
    let d = Dir::new("restart");
    let store = d.file("sink.bin");
    let log = d.file("log.wal");
    // Run 1: no sink reachable (nothing listens on the relay's target).
    let dead = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().to_string()
    };
    let (sp, _, id) = Spool::start(&cfg(log.clone(), 1 << 20, Some(dead)), quiet()).unwrap();
    offer(&sp, 0..500, Duration::ZERO);
    let s = sp.finish(Duration::from_millis(200));
    assert_eq!((s.appended, s.acked, s.undelivered()), (500, 0, 500));
    // Run 2: same log, the sink is back.
    let addr = start_sink(&store);
    let (sp, rec, id2) = Spool::start(&cfg(log.clone(), 1 << 20, Some(addr)), quiet()).unwrap();
    assert_eq!(id2, id, "same file, same log");
    assert_eq!((rec.first_seq, rec.next_seq), (1, 501));
    offer(&sp, 500..800, Duration::ZERO);
    let s = sp.finish(Duration::from_secs(20));
    assert_eq!((s.appended, s.undelivered(), s.acked), (300, 0, 800));
    assert_exactly(&received(&store, id, 0), 800);
    // Run 3: nothing new; the acknowledged records stay released.
    let addr = start_sink(&store);
    let (sp, rec, _) = Spool::start(&cfg(log, 1 << 20, Some(addr)), quiet()).unwrap();
    assert_eq!((rec.first_seq, rec.next_seq), (801, 801));
    let s = sp.finish(Duration::from_secs(5));
    assert_eq!((s.sent, s.undelivered()), (0, 0));
    assert_exactly(&received(&store, id, 0), 800);
}

#[test]
fn a_full_log_evicts_the_oldest_and_the_sink_sees_exactly_that_gap() {
    let d = Dir::new("evict");
    let store = d.file("sink.bin");
    let log = d.file("log.wal");
    let (sp, _, id) = Spool::start(&cfg(log.clone(), 64 << 10, None), quiet()).unwrap();
    let n = 2000;
    offer(&sp, 0..n, Duration::ZERO);
    let s = sp.finish(Duration::ZERO);
    assert!(s.evicted > 0 && s.evicted < n, "{s:?}");
    let addr = start_sink(&store);
    let (sp, rec, _) = Spool::start(&cfg(log, 64 << 10, Some(addr)), quiet()).unwrap();
    assert_eq!(rec.first_seq, s.evicted + 1);
    let s2 = sp.finish(Duration::from_secs(20));
    assert_eq!(s2.undelivered(), 0, "{s2:?}");
    let got = received(&store, id, 0);
    let want: Vec<u64> = (s.evicted + 1..=n).collect();
    assert_eq!(got, want, "everything the log still held, once, in order");
}

#[test]
fn eviction_while_connected_moves_past_the_gap() {
    // A sink that accepts but acknowledges slowly would stall; this one
    // stalls completely while the writer overruns a small log, then
    // recovers. The uplink must skip what was evicted and deliver the rest.
    let d = Dir::new("evict-live");
    let store = d.file("sink.bin");
    let relay = Relay::new(start_sink(&store));
    relay.cut();
    let (sp, _, id) = Spool::start(
        &cfg(d.file("log.wal"), 64 << 10, Some(relay.addr.clone())),
        quiet(),
    )
    .unwrap();
    offer(&sp, 0..1000, Duration::ZERO);
    wait_for("the writer", Duration::from_secs(10), || {
        sp.stats().appended == 1000
    });
    relay.restore();
    offer(&sp, 1000..1100, Duration::from_micros(200));
    let s = sp.finish(Duration::from_secs(20));
    assert_eq!(s.undelivered(), 0, "{s:?}");
    assert!(s.evicted > 0);
    // Records sent but not yet acknowledged can be evicted too, so the
    // count bounds the loss from above; what the sink holds must be one
    // unbroken run up to the newest record.
    let got = received(&store, id, 0);
    let first = got[0];
    assert!(
        first - 1 <= s.evicted,
        "lost {} > evicted {}",
        first - 1,
        s.evicted
    );
    let want: Vec<u64> = (first..=1100).collect();
    assert_eq!(got, want);
}

#[test]
fn a_sink_claiming_records_never_made_durable_is_refused() {
    let d = Dir::new("liar");
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let hellos = Arc::new(AtomicU64::new(0));
    let h = Arc::clone(&hellos);
    thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { continue };
            if read_hello(&mut c).is_ok() {
                h.fetch_add(1, Ordering::SeqCst);
                let _ = write_have(&mut c, 1_000_000);
            }
            let mut sink = Vec::new();
            let _ = c.read_to_end(&mut sink);
        }
    });
    let (sp, _, _) = Spool::start(&cfg(d.file("log.wal"), 1 << 20, Some(addr)), quiet()).unwrap();
    offer(&sp, 0..10, Duration::ZERO);
    wait_for("two refused sessions", Duration::from_secs(10), || {
        hellos.load(Ordering::SeqCst) >= 2
    });
    let s: SpoolStats = sp.finish(Duration::from_millis(100));
    assert_eq!((s.acked, s.sent, s.undelivered()), (0, 0, 10), "{s:?}");
    assert!(s.link_errors >= 2);
}

#[test]
fn hello_and_have_round_trip() {
    let mut b = Vec::new();
    anyshake_spsc_bridge::uplink::write_hello(&mut b, 0xDEAD_BEEF, 42).unwrap();
    assert_eq!(read_hello(&mut &b[..]).unwrap(), (0xDEAD_BEEF, 42));
    let mut h = Vec::new();
    write_have(&mut h, 9).unwrap();
    assert_eq!(read_have(&mut &h[..]).unwrap(), 9);
    assert!(read_have(&mut &b[..12]).is_err(), "a hello is not a have");
    assert!(read_hello(&mut &[h.clone(), vec![0; 8]].concat()[..]).is_err());
}

#[test]
fn digest_of_the_delivered_stream_matches_the_logged_one() {
    let d = Dir::new("digest");
    let store = d.file("sink.bin");
    let addr = start_sink(&store);
    let (sp, _, _) = Spool::start(&cfg(d.file("log.wal"), 1 << 20, Some(addr)), quiet()).unwrap();
    offer(&sp, 0..300, Duration::ZERO);
    let s = sp.finish(Duration::from_secs(20));
    let mut h = 0;
    for r in SinkStore::read_all(&store).unwrap() {
        h = anyshake_spsc_bridge::uplink::digest(h, &r.payload);
    }
    assert_eq!(h, s.digest);
    // Order matters.
    let (a, b) = (encode_block("A", 0, 1, &[1]), encode_block("B", 0, 1, &[2]));
    use anyshake_spsc_bridge::uplink::digest as dg;
    assert_ne!(dg(dg(0, &a), &b), dg(dg(0, &b), &a));
}

#[test]
fn only_durable_records_are_sent() {
    // No group commit for 30 s: the records stay in the page cache, where a
    // power cut could still take them, so none may leave for the sink.
    let d = Dir::new("durable");
    let store = d.file("sink.bin");
    let addr = start_sink(&store);
    let mut c = cfg(d.file("log.wal"), 1 << 20, Some(addr));
    c.sync_every = Duration::from_secs(30);
    let (sp, _, id) = Spool::start(&c, quiet()).unwrap();
    offer(&sp, 0..50, Duration::ZERO);
    wait_for("the writer", Duration::from_secs(10), || {
        sp.stats().appended == 50
    });
    thread::sleep(Duration::from_millis(500));
    let s = sp.stats();
    assert_eq!((s.durable, s.sent, s.acked), (1, 0, 0), "{s:?}");
    assert!(received(&store, id, 0).is_empty());
    // Stopping makes them durable, and only then are they delivered.
    let s = sp.finish(Duration::from_secs(20));
    assert_eq!((s.durable, s.undelivered()), (51, 0));
    assert_exactly(&received(&store, id, 0), 50);
}

#[test]
fn a_sink_claiming_records_not_yet_durable_releases_nothing() {
    // Appended but not synced: a sink that says it has them must not make
    // the log release them.
    let d = Dir::new("liar-near");
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let hellos = Arc::new(AtomicU64::new(0));
    let h = Arc::clone(&hellos);
    thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { continue };
            if read_hello(&mut c).is_ok() {
                h.fetch_add(1, Ordering::SeqCst);
                let _ = write_have(&mut c, 5);
            }
            let mut sink = Vec::new();
            let _ = c.read_to_end(&mut sink);
        }
    });
    let mut c = cfg(d.file("log.wal"), 1 << 20, Some(addr));
    c.sync_every = Duration::from_secs(30);
    let (sp, _, _) = Spool::start(&c, quiet()).unwrap();
    offer(&sp, 0..10, Duration::ZERO);
    wait_for("the writer", Duration::from_secs(10), || {
        sp.stats().appended == 10
    });
    let seen = hellos.load(Ordering::SeqCst);
    wait_for("two more sessions", Duration::from_secs(10), || {
        hellos.load(Ordering::SeqCst) >= seen + 2
    });
    let s = sp.stats();
    assert_eq!((s.durable, s.acked, s.sent), (1, 0, 0), "{s:?}");
    sp.finish(Duration::ZERO);
}

#[test]
fn a_stalled_link_that_outlives_a_deep_eviction_resumes_without_a_reconnect() {
    // The sink stops acknowledging while the writer overruns the log by
    // more than the send window. When the link moves again, the uplink must
    // skip what was evicted and carry on in the same session, not sit out
    // the acknowledgement timeout.
    let d = Dir::new("stall");
    let store = d.file("sink.bin");
    let relay = Relay::new(start_sink(&store));
    let (sp, _, id) = Spool::start(
        &cfg(d.file("log.wal"), 64 << 10, Some(relay.addr.clone())),
        quiet(),
    )
    .unwrap();
    wait_for("the link", Duration::from_secs(10), || {
        sp.stats().connects == 1
    });
    relay.pause(true);
    let w = std::time::Instant::now();
    offer(&sp, 0..20_000, Duration::ZERO);
    // A generous guard: the cost of a full log is checked exactly by the
    // WAL's sync-count test; this one only needs the overrun to finish.
    wait_for("the writer", Duration::from_secs(120), || {
        sp.stats().appended == 20_000
    });
    eprintln!(
        "stall test: 20 000 appends to a full 64 KiB log in {:?}",
        w.elapsed()
    );
    let t = std::time::Instant::now();
    relay.pause(false);
    // A generous guard; the property is pinned by `connects == 1`: an
    // uplink that counted evicted records against its window would sit
    // until the 10 s acknowledgement timeout and reconnect.
    // Measured at the sink, not from the sender's counters: done when the
    // sink holds the newest record.
    wait_for("delivery", Duration::from_secs(30), || {
        SinkStore::read_all(&store)
            .map(|r| r.last().map(|x| x.seq) == Some(20_000))
            .unwrap_or(false)
    });
    eprintln!(
        "stall test: the sink held the newest record {:?} after the stall",
        t.elapsed()
    );
    let s = sp.finish(Duration::from_secs(5));
    assert_eq!(s.connects, 1, "same session throughout: {s:?}");
    assert!(s.evicted > 8192, "{s:?}");
    // Each gap is records evicted before they could be sent; whatever the
    // sink holds arrived once, in order, and ends with the newest record.
    let got = received(&store, id, 0);
    assert!(got.windows(2).all(|w| w[1] > w[0]));
    assert_eq!(*got.last().unwrap(), 20_000);
    let lost = 20_000 - got.len() as u64;
    assert!(lost <= s.evicted, "lost {lost} > evicted {}", s.evicted);
}

type Lines = Arc<std::sync::Mutex<Vec<String>>>;
type LogFn = Arc<dyn Fn(String) + Send + Sync>;

fn collecting() -> (Lines, LogFn) {
    let lines: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let l = Arc::clone(&lines);
    (lines, Arc::new(move |s| l.lock().unwrap().push(s)))
}

fn set_aside_files(dir: &Dir) -> Vec<std::path::PathBuf> {
    let mut v: Vec<_> = std::fs::read_dir(&dir.0)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.to_string_lossy().contains(".broken-"))
        .collect();
    v.sort();
    v
}

#[test]
fn a_log_whose_creation_was_cut_short_is_set_aside_and_replaced() {
    // What a power cut during creation can leave: an empty file, a file
    // partly zeroed, or a full-length file without its header.
    let cap = 1u64 << 20;
    for (what, bytes) in [
        ("empty", vec![]),
        ("partly zeroed", vec![0u8; (cap / 3) as usize]),
        ("no header", vec![0u8; cap as usize]),
    ] {
        let d = Dir::new("torn-create");
        let path = d.file("log.wal");
        std::fs::write(&path, &bytes).unwrap();
        let (lines, log) = collecting();
        let (sp, rec, _) = Spool::start(&cfg(path.clone(), cap, None), log)
            .unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!((rec.first_seq, rec.next_seq), (1, 1), "{what}");
        offer(&sp, 0..10, Duration::ZERO);
        assert_eq!(sp.finish(Duration::ZERO).appended, 10, "{what}");
        let aside = set_aside_files(&d);
        assert_eq!(aside.len(), 1, "{what}");
        assert_eq!(
            std::fs::read(&aside[0]).unwrap(),
            bytes,
            "{what}: kept as it was"
        );
        assert_eq!(std::fs::metadata(&path).unwrap().len(), cap);
        let l = lines.lock().unwrap();
        assert!(
            l.iter().any(|s| s.starts_with("wal_set_aside ")),
            "{what}: {l:?}"
        );
    }
}

#[test]
fn a_damaged_log_is_set_aside_with_its_contents_kept() {
    let cap = 1u64 << 20;
    let d = Dir::new("damaged");
    let path = d.file("log.wal");
    let (sp, _, id) = Spool::start(&cfg(path.clone(), cap, None), quiet()).unwrap();
    offer(&sp, 0..50, Duration::ZERO);
    sp.finish(Duration::ZERO);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[..128].fill(0); // both checkpoint slots
    std::fs::write(&path, &bytes).unwrap();
    let (sp, rec, id2) = Spool::start(&cfg(path.clone(), cap, None), quiet()).unwrap();
    assert_ne!(id2, id, "a new log");
    assert_eq!(rec.next_seq, 1);
    sp.finish(Duration::ZERO);
    let aside = set_aside_files(&d);
    assert_eq!(aside.len(), 1);
    assert_eq!(
        std::fs::read(&aside[0]).unwrap(),
        bytes,
        "the damaged log is kept byte for byte"
    );
}

#[test]
fn a_complete_log_of_another_size_is_refused_and_left_untouched() {
    let d = Dir::new("resized");
    let path = d.file("log.wal");
    let (sp, _, _) = Spool::start(&cfg(path.clone(), 1 << 20, None), quiet()).unwrap();
    offer(&sp, 0..50, Duration::ZERO);
    sp.finish(Duration::ZERO);
    let before = std::fs::read(&path).unwrap();
    let e = Spool::start(&cfg(path.clone(), 2 << 20, None), quiet())
        .err()
        .expect("refused");
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput, "{e}");
    assert!(e.to_string().contains("--wal-mb 1"), "{e}");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "not one byte changed"
    );
    assert!(set_aside_files(&d).is_empty());
    // With the size it was created with, it opens and keeps its records.
    let (sp, rec, _) = Spool::start(&cfg(path, 1 << 20, None), quiet()).unwrap();
    assert_eq!((rec.first_seq, rec.next_seq), (1, 51));
    sp.finish(Duration::ZERO);
}

/// xorshift64*: deterministic noise for the garbage tests.
fn noise(seed: &mut u64, n: usize) -> Vec<u8> {
    (0..n)
        .map(|_| {
            *seed ^= *seed >> 12;
            *seed ^= *seed << 25;
            *seed ^= *seed >> 27;
            (seed.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8
        })
        .collect()
}

#[test]
fn garbage_never_panics_the_decoders() {
    use anyshake_spsc_bridge::uplink::read_frame;
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    for i in 0..200_000usize {
        let n = (i * 7919) % 300;
        let mut b = noise(&mut seed, n);
        if i % 3 == 0 && b.len() > 2 {
            b[0] = 1; // a plausible version byte reaches deeper
        }
        let _ = decode_block(&b);
        let _ = read_frame(&mut &b[..]);
        let _ = read_hello(&mut &b[..]);
        let _ = read_have(&mut &b[..]);
    }
}

#[test]
fn a_damaged_store_opens_without_panicking_and_keeps_its_intact_prefix() {
    let d = Dir::new("store-noise");
    let p = d.file("s.bin");
    let mut st = SinkStore::open(&p).unwrap();
    let (t, _) = st.claim(3);
    let batch: Vec<(u64, Vec<u8>)> = (1..=20).map(|s| (s, vec![s as u8; 33])).collect();
    st.commit(3, t, &batch).unwrap();
    drop(st);
    let good = std::fs::read(&p).unwrap();
    let mut seed = 7u64;
    for k in 0..2_000usize {
        let mut b = good.clone();
        let cut = k % (good.len() + 1);
        b.truncate(cut);
        b.extend(noise(&mut seed, k % 97));
        std::fs::write(&p, &b).unwrap();
        let st = SinkStore::open(&p).unwrap();
        // Whatever survives is a prefix of the 20 records, in order.
        let h = st.have(3);
        assert!(h <= 20);
        drop(st);
        let recs = SinkStore::read_all(&p).unwrap();
        assert_eq!(recs.len() as u64, h);
        assert!(recs
            .iter()
            .zip(1u64..)
            .all(|(r, s)| r.seq == s && r.payload == vec![s as u8; 33]));
    }
}

#[test]
fn the_sink_survives_garbage_connections_and_keeps_serving() {
    let d = Dir::new("sink-noise");
    let store = d.file("sink.bin");
    let addr = start_sink(&store);
    let mut seed = 11u64;
    for k in 0..200usize {
        if let Ok(mut c) = std::net::TcpStream::connect(&addr) {
            let mut b = noise(&mut seed, 1 + k * 13 % 4000);
            if k % 2 == 0 {
                // A valid greeting, then garbage frames.
                let mut h = Vec::new();
                anyshake_spsc_bridge::uplink::write_hello(&mut h, 99, 1).unwrap();
                h.extend_from_slice(&b);
                b = h;
            }
            let _ = c.write_all(&b);
        }
    }
    // A real spool still gets everything through, exactly once.
    let (sp, _, id) = Spool::start(&cfg(d.file("log.wal"), 1 << 20, Some(addr)), quiet()).unwrap();
    offer(&sp, 0..200, Duration::ZERO);
    let s = sp.finish(Duration::from_secs(20));
    assert_eq!(s.undelivered(), 0, "{s:?}");
    assert_exactly(&received(&store, id, 0), 200);
}
