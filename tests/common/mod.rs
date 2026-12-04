//! Shared helpers for the uplink tests: temp dirs, an in-process sink, a
//! relay that can cut the link, and a deterministic block stream.
#![allow(dead_code)]

use anyshake_spsc_bridge::uplink::{decode_block, encode_block, serve, SinkStore, SpoolConfig};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub struct Dir(pub PathBuf);
impl Dir {
    pub fn new(tag: &str) -> Dir {
        static N: AtomicU64 = AtomicU64::new(0);
        let d = std::env::temp_dir().join(format!(
            "uplink-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    pub fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn quiet() -> Arc<dyn Fn(String) + Send + Sync> {
    Arc::new(|l| {
        if std::env::var_os("UPLINK_TRACE").is_some() {
            eprintln!("{l}")
        }
    })
}

/// A sink on an ephemeral port, serving `store`.
pub fn start_sink(store: &Path) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let s = Arc::new(Mutex::new(SinkStore::open(store).unwrap()));
    thread::spawn(move || serve(l, s, quiet()));
    addr
}

/// A TCP relay in front of the sink that can cut the link: open
/// connections are shut down and new ones refused until it is restored.
pub struct Relay {
    pub addr: String,
    down: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    conns: Arc<Mutex<Vec<TcpStream>>>,
}

impl Relay {
    pub fn new(target: String) -> Relay {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let down = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let conns: Arc<Mutex<Vec<TcpStream>>> = Arc::default();
        let (d, c, p) = (Arc::clone(&down), Arc::clone(&conns), Arc::clone(&paused));
        thread::spawn(move || {
            for a in l.incoming() {
                let Ok(a) = a else { continue };
                if d.load(Ordering::SeqCst) {
                    drop(a);
                    continue;
                }
                let Ok(b) = TcpStream::connect(&target) else {
                    continue;
                };
                let mut cs = c.lock().unwrap();
                cs.push(a.try_clone().unwrap());
                cs.push(b.try_clone().unwrap());
                pipe(
                    a.try_clone().unwrap(),
                    b.try_clone().unwrap(),
                    Arc::clone(&p),
                );
                pipe(b, a, Arc::clone(&p));
            }
        });
        Relay {
            addr,
            down,
            paused,
            conns,
        }
    }
    pub fn cut(&self) {
        self.down.store(true, Ordering::SeqCst);
        for s in self.conns.lock().unwrap().drain(..) {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
    pub fn restore(&self) {
        self.down.store(false, Ordering::SeqCst);
    }
    /// Stalls the link without closing it: nothing moves either way.
    pub fn pause(&self, on: bool) {
        self.paused.store(on, Ordering::SeqCst);
    }
}

pub fn pipe(mut from: TcpStream, mut to: TcpStream, paused: Arc<AtomicBool>) {
    thread::spawn(move || {
        let mut b = [0u8; 16384];
        loop {
            while paused.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(2));
            }
            match from.read(&mut b) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if to.write_all(&b[..n]).is_err() {
                        break;
                    }
                }
            }
        }
        let _ = to.shutdown(Shutdown::Both);
    });
}

pub fn cfg(path: PathBuf, cap: u64, sink: Option<String>) -> SpoolConfig {
    SpoolConfig {
        path,
        capacity: cap,
        sink,
        sync_every: Duration::from_millis(5),
        queue: 1 << 16,
    }
}

/// Block `k` of a deterministic stream: three channels, 25 samples each.
pub fn block(k: u64) -> (String, i64, u32, Vec<i32>) {
    let ch = ["EHZ", "EHE", "EHN"][(k % 3) as usize].to_owned();
    let t0 = 1_800_000_000_000 + (k / 3) as i64 * 100;
    let s = (0..25)
        .map(|i| ((k * 31 + i) as i32).wrapping_mul(2_654_435_761u32 as i32))
        .collect();
    (ch, t0, 250, s)
}

/// The sink's records for one log: (seq, block index) after checking that
/// each payload is exactly the block it claims to be.
pub fn received(store: &Path, id: u64, first_block: u64) -> Vec<u64> {
    let recs = SinkStore::read_all(store).unwrap();
    let mut seqs = Vec::new();
    for r in recs.iter().filter(|r| r.id == id) {
        let k = first_block + r.seq - 1;
        let (c, t, f, s) = block(k);
        assert_eq!(
            decode_block(&r.payload).unwrap(),
            decode_block(&encode_block(&c, t, f, &s)).unwrap(),
            "seq {} carries the wrong block",
            r.seq
        );
        seqs.push(r.seq);
    }
    seqs
}

pub fn wait_for(what: &str, limit: Duration, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + limit;
    while !ok() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

pub fn assert_exactly(seqs: &[u64], n: u64) {
    let want: Vec<u64> = (1..=n).collect();
    assert_eq!(
        seqs,
        &want[..],
        "the sink must hold 1..={n}, each once, in order"
    );
}
