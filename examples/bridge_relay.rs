//! Stands in for a phone's USB-serial to TCP bridge app, the only way an
//! Android phone without root can hand the Explorer's serial stream to
//! Observer (`tcp://` hardware endpoint). Relays bytes between Observer and
//! the Explorer (or `explorer_sim`) the way such an app can misbehave: each
//! arriving batch held for a random delay and then sent in random-sized pieces,
//! optional periodic stalls (as when Android pauses the app), and an
//! optional connection cut (as when the app is killed and restarted).
//!
//! ```text
//! cargo run --release --example bridge_relay -- [--listen 127.0.0.1:30200]
//!     [--upstream 127.0.0.1:30100] [--seed 1] [--max-chunk 64]
//!     [--max-delay-ms 40] [--stall-every-s 0] [--stall-ms 0]
//!     [--once-stall-at-s 0] [--once-stall-ms 0] [--once-stall-mid]
//!     [--cut-at-s 0] [--cut-for-s 0]
//! ```
//!
//! `--once-stall-mid` makes the one-off pause fall inside a batch: half of
//! the next batch is sent, then the pause, then the rest.
//!
//! ```text
//! ```
//!
//! Byte order is always preserved; nothing is dropped except what is in
//! flight when a cut closes the sockets. During a cut the listening socket
//! is closed too, so reconnect attempts are refused until it ends.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

struct Opts {
    listen: String,
    upstream: String,
    seed: u64,
    max_chunk: usize,
    max_delay_ms: u64,
    stall_every_s: u64,
    stall_ms: u64,
    once_stall_at_s: u64,
    once_stall_ms: u64,
    once_stall_mid: bool,
    cut_at_s: u64,
    cut_for_s: u64,
}

fn parse() -> Opts {
    let mut o = Opts {
        listen: "127.0.0.1:30200".into(),
        upstream: "127.0.0.1:30100".into(),
        seed: 1,
        max_chunk: 64,
        max_delay_ms: 40,
        stall_every_s: 0,
        stall_ms: 0,
        once_stall_at_s: 0,
        once_stall_ms: 0,
        once_stall_mid: false,
        cut_at_s: 0,
        cut_for_s: 0,
    };
    let mut args = std::env::args().skip(1);
    while let Some(k) = args.next() {
        if k == "--once-stall-mid" {
            o.once_stall_mid = true;
            continue;
        }
        let v = args.next().unwrap_or_else(|| usage());
        let n = || v.parse::<u64>().unwrap_or_else(|_| usage());
        match k.as_str() {
            "--listen" => o.listen = v.clone(),
            "--upstream" => o.upstream = v.clone(),
            "--seed" => o.seed = n(),
            "--max-chunk" => o.max_chunk = n().max(1) as usize,
            "--max-delay-ms" => o.max_delay_ms = n(),
            "--stall-every-s" => o.stall_every_s = n(),
            "--stall-ms" => o.stall_ms = n(),
            "--once-stall-at-s" => o.once_stall_at_s = n(),
            "--once-stall-ms" => o.once_stall_ms = n(),
            "--cut-at-s" => o.cut_at_s = n(),
            "--cut-for-s" => o.cut_for_s = n(),
            _ => usage(),
        }
    }
    o
}

fn usage() -> ! {
    eprintln!(
        "usage: bridge_relay [--listen A] [--upstream A] [--seed N] [--max-chunk B] \
         [--max-delay-ms MS] [--stall-every-s S] [--stall-ms MS] [--once-stall-at-s S] [--once-stall-ms MS] [--once-stall-mid] [--cut-at-s S] [--cut-for-s S]"
    );
    std::process::exit(2)
}

/// xorshift64*: deterministic for a given seed.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next() % n
        }
    }
}

#[derive(Default)]
struct Stats {
    bytes: AtomicU64,
    chunks: AtomicU64,
    stalls: AtomicU64,
    sessions: AtomicU64,
}

/// Relays upstream (device) to downstream (Observer) with the faults.
/// Returns when either side closes or `deadline` passes.
fn relay_down(
    mut up: TcpStream,
    mut down: TcpStream,
    o: &Opts,
    rng: &mut Rng,
    start: Instant,
    deadline: Option<Instant>,
    st: &Stats,
) {
    let mut buf = [0u8; 4096];
    let mut next_stall = (o.stall_every_s > 0 && o.stall_ms > 0)
        .then(|| Instant::now() + Duration::from_secs(o.stall_every_s));
    let mut once = (o.once_stall_at_s > 0 && o.once_stall_ms > 0)
        .then(|| start + Duration::from_secs(o.once_stall_at_s))
        .filter(|t| *t > Instant::now());
    up.set_read_timeout(Some(Duration::from_millis(200))).ok();
    loop {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            eprintln!(
                "bridge_relay: cut at {:.1} s",
                start.elapsed().as_secs_f64()
            );
            return;
        }
        if let Some(t) = next_stall {
            if Instant::now() >= t {
                thread::sleep(Duration::from_millis(o.stall_ms));
                st.stalls.fetch_add(1, Ordering::Relaxed);
                next_stall = Some(Instant::now() + Duration::from_secs(o.stall_every_s));
            }
        }
        if !o.once_stall_mid && once.is_some_and(|t| Instant::now() >= t) {
            once = None;
            eprintln!(
                "bridge_relay: one-off stall of {} ms at {:.1} s",
                o.once_stall_ms,
                start.elapsed().as_secs_f64()
            );
            thread::sleep(Duration::from_millis(o.once_stall_ms));
        }
        let n = match up.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => n,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue
            }
            Err(_) => return,
        };
        // Latency once per arriving batch, then the batch in random pieces
        // back to back: jitter without capping throughput, as a USB bridge
        // (far faster than the station's ~1.4 KB/s) behaves.
        thread::sleep(Duration::from_millis(rng.below(o.max_delay_ms + 1)));
        let mut off = 0;
        let mut split_at = None;
        if o.once_stall_mid && n >= 2 && once.is_some_and(|t| Instant::now() >= t) {
            once = None;
            split_at = Some(n / 2);
        }
        while off < n {
            if split_at == Some(off) {
                eprintln!(
                    "bridge_relay: one-off stall of {} ms inside a {n}-byte batch, after byte {off}, at {:.1} s",
                    o.once_stall_ms,
                    start.elapsed().as_secs_f64()
                );
                thread::sleep(Duration::from_millis(o.once_stall_ms));
                split_at = None;
            }
            let mut len = (1 + rng.below(o.max_chunk as u64) as usize).min(n - off);
            if let Some(cut) = split_at {
                if off < cut {
                    len = len.min(cut - off);
                }
            }
            if down.write_all(&buf[off..off + len]).is_err() {
                return;
            }
            off += len;
            st.chunks.fetch_add(1, Ordering::Relaxed);
        }
        st.bytes.fetch_add(n as u64, Ordering::Relaxed);
    }
}

fn main() {
    let o = parse();
    let start = Instant::now();
    let st = Arc::new(Stats::default());
    let mut rng = Rng(o.seed | 1);
    let mut cut_pending = o.cut_at_s > 0;
    {
        let st = Arc::clone(&st);
        thread::spawn(move || loop {
            thread::sleep(Duration::from_secs(10));
            eprintln!(
                "bridge_relay: {:.0} s sessions={} bytes={} chunks={} stalls={}",
                start.elapsed().as_secs_f64(),
                st.sessions.load(Ordering::Relaxed),
                st.bytes.load(Ordering::Relaxed),
                st.chunks.load(Ordering::Relaxed),
                st.stalls.load(Ordering::Relaxed)
            );
        });
    }
    loop {
        let listener = TcpListener::bind(&o.listen).unwrap_or_else(|e| {
            eprintln!("bridge_relay: bind {}: {e}", o.listen);
            std::process::exit(1)
        });
        eprintln!("bridge_relay: listening on {} -> {}", o.listen, o.upstream);
        let (down, peer) = match listener.accept() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("bridge_relay: accept: {e}");
                continue;
            }
        };
        drop(listener); // one client at a time, as a bridge app serves one
        let up = match TcpStream::connect(&o.upstream) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("bridge_relay: upstream {}: {e}", o.upstream);
                thread::sleep(Duration::from_secs(1));
                continue;
            }
        };
        st.sessions.fetch_add(1, Ordering::Relaxed);
        eprintln!("bridge_relay: session from {peer}");
        down.set_nodelay(true).ok();
        // Observer to device: plain copy.
        let (mut d2, mut u2) = (down.try_clone().unwrap(), up.try_clone().unwrap());
        let back = thread::spawn(move || {
            let _ = std::io::copy(&mut d2, &mut u2);
        });
        let deadline = cut_pending.then(|| start + Duration::from_secs(o.cut_at_s));
        relay_down(
            up.try_clone().unwrap(),
            down.try_clone().unwrap(),
            &o,
            &mut rng,
            start,
            deadline,
            &st,
        );
        let _ = down.shutdown(Shutdown::Both);
        let _ = up.shutdown(Shutdown::Both);
        let _ = back.join();
        if cut_pending && Instant::now() >= start + Duration::from_secs(o.cut_at_s) {
            cut_pending = false;
            eprintln!("bridge_relay: refusing connections for {} s", o.cut_for_s);
            thread::sleep(Duration::from_secs(o.cut_for_s));
        }
    }
}
