//! Store and forward: every block the daemon receives is appended to the
//! write-ahead log ([`crate::wal`]) and delivered to a remote sink over TCP,
//! which acknowledges what it has made durable. Only acknowledged records are
//! released, so a link outage, a sink restart or a daemon restart delays
//! data but loses none, as long as the backlog fits the log. When it does
//! not, the oldest records are evicted and counted, and the sink sees the
//! jump in sequence numbers.
//!
//! Delivery is at least once on the wire and exactly once at the sink: a
//! record is identified by (log id, sequence number), and the sink drops
//! anything it already has.
//!
//! # Wire protocol (all integers little endian)
//!
//! ```text
//! client -> sink  hello   "WUH1" id:u64 head:u64      once per connection
//! sink -> client  have    "WUS1" seq:u64              last seq held for id, 0 = none
//! client -> sink  data    seq:u64 len:u32 payload      seq 0 with len 0 is a heartbeat
//! sink -> client  ack     seq:u64                      cumulative, after the sink's fsync
//! ```
//!
//! Only records already durable in the log are sent: a record the daemon
//! could still lose in a power cut is never acknowledged by the sink under a
//! sequence number that recovery might later give to different data.

use std::io::{self, Read, Write};

/// Format version of an encoded block.
pub const BLOCK_VERSION: u8 = 1;
/// Largest data frame accepted on the wire.
pub const MAX_FRAME: usize = 1 << 20;
/// Distinct greetings, so neither side mistakes a peer of its own kind.
const HELLO: [u8; 4] = *b"WUH1";
const HAVE: [u8; 4] = *b"WUS1";

/// One channel packet as stored in the log and delivered to the sink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockRecord {
    /// SEED channel code.
    pub channel: String,
    /// UTC time of the first sample, Unix ms.
    pub t0_ms: i64,
    /// Sample rate in SPS.
    pub fs: u32,
    /// Raw counts.
    pub samples: Vec<i32>,
}

/// Encodes a block: version, code length, code, t0 (i64), rate (u32),
/// sample count (u16), samples (i32), little endian.
pub fn encode_block(channel: &str, t0_ms: i64, fs: u32, samples: &[i32]) -> Vec<u8> {
    let code = &channel.as_bytes()[..channel.len().min(255)];
    let n = samples.len().min(usize::from(u16::MAX));
    let mut b = Vec::with_capacity(2 + code.len() + 14 + 4 * n);
    b.push(BLOCK_VERSION);
    b.push(code.len() as u8);
    b.extend_from_slice(code);
    b.extend_from_slice(&t0_ms.to_le_bytes());
    b.extend_from_slice(&fs.to_le_bytes());
    b.extend_from_slice(&(n as u16).to_le_bytes());
    for s in &samples[..n] {
        b.extend_from_slice(&s.to_le_bytes());
    }
    b
}

/// Decodes [`encode_block`]'s output; any other length or version is an error.
pub fn decode_block(b: &[u8]) -> Result<BlockRecord, String> {
    let bad = |what: &str| Err(format!("block record: {what}"));
    if b.len() < 2 {
        return bad("truncated");
    }
    if b[0] != BLOCK_VERSION {
        return bad("unknown version");
    }
    let k = usize::from(b[1]);
    let fixed = 2 + k + 14;
    if b.len() < fixed {
        return bad("truncated");
    }
    let channel = std::str::from_utf8(&b[2..2 + k])
        .map_err(|_| "block record: channel is not UTF-8".to_owned())?
        .to_owned();
    let at = 2 + k;
    let t0_ms = i64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    let fs = u32::from_le_bytes(b[at + 8..at + 12].try_into().unwrap());
    let n = usize::from(u16::from_le_bytes(b[at + 12..at + 14].try_into().unwrap()));
    if b.len() != fixed + 4 * n {
        return bad("length does not match the sample count");
    }
    let samples = b[fixed..]
        .chunks_exact(4)
        .map(|c| i32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    Ok(BlockRecord {
        channel,
        t0_ms,
        fs,
        samples,
    })
}

/// Order-sensitive FNV-1a (64-bit) over a record stream, each record
/// length-prefixed: the daemon's digest of what it logged and the checker's
/// of what the sink holds must agree. Detects loss, reordering and damage,
/// not deliberate forgery.
pub fn digest(h: u64, payload: &[u8]) -> u64 {
    let mut h = if h == 0 { 0xcbf2_9ce4_8422_2325 } else { h };
    for &b in (payload.len() as u32).to_le_bytes().iter().chain(payload) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Client greeting: the log's id and its oldest record.
pub fn write_hello(w: &mut impl Write, id: u64, head: u64) -> io::Result<()> {
    let mut b = [0u8; 20];
    b[..4].copy_from_slice(&HELLO);
    b[4..12].copy_from_slice(&id.to_le_bytes());
    b[12..20].copy_from_slice(&head.to_le_bytes());
    w.write_all(&b)
}

/// Reads [`write_hello`]: `(id, head)`.
pub fn read_hello(r: &mut impl Read) -> io::Result<(u64, u64)> {
    let mut b = [0u8; 20];
    r.read_exact(&mut b)?;
    if b[..4] != HELLO {
        return Err(invalid("not an uplink client"));
    }
    Ok((
        u64::from_le_bytes(b[4..12].try_into().unwrap()),
        u64::from_le_bytes(b[12..20].try_into().unwrap()),
    ))
}

/// Sink reply: the last sequence number it holds for the client's log.
pub fn write_have(w: &mut impl Write, have: u64) -> io::Result<()> {
    let mut b = [0u8; 12];
    b[..4].copy_from_slice(&HAVE);
    b[4..].copy_from_slice(&have.to_le_bytes());
    w.write_all(&b)
}

/// Reads [`write_have`].
pub fn read_have(r: &mut impl Read) -> io::Result<u64> {
    let mut b = [0u8; 12];
    r.read_exact(&mut b)?;
    if b[..4] != HAVE {
        return Err(invalid("not an uplink sink"));
    }
    Ok(u64::from_le_bytes(b[4..].try_into().unwrap()))
}

/// Appends a data frame to `out`.
pub fn put_frame(out: &mut Vec<u8>, seq: u64, payload: &[u8]) {
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
}

/// Reads one data frame: `(seq, payload)`. A heartbeat is `(0, [])`.
pub fn read_frame(r: &mut impl Read) -> io::Result<(u64, Vec<u8>)> {
    let mut h = [0u8; 12];
    r.read_exact(&mut h)?;
    let seq = u64::from_le_bytes(h[..8].try_into().unwrap());
    let len = u32::from_le_bytes(h[8..].try_into().unwrap()) as usize;
    if len > MAX_FRAME || (seq == 0 && len != 0) {
        return Err(invalid("bad frame header"));
    }
    let mut p = vec![0u8; len];
    r.read_exact(&mut p)?;
    Ok((seq, p))
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_owned())
}

pub use sink::{serve, SinkRecord, SinkStore};
#[cfg(unix)]
pub use spool::{Spool, SpoolConfig, SpoolStats, SpoolTx};

mod sink {
    use super::*;
    use crate::wal::crc32c;
    use std::collections::BTreeMap;
    use std::fs::{File, OpenOptions};
    use std::io::{BufReader, Seek, SeekFrom};
    use std::net::{TcpListener, TcpStream};
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    const REC_MAGIC: [u8; 4] = *b"SNK1";
    /// magic, payload length, log id, seq; then the payload and a CRC-32C
    /// over everything before it.
    const REC_HEADER: usize = 24;

    /// One record held by the sink.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct SinkRecord {
        /// The sending log's id.
        pub id: u64,
        /// Its sequence number in that log.
        pub seq: u64,
        /// The record as the log holds it.
        pub payload: Vec<u8>,
    }

    /// The sink's append-only store. Each record is written and fsynced
    /// before it is acknowledged; a torn tail left by a crash is cut off
    /// when the store is opened.
    #[derive(Debug)]
    pub struct SinkStore {
        f: File,
        have: BTreeMap<u64, u64>,
        owner: BTreeMap<u64, u64>,
        /// Records accepted.
        pub stored: u64,
        /// Records received again and dropped.
        pub duplicates: u64,
        /// Bytes cut off the end when the store was opened.
        pub truncated: u64,
    }

    impl SinkStore {
        /// Opens (or creates) the store at `path` and recovers its index.
        pub fn open(path: &Path) -> io::Result<Self> {
            let mut f = OpenOptions::new()
                .read(true)
                .append(true)
                .create(true)
                .open(path)?;
            let mut have = BTreeMap::new();
            let len = f.metadata()?.len();
            let mut good = 0u64;
            let mut stored = 0;
            {
                f.seek(SeekFrom::Start(0))?;
                let mut r = BufReader::new(&f);
                while let Some(rec) = next_record(&mut r)? {
                    good += (REC_HEADER + rec.payload.len() + 4) as u64;
                    let e = have.entry(rec.id).or_insert(0);
                    *e = (*e).max(rec.seq);
                    stored += 1;
                }
            }
            if good < len {
                f.set_len(good)?;
                f.sync_all()?;
            }
            Ok(SinkStore {
                f,
                have,
                owner: BTreeMap::new(),
                stored,
                duplicates: 0,
                truncated: len - good,
            })
        }

        /// Last sequence number held for log `id`, 0 if none.
        pub fn have(&self, id: u64) -> u64 {
            self.have.get(&id).copied().unwrap_or(0)
        }

        /// Makes the caller the only session that may store records for
        /// `id`; returns its token and the last sequence number held. A
        /// session left over from a dropped link can no longer commit, so
        /// frames still in its socket cannot land after the new session's.
        pub fn claim(&mut self, id: u64) -> (u64, u64) {
            let t = self.owner.entry(id).or_insert(0);
            *t += 1;
            (*t, self.have(id))
        }

        /// Writes the new records of a batch and makes them durable; returns
        /// the last sequence number now held for `id`. Fails if another
        /// session has claimed `id` since `token` was issued.
        pub fn commit(&mut self, id: u64, token: u64, batch: &[(u64, Vec<u8>)]) -> io::Result<u64> {
            if self.owner.get(&id) != Some(&token) {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "superseded by a newer session",
                ));
            }
            let mut have = self.have(id);
            let mut buf = Vec::new();
            for (seq, p) in batch {
                if *seq <= have {
                    self.duplicates += 1;
                    continue;
                }
                let start = buf.len();
                buf.extend_from_slice(&REC_MAGIC);
                buf.extend_from_slice(&(p.len() as u32).to_le_bytes());
                buf.extend_from_slice(&id.to_le_bytes());
                buf.extend_from_slice(&seq.to_le_bytes());
                buf.extend_from_slice(p);
                let crc = crc32c(&buf[start..]);
                buf.extend_from_slice(&crc.to_le_bytes());
                have = *seq;
                self.stored += 1;
            }
            if !buf.is_empty() {
                self.f.write_all(&buf)?;
                self.f.sync_data()?;
                self.have.insert(id, have);
            }
            Ok(have)
        }

        /// Every intact record in the store at `path`, in arrival order.
        pub fn read_all(path: &Path) -> io::Result<Vec<SinkRecord>> {
            let f = File::open(path)?;
            let mut r = BufReader::new(f);
            let mut out = Vec::new();
            while let Some(rec) = next_record(&mut r)? {
                out.push(rec);
            }
            Ok(out)
        }
    }

    /// The next intact record, or `None` at the end or at a torn record.
    fn next_record(r: &mut impl Read) -> io::Result<Option<SinkRecord>> {
        let mut h = [0u8; REC_HEADER];
        if !fill(r, &mut h)? || h[..4] != REC_MAGIC {
            return Ok(None);
        }
        let len = u32::from_le_bytes(h[4..8].try_into().unwrap()) as usize;
        if len > MAX_FRAME {
            return Ok(None);
        }
        let mut rest = vec![0u8; len + 4];
        if !fill(r, &mut rest)? {
            return Ok(None);
        }
        let mut c = h.to_vec();
        c.extend_from_slice(&rest[..len]);
        let crc = u32::from_le_bytes(rest[len..].try_into().unwrap());
        if crc32c(&c) != crc {
            return Ok(None);
        }
        rest.truncate(len);
        Ok(Some(SinkRecord {
            id: u64::from_le_bytes(h[8..16].try_into().unwrap()),
            seq: u64::from_le_bytes(h[16..24].try_into().unwrap()),
            payload: rest,
        }))
    }

    /// Fills `b` completely; false at a clean or torn end of input.
    fn fill(r: &mut impl Read, b: &mut [u8]) -> io::Result<bool> {
        let mut at = 0;
        while at < b.len() {
            match r.read(&mut b[at..]) {
                Ok(0) => return Ok(false),
                Ok(n) => at += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(true)
    }

    /// Serves uplink clients on `listener` forever, one thread per
    /// connection; `log` receives one line per connection event.
    pub fn serve(
        listener: TcpListener,
        store: Arc<Mutex<SinkStore>>,
        log: Arc<dyn Fn(String) + Send + Sync>,
    ) -> io::Result<()> {
        for conn in listener.incoming() {
            let conn = match conn {
                Ok(c) => c,
                Err(e) => {
                    // E.g. out of file descriptors: back off instead of spinning.
                    log(format!("sink_accept_err error=\"{e}\""));
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
            };
            let store = Arc::clone(&store);
            let log = Arc::clone(&log);
            std::thread::spawn(move || {
                let peer = conn.peer_addr().map(|a| a.to_string()).unwrap_or_default();
                match session(conn, &store, &*log) {
                    Ok(n) => log(format!("sink_close peer={peer} received={n}")),
                    Err(e) => log(format!("sink_drop peer={peer} error=\"{e}\"")),
                }
            });
        }
        Ok(())
    }

    /// Heartbeats arrive every 2 s; a silent client is gone.
    const IDLE: Duration = Duration::from_secs(15);
    /// Records per fsync while the client keeps sending.
    const BATCH: usize = 512;

    fn session(
        conn: TcpStream,
        store: &Mutex<SinkStore>,
        log: &(dyn Fn(String) + Send + Sync),
    ) -> io::Result<u64> {
        conn.set_nodelay(true)?;
        conn.set_read_timeout(Some(IDLE))?;
        let mut out = conn.try_clone()?;
        let mut r = BufReader::with_capacity(256 * 1024, conn);
        let (id, head) = read_hello(&mut r)?;
        let (token, have) = store.lock().unwrap().claim(id);
        write_have(&mut out, have)?;
        log(format!("sink_open id={id:016x} head={head} have={have}"));
        let mut batch: Vec<(u64, Vec<u8>)> = Vec::new();
        let mut received = 0u64;
        loop {
            let frame = match read_frame(&mut r) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    // The client closed between frames: keep what arrived.
                    store.lock().unwrap().commit(id, token, &batch)?;
                    return Ok(received);
                }
                Err(e) => {
                    // Keep what arrived whole; the client resends the rest.
                    store.lock().unwrap().commit(id, token, &batch)?;
                    return Err(e);
                }
            };
            if frame.0 != 0 {
                received += 1;
                batch.push(frame);
            }
            if !batch.is_empty() && (r.buffer().is_empty() || batch.len() >= BATCH) {
                let last = store.lock().unwrap().commit(id, token, &batch)?;
                batch.clear();
                out.write_all(&last.to_le_bytes())?;
            }
        }
    }
}

#[cfg(unix)]
mod spool {
    use super::*;
    use crate::wal::{self, Cursor, Recovery, Wal};
    use std::fs::File;
    use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    /// Where the log lives, how big it is and where it is delivered.
    #[derive(Debug, Clone)]
    pub struct SpoolConfig {
        /// Log file; created if missing.
        pub path: PathBuf,
        /// Log size in bytes (fixed once created).
        pub capacity: u64,
        /// Sink address; without one the log keeps the newest data only.
        pub sink: Option<String>,
        /// Group commit: appended records are fsynced at least this often.
        pub sync_every: Duration,
        /// Blocks queued between the DSP thread and the log writer.
        pub queue: usize,
    }

    /// Delivery counters.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct SpoolStats {
        /// Blocks handed to the spool.
        pub offered: u64,
        /// Blocks that never reached the log: the writer queue was full, or
        /// the log had failed (see `failed`).
        pub queue_full: u64,
        /// Records appended to the log.
        pub appended: u64,
        /// Next sequence number to be appended.
        pub next_seq: u64,
        /// Records before this sequence number are durable.
        pub durable: u64,
        /// The sink has every record up to this sequence number.
        pub acked: u64,
        /// Records evicted unacknowledged because the log was full. Some may
        /// have reached the sink before their acknowledgement did, so this
        /// bounds the loss from above.
        pub evicted: u64,
        /// Data frames sent.
        pub sent: u64,
        /// Frames sent again after a reconnect.
        pub resent: u64,
        /// Connections made to the sink.
        pub connects: u64,
        /// Failed connections and broken links.
        pub link_errors: u64,
        /// Why the log stopped accepting records, if it did.
        pub failed: Option<String>,
        /// [`digest`] of every record appended by this process, in order.
        pub digest: u64,
    }

    impl SpoolStats {
        /// Durable records the sink does not have yet. Exact once the spool
        /// has finished (the final sync has run). While it runs, a log so
        /// small that records are evicted before their first sync can read
        /// low, because "durable" only advances at a sync; check the sink.
        pub fn undelivered(&self) -> u64 {
            self.durable.saturating_sub(self.acked + 1)
        }
    }

    struct State {
        wal: Wal<File>,
        durable: u64,
        failed: Option<String>,
        writer_done: bool,
    }

    #[derive(Default)]
    struct Counters {
        offered: AtomicU64,
        queue_full: AtomicU64,
        appended: AtomicU64,
        digest: AtomicU64,
        sent: AtomicU64,
        resent: AtomicU64,
        connects: AtomicU64,
        link_errors: AtomicU64,
    }

    struct Shared {
        st: Mutex<State>,
        c: Counters,
        abort: AtomicBool,
    }

    type Log = Arc<dyn Fn(String) + Send + Sync>;

    /// Handle the DSP thread offers blocks through; never blocks.
    #[derive(Clone)]
    pub struct SpoolTx {
        tx: SyncSender<Vec<u8>>,
        shared: Arc<Shared>,
    }

    impl SpoolTx {
        /// Queues one block for the log; counts it as lost if the queue is full.
        pub fn offer(&self, channel: &str, t0_ms: i64, fs: u32, samples: &[i32]) {
            let c = &self.shared.c;
            c.offered.fetch_add(1, Ordering::Relaxed);
            match self.tx.try_send(encode_block(channel, t0_ms, fs, samples)) {
                Ok(()) => {}
                Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                    c.queue_full.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    /// The log writer and (with a sink) the uplink, each on its own thread.
    pub struct Spool {
        tx: Option<SyncSender<Vec<u8>>>,
        shared: Arc<Shared>,
        writer: Option<JoinHandle<()>>,
        uplink: Option<JoinHandle<()>>,
    }

    impl Spool {
        /// Opens the log (creating it if missing) and starts the threads.
        /// Returns the spool, what was recovered, and the log id.
        pub fn start(cfg: &SpoolConfig, log: Log) -> io::Result<(Spool, Recovery, u64)> {
            let (mut w, rec) = open_log(&cfg.path, cfg.capacity, &*log)?;
            let largest = encode_block("XXXXXXXX", 0, 0, &[0; crate::pipeline::MAX_SAMPLES]).len();
            if w.max_payload() < largest {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "WAL capacity too small for the largest block",
                ));
            }
            // Everything recovered is made durable before any of it is sent.
            w.sync()?;
            let id = w.id();
            let durable = w.next_seq();
            let shared = Arc::new(Shared {
                st: Mutex::new(State {
                    wal: w,
                    durable,
                    failed: None,
                    writer_done: false,
                }),
                c: Counters::default(),
                abort: AtomicBool::new(false),
            });
            let (tx, rx) = mpsc::sync_channel(cfg.queue.max(1));
            let sh = Arc::clone(&shared);
            let every = cfg.sync_every;
            let wlog = Arc::clone(&log);
            let writer = thread::Builder::new()
                .name("wal-writer".into())
                .spawn(move || writer(&sh, rx, every, &*wlog))?;
            let uplink = match &cfg.sink {
                Some(addr) => {
                    let sh = Arc::clone(&shared);
                    let addr = addr.clone();
                    Some(
                        thread::Builder::new()
                            .name("uplink".into())
                            .spawn(move || uplink(&sh, &addr, &*log))?,
                    )
                }
                None => None,
            };
            Ok((
                Spool {
                    tx: Some(tx),
                    shared,
                    writer: Some(writer),
                    uplink,
                },
                rec,
                id,
            ))
        }

        /// A handle for offering blocks.
        pub fn sender(&self) -> SpoolTx {
            SpoolTx {
                tx: self.tx.clone().expect("spool running"),
                shared: Arc::clone(&self.shared),
            }
        }

        /// Current counters.
        pub fn stats(&self) -> SpoolStats {
            stats(&self.shared)
        }

        /// Stops taking blocks, makes every queued one durable, then gives
        /// the uplink up to `drain` to deliver the backlog, and persists the
        /// acknowledged position. Every [`SpoolTx`] must be dropped first.
        pub fn finish(mut self, drain: Duration) -> SpoolStats {
            drop(self.tx.take());
            if let Some(w) = self.writer.take() {
                let _ = w.join();
            }
            if let Some(u) = self.uplink.take() {
                let end = Instant::now() + drain;
                while !u.is_finished() && Instant::now() < end {
                    thread::sleep(Duration::from_millis(20));
                }
                self.shared.abort.store(true, Ordering::Release);
                let _ = u.join();
            }
            {
                let mut st = self.shared.st.lock().unwrap();
                if st.failed.is_none() {
                    if let Err(e) = st.wal.checkpoint() {
                        st.failed = Some(format!("final checkpoint: {e}"));
                    }
                }
            }
            stats(&self.shared)
        }
    }

    /// Opens the log at `path`, creating it if missing. A file that is not
    /// a complete log of any size (its creation was cut short by a crash, or
    /// its header is damaged) is renamed aside, kept as evidence, and
    /// replaced, so the station keeps recording without anyone on site. A
    /// complete log of another size means the configured size changed: that
    /// is refused, and the file is left exactly as it was.
    fn open_log(
        path: &std::path::Path,
        cap: u64,
        log: &(dyn Fn(String) + Send + Sync),
    ) -> io::Result<(Wal<File>, Recovery)> {
        if !path.exists() {
            return wal::create_file(path, cap);
        }
        let err = match wal::open_file(path, cap) {
            Ok(v) => return Ok(v),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => e,
            Err(e) => return Err(e),
        };
        let f = File::open(path)?;
        let len = f.metadata()?.len();
        if len != cap && wal::is_log(&f, len) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} is a complete {len}-byte log, not {cap} bytes: start with the size it was \
                     created with (--wal-mb {}), or move it aside to start a new one",
                    path.display(),
                    len >> 20
                ),
            ));
        }
        drop(f);
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut aside = path.as_os_str().to_owned();
        aside.push(format!(".broken-{secs}"));
        let aside = std::path::PathBuf::from(aside);
        std::fs::rename(path, &aside)?;
        let dir = match path.parent() {
            Some(d) if !d.as_os_str().is_empty() => d,
            _ => std::path::Path::new("."),
        };
        File::open(dir)?.sync_all()?;
        log(format!(
            "wal_set_aside path={} moved_to={} reason=\"{err}\"",
            path.display(),
            aside.display()
        ));
        wal::create_file(path, cap)
    }

    fn stats(sh: &Shared) -> SpoolStats {
        let st = sh.st.lock().unwrap();
        let g = |a: &AtomicU64| a.load(Ordering::Relaxed);
        SpoolStats {
            offered: g(&sh.c.offered),
            queue_full: g(&sh.c.queue_full),
            appended: g(&sh.c.appended),
            next_seq: st.wal.next_seq(),
            durable: st.durable,
            acked: st.wal.acked().seq - 1,
            evicted: st.wal.dropped(),
            sent: g(&sh.c.sent),
            resent: g(&sh.c.resent),
            connects: g(&sh.c.connects),
            link_errors: g(&sh.c.link_errors),
            failed: st.failed.clone(),
            digest: g(&sh.c.digest),
        }
    }

    /// Appends whatever is queued and fsyncs at least every `every` while
    /// there is something unsynced. A log error stops the log for good
    /// (fail-stop); later blocks are counted as lost.
    fn writer(
        sh: &Shared,
        rx: Receiver<Vec<u8>>,
        every: Duration,
        log: &(dyn Fn(String) + Send + Sync),
    ) {
        let mut dirty = false;
        let mut last_sync = Instant::now();
        let mut batch = Vec::new();
        loop {
            let wait = if dirty {
                every.saturating_sub(last_sync.elapsed())
            } else {
                Duration::from_secs(1)
            };
            let mut closed = false;
            match rx.recv_timeout(wait) {
                Ok(p) => batch.push(p),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => closed = true,
            }
            while batch.len() < 1024 {
                match rx.try_recv() {
                    Ok(p) => batch.push(p),
                    Err(_) => break,
                }
            }
            let mut st = sh.st.lock().unwrap();
            if st.failed.is_some() {
                sh.c.queue_full
                    .fetch_add(batch.len() as u64, Ordering::Relaxed);
                batch.clear();
            }
            for (i, p) in batch.iter().enumerate() {
                match st.wal.append(p) {
                    Ok(_) => {
                        sh.c.appended.fetch_add(1, Ordering::Relaxed);
                        let h = digest(sh.c.digest.load(Ordering::Relaxed), p);
                        sh.c.digest.store(h, Ordering::Relaxed);
                        dirty = true;
                    }
                    Err(e) => {
                        log(format!("wal_failed error=\"append: {e}\""));
                        st.failed = Some(format!("append: {e}"));
                        let lost = (batch.len() - i) as u64;
                        sh.c.queue_full.fetch_add(lost, Ordering::Relaxed);
                        dirty = false;
                        break;
                    }
                }
            }
            batch.clear();
            if dirty && (closed || last_sync.elapsed() >= every) {
                match st.wal.sync() {
                    Ok(()) => st.durable = st.wal.next_seq(),
                    Err(e) => {
                        log(format!("wal_failed error=\"sync: {e}\""));
                        st.failed = Some(format!("sync: {e}"));
                    }
                }
                dirty = false;
                last_sync = Instant::now();
            }
            if closed {
                st.writer_done = true;
                return;
            }
        }
    }

    const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
    const MAX_BACKOFF: Duration = Duration::from_secs(2);

    fn uplink(sh: &Shared, addr: &str, log: &(dyn Fn(String) + Send + Sync)) {
        let mut backoff = Duration::from_millis(100);
        let mut max_sent = 0u64;
        while !sh.abort.load(Ordering::Acquire) {
            if delivered_all(sh) {
                return;
            }
            let r = resolve(addr).and_then(|a| TcpStream::connect_timeout(&a, CONNECT_TIMEOUT));
            match r {
                Ok(s) => {
                    sh.c.connects.fetch_add(1, Ordering::Relaxed);
                    let mut progress = false;
                    match session(sh, s, &mut max_sent, &mut progress, log) {
                        Ok(()) => return,
                        Err(e) => {
                            sh.c.link_errors.fetch_add(1, Ordering::Relaxed);
                            let acked = sh.st.lock().unwrap().wal.acked().seq - 1;
                            log(format!(
                                "uplink_down sink={addr} acked={acked} error=\"{e}\""
                            ));
                        }
                    }
                    if progress {
                        backoff = Duration::from_millis(100);
                    }
                }
                Err(_) => {
                    sh.c.link_errors.fetch_add(1, Ordering::Relaxed);
                }
            }
            let end = Instant::now() + backoff;
            while Instant::now() < end && !sh.abort.load(Ordering::Acquire) {
                if delivered_all(sh) {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
            backoff = (backoff * 2).min(MAX_BACKOFF);
        }
    }

    fn resolve(addr: &str) -> io::Result<SocketAddr> {
        addr.to_socket_addrs()?
            .next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no address"))
    }

    /// The writer has stopped and the sink has every durable record.
    fn delivered_all(sh: &Shared) -> bool {
        let st = sh.st.lock().unwrap();
        st.writer_done && (st.failed.is_some() || st.wal.acked().seq >= st.durable)
    }

    /// Unacknowledged records in flight at most.
    const WINDOW: u64 = 8192;
    /// Bytes read from the log per lock.
    const CHUNK: usize = 256 * 1024;
    /// No acknowledgement for this long with records in flight: link dead.
    const ACK_TIMEOUT: Duration = Duration::from_secs(10);
    const HEARTBEAT: Duration = Duration::from_secs(2);
    const CHECKPOINT_EVERY: Duration = Duration::from_secs(1);

    fn session(
        sh: &Shared,
        s: TcpStream,
        max_sent: &mut u64,
        progress: &mut bool,
        log: &(dyn Fn(String) + Send + Sync),
    ) -> io::Result<()> {
        s.set_nodelay(true)?;
        s.set_write_timeout(Some(ACK_TIMEOUT))?;
        s.set_read_timeout(Some(ACK_TIMEOUT))?;
        let mut s = s;
        let (id, head) = {
            let st = sh.st.lock().unwrap();
            (st.wal.id(), st.wal.head().seq)
        };
        write_hello(&mut s, id, head)?;
        let have = read_have(&mut s)?;
        let mut cur: Cursor;
        {
            let mut st = sh.st.lock().unwrap();
            if have >= st.durable {
                return Err(invalid("sink claims records this log has not made durable"));
            }
            if have >= st.wal.acked().seq {
                st.wal.ack(have)?;
            }
            cur = st.wal.acked();
            log(format!(
                "uplink_up id={id:016x} sink_have={have} send_from={} durable_to={} sink_missing={}",
                cur.seq,
                st.durable - 1,
                cur.seq - 1 - have
            ));
        }
        s.set_read_timeout(Some(Duration::from_millis(20)))?;
        let mut sink_acked = cur.seq - 1;
        // Records below this were evicted, not lost in flight: they do not
        // count against the window.
        let mut floor = sink_acked;
        let mut abuf = Vec::with_capacity(64);
        let mut rbuf = [0u8; 4096];
        let mut last_ack_at = Instant::now();
        let mut last_write = Instant::now();
        let mut last_ckpt = Instant::now();
        let mut out = Vec::with_capacity(CHUNK + 8192);
        loop {
            if sh.abort.load(Ordering::Acquire) {
                return Ok(());
            }
            // Send what is durable, up to the window.
            out.clear();
            let mut n = 0u64;
            let done;
            {
                let mut st = sh.st.lock().unwrap();
                if st.failed.is_some() {
                    return Ok(());
                }
                if cur.seq < st.wal.head().seq {
                    // Evicted before delivery; counted by the log.
                    cur = st.wal.head();
                    floor = cur.seq - 1;
                }
                while cur.seq < st.durable
                    && cur.seq - 1 - sink_acked.max(floor) < WINDOW
                    && out.len() < CHUNK
                {
                    let (p, next) = st
                        .wal
                        .read(cur)?
                        .ok_or_else(|| invalid("durable record missing from the log"))?;
                    put_frame(&mut out, cur.seq, &p);
                    if cur.seq <= *max_sent {
                        sh.c.resent.fetch_add(1, Ordering::Relaxed);
                    }
                    *max_sent = (*max_sent).max(cur.seq);
                    cur = next;
                    n += 1;
                }
                done =
                    st.writer_done && cur.seq >= st.durable && sink_acked.max(floor) + 1 >= cur.seq;
                if done {
                    st.wal.checkpoint()?;
                }
            }
            if done {
                return Ok(());
            }
            if n > 0 {
                s.write_all(&out)?;
                sh.c.sent.fetch_add(n, Ordering::Relaxed);
                last_write = Instant::now();
            } else if last_write.elapsed() >= HEARTBEAT {
                let mut hb = Vec::with_capacity(12);
                put_frame(&mut hb, 0, &[]);
                s.write_all(&hb)?;
                last_write = Instant::now();
            }
            // Take acknowledgements.
            match s.read(&mut rbuf) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "sink closed the link",
                    ))
                }
                Ok(k) => abuf.extend_from_slice(&rbuf[..k]),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e),
            }
            let whole = abuf.len() / 8 * 8;
            if whole > 0 {
                let mut newest = sink_acked;
                for c in abuf[..whole].chunks_exact(8) {
                    let a = u64::from_le_bytes(c.try_into().unwrap());
                    if a < newest || a >= cur.seq {
                        return Err(invalid(
                            "acknowledgement out of order or beyond what was sent",
                        ));
                    }
                    newest = a;
                }
                abuf.drain(..whole);
                if newest > sink_acked {
                    sink_acked = newest;
                    *progress = true;
                    last_ack_at = Instant::now();
                    let mut st = sh.st.lock().unwrap();
                    if sink_acked >= st.wal.acked().seq {
                        st.wal.ack(sink_acked)?;
                    }
                    if last_ckpt.elapsed() >= CHECKPOINT_EVERY {
                        st.wal.checkpoint()?;
                        last_ckpt = Instant::now();
                    }
                }
            }
            if cur.seq - 1 > sink_acked.max(floor) {
                if last_ack_at.elapsed() >= ACK_TIMEOUT {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "no acknowledgement",
                    ));
                }
            } else {
                last_ack_at = Instant::now();
            }
        }
    }
}
