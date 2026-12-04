//! The receiving end of the daemon's uplink (`--wal F --uplink HOST:PORT`):
//! stores every record durably, acknowledges it, and drops duplicates.
//!
//! ```text
//! cargo run --release --example wal_sink -- --listen 127.0.0.1:18100 --store sink.bin
//! ```
//!
//! Runs until killed. Killing it at any moment loses nothing the daemon
//! still holds: a record is acknowledged only after its fsync, and a torn
//! record at the end of the store is cut off at the next start.

use anyshake_spsc_bridge::uplink::{serve, SinkStore};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

fn main() {
    let mut listen = "127.0.0.1:18100".to_owned();
    let mut store: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let v = args.next().unwrap_or_default();
        match a.as_str() {
            "--listen" => listen = v,
            "--store" => store = Some(PathBuf::from(v)),
            _ => {
                eprintln!("usage: wal_sink [--listen HOST:PORT] --store FILE");
                std::process::exit(2);
            }
        }
    }
    let Some(store) = store else {
        eprintln!("usage: wal_sink [--listen HOST:PORT] --store FILE");
        std::process::exit(2);
    };
    let s = SinkStore::open(&store).unwrap_or_else(|e| {
        eprintln!("wal_sink: {}: {e}", store.display());
        std::process::exit(1)
    });
    println!(
        "sink_start  store={} records={} truncated_bytes={}",
        store.display(),
        s.stored,
        s.truncated
    );
    let l = TcpListener::bind(&listen).unwrap_or_else(|e| {
        eprintln!("wal_sink: cannot listen on {listen}: {e}");
        std::process::exit(1)
    });
    println!("sink_listen addr={listen}");
    let _ = serve(
        l,
        Arc::new(Mutex::new(s)),
        Arc::new(|line| println!("{line}")),
    );
}
