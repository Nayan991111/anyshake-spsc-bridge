//! Crash fault model for the write-ahead log (milestone M2).
//!
//! A simulated disk keeps a durable image and the writes made since the last
//! sync. A power cut persists an arbitrary subset of those writes' 512-byte
//! sectors, in any order (sector writes are atomic, nothing else is); a
//! process crash persists every completed write. Faults are also injected
//! inside operations: the Nth storage call fails, with that write itself
//! possibly torn. Random workloads of appends, syncs, acknowledgements and
//! checkpoints, interleaved with crashes and reopenings, are checked against
//! an oracle after every recovery:
//!
//! 1. Prefix: the recovered records are exactly the appended records from the
//!    recovered head on, byte for byte, with nothing after a gap.
//! 2. Durability: every record appended before a successful sync, from the
//!    recovered head on, is present.
//! 3. Process crashes lose nothing.
//! 4. The head never moves backwards past a durable checkpoint, and never
//!    past records that were not acknowledged unless the log reported them
//!    dropped.
//!
//! `WAL_FUZZ_CASES` sets the number of random cases and `WAL_FUZZ_FROM` the
//! first one, so a failing case replays alone; `WAL_FUZZ_TRACE=1` prints
//! every operation and recovery of the cases run.

use anyshake_spsc_bridge::wal::{Cursor, Storage, Wal};
use std::io;

const SECTOR: u64 = 512;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[derive(Clone)]
struct SimDisk {
    durable: Vec<u8>,
    cache: Vec<u8>,
    pending: Vec<(u64, Vec<u8>)>,
    /// Storage calls left before the power fails; `None` never fails.
    budget: Option<u64>,
    calls: u64,
}

impl SimDisk {
    fn new(cap: u64) -> Self {
        SimDisk {
            durable: vec![0xA5; cap as usize],
            cache: vec![0xA5; cap as usize],
            pending: Vec::new(),
            budget: None,
            calls: 0,
        }
    }

    fn spend(&mut self) -> io::Result<()> {
        self.calls += 1;
        match &mut self.budget {
            Some(0) => Err(io::Error::other("power failed")),
            Some(n) => {
                *n -= 1;
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// The disk after a power cut: any subset of the pending sectors, in any
    /// order, reaches the durable image.
    fn power_cut(&self, rng: &mut Rng) -> SimDisk {
        let mut chunks = Vec::new();
        for (off, data) in &self.pending {
            let mut a = *off;
            let end = off + data.len() as u64;
            while a < end {
                let b = ((a / SECTOR + 1) * SECTOR).min(end);
                chunks.push((a, data[(a - off) as usize..(b - off) as usize].to_vec()));
                a = b;
            }
        }
        for i in (1..chunks.len()).rev() {
            chunks.swap(i, rng.below(i as u64 + 1) as usize);
        }
        let mut d = self.durable.clone();
        for (off, data) in chunks {
            if rng.below(2) == 0 {
                d[off as usize..off as usize + data.len()].copy_from_slice(&data);
            }
        }
        SimDisk {
            cache: d.clone(),
            durable: d,
            pending: Vec::new(),
            budget: None,
            calls: 0,
        }
    }

    /// The disk after the process is killed: every completed write survives.
    fn process_kill(&self) -> SimDisk {
        SimDisk {
            durable: self.cache.clone(),
            cache: self.cache.clone(),
            pending: Vec::new(),
            budget: None,
            calls: 0,
        }
    }
}

impl Storage for SimDisk {
    fn read_at(&self, buf: &mut [u8], off: u64) -> io::Result<()> {
        buf.copy_from_slice(&self.cache[off as usize..off as usize + buf.len()]);
        Ok(())
    }
    fn write_at(&mut self, buf: &[u8], off: u64) -> io::Result<()> {
        let failing = self.spend().is_err();
        // A write cut by the power may still have reached the cache in part.
        let n = if failing { buf.len() / 2 } else { buf.len() };
        self.cache[off as usize..off as usize + n].copy_from_slice(&buf[..n]);
        self.pending.push((off, buf[..n].to_vec()));
        if failing {
            Err(io::Error::other("power failed"))
        } else {
            Ok(())
        }
    }
    fn sync(&mut self) -> io::Result<()> {
        self.spend()?;
        self.durable = self.cache.clone();
        self.pending.clear();
        Ok(())
    }
}

/// Everything the log holds from its acknowledged position, by reading.
fn contents(w: &Wal<SimDisk>) -> Vec<(u64, Vec<u8>)> {
    let mut out = Vec::new();
    let mut c: Cursor = w.head();
    while let Some((p, next)) = w.read(c).expect("read") {
        out.push((c.seq, p));
        c = next;
    }
    out
}

struct Oracle {
    /// Every record of the current history, by sequence number (index seq-1).
    log: Vec<Vec<u8>>,
    /// Highest sequence number made durable by a successful sync.
    synced: u64,
    /// Head of the last checkpoint known durable.
    head: u64,
    /// Highest acknowledged sequence number.
    acked: u64,
}

struct Stats {
    power_cuts: u64,
    kills: u64,
    injected: u64,
    records: u64,
    dropped: u64,
    wraps: u64,
}

fn check_recovery(
    w: &Wal<SimDisk>,
    o: &mut Oracle,
    lossless: bool,
    head_bound: u64,
    dropped: u64,
    case: u64,
) {
    let got = contents(w);
    let first = w.head().seq;
    assert!(
        first >= o.head && first <= head_bound,
        "case {case}: head {first} outside [{}, {head_bound}]",
        o.head
    );
    // Records before the head are gone only if acknowledged or dropped.
    assert!(
        first <= o.acked + 1 + dropped,
        "case {case}: head {first} passed unacknowledged records (acked {}, dropped {dropped})",
        o.acked
    );
    for (k, (seq, p)) in got.iter().enumerate() {
        assert_eq!(*seq, first + k as u64, "case {case}: sequence");
        let want = o.log.get(*seq as usize - 1);
        assert_eq!(
            Some(p),
            want,
            "case {case}: record {seq} is not what was appended"
        );
    }
    let last = first + got.len() as u64 - 1; // first - 1 if empty
    if o.synced >= first {
        assert!(
            last >= o.synced,
            "case {case}: synced records up to {} lost; recovered to {last}",
            o.synced
        );
    }
    if lossless {
        assert_eq!(
            last,
            o.log.len() as u64,
            "case {case}: a process kill lost records"
        );
    }
    assert_eq!(w.next_seq(), last + 1);
    o.log.truncate(last as usize);
    o.synced = last;
    o.head = first;
    o.acked = o.acked.max(first - 1).min(last);
}

fn run_case(case: u64, steps: u64, st: &mut Stats, trace: bool) {
    let mut rng = Rng(case.wrapping_mul(0x2545_F491_4F6C_DD1D) ^ 0x00C0_FFEE);
    // Small logs so the circle wraps and fills often.
    let cap = 8192 + 8 * rng.below(1024);
    let (mut w, _) = Wal::create(SimDisk::new(cap), cap).expect("create");
    let mut o = Oracle {
        log: Vec::new(),
        synced: 0,
        head: 1,
        acked: 0,
    };
    let mut dropped_since = 0u64;
    for _ in 0..steps {
        let r = rng.below(100);
        let inject = rng.below(25) == 0;
        if inject {
            w.storage_mut().budget = Some(rng.below(4));
        }
        let before_drop = w.dropped();
        let before_tail = w.tail().off;
        let res: io::Result<()> = if r < 60 {
            let len = rng.below(w.max_payload() as u64 / 3 + 1) as usize;
            let p: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
            let expect = o.log.len() as u64 + 1;
            let res = w.append(&p).map(|seq| assert_eq!(seq, expect));
            // If the power failed during it, its fate is unknown: the oracle
            // keeps it and recovery may or may not.
            o.log.push(p);
            st.records += 1;
            res
        } else if r < 70 {
            let res = w.sync();
            if res.is_ok() {
                o.synced = o.log.len() as u64;
            }
            res
        } else if r < 82 {
            let (next, acked) = (w.next_seq(), w.acked().seq);
            if next > acked {
                let seq = acked + rng.below(next - acked);
                o.acked = o.acked.max(seq);
                w.ack(seq)
            } else {
                Ok(())
            }
        } else if r < 92 {
            let res = w.checkpoint();
            if res.is_ok() {
                o.synced = o.log.len() as u64;
            }
            res
        } else {
            Ok(())
        };
        dropped_since += w.dropped() - before_drop;
        if w.tail().off < before_tail {
            st.wraps += 1;
        }
        if res.is_ok() {
            // A successful operation leaves the head durable.
            o.head = w.head().seq;
        }
        if trace {
            eprintln!(
                "op r={r} inject={inject} ok={} head={:?} acked={:?} tail={:?} synced={}",
                res.is_ok(),
                w.head(),
                w.acked(),
                w.tail(),
                o.synced
            );
        }
        let crash = res.is_err() || inject || r >= 96;
        if !crash {
            continue;
        }
        let kill = res.is_ok() && rng.below(2) == 0;
        let head_bound = if res.is_ok() {
            w.head().seq
        } else {
            w.next_seq() + 1
        };
        st.dropped += w.dropped();
        let d = w.into_storage();
        let d = if kill {
            st.kills += 1;
            d.process_kill()
        } else {
            st.power_cuts += 1;
            if res.is_err() {
                st.injected += 1;
            }
            d.power_cut(&mut rng)
        };
        let (w2, rec) = Wal::open(d, cap).expect("reopen");
        w = w2;
        if trace {
            eprintln!(
                "recovered kill={kill} {rec:?} head={:?} tail={:?}",
                w.head(),
                w.tail()
            );
        }
        check_recovery(&w, &mut o, kill, head_bound, dropped_since, case);
        dropped_since = 0;
    }
    st.dropped += w.dropped();
}

#[test]
fn recovery_is_an_exact_prefix_under_power_cuts_kills_and_torn_writes() {
    let cases: u64 = std::env::var("WAL_FUZZ_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5000);
    let mut st = Stats {
        power_cuts: 0,
        kills: 0,
        injected: 0,
        records: 0,
        dropped: 0,
        wraps: 0,
    };
    let env = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u64>().ok());
    let from = env("WAL_FUZZ_FROM").unwrap_or(0);
    let trace = env("WAL_FUZZ_TRACE") == Some(1);
    for case in from..from + cases {
        run_case(case, 400, &mut st, trace);
    }
    eprintln!(
        "{cases} cases: {} records appended, {} power cuts ({} inside an operation), {} process kills, {} wraps, {} dropped on overflow",
        st.records, st.power_cuts, st.injected, st.kills, st.wraps, st.dropped
    );
    // The workload must actually exercise what it claims to.
    if cases >= 100 {
        assert!(st.power_cuts > cases && st.kills > cases / 2 && st.injected > cases / 4);
        assert!(st.wraps > cases && st.dropped > 0);
    }
}
