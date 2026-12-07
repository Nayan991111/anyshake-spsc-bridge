//! Crash-consistent circular write-ahead log (milestone M2).
//!
//! The log is one pre-allocated file of fixed capacity: a 4 KiB header with
//! two checkpoint slots, then a circular data region of records. Records are
//! written with positional writes and made durable by `sync`, which on Apple
//! platforms is `fcntl(F_FULLFSYNC)` in the standard library (a plain `fsync`
//! there does not reach the platter or flash). Positional writes are used
//! instead of `mmap`: the crash guarantees are the same, no `unsafe` is
//! needed, a full disk is an I/O error rather than `SIGBUS`, and write order
//! is under the program's control.
//!
//! # Format (all integers little-endian)
//!
//! Identity (16 bytes at offset 128, written once at creation): magic
//! `WLID`, a random 64-bit log id, CRC-32C.
//!
//! Checkpoint slot (64 bytes, at offset 0 or 64): magic `WCKP`, version,
//! capacity, epoch, head offset, head sequence number, generation, floor
//! (generation and sequence number, below), CRC-32C.
//! The slot written is `epoch % 2`; recovery takes the valid slot with the
//! larger epoch, so a torn checkpoint write leaves the previous one in force.
//!
//! Record (24-byte header, payload, zero padding to 8 bytes): magic `WAL1`,
//! payload length, sequence number, generation, CRC-32C of the header fields
//! before it and the payload. A wrap marker (magic `WALW`, length 0) at the
//! end of the region sends readers back to its start; so does a gap shorter
//! than a header.
//!
//! # Recovery
//!
//! Every open of the log is a new *generation*, stamped on everything it
//! writes. Before writing anything, the open persists a *floor*: the sequence
//! number its recovery ended at and its generation. Everything from that
//! sequence number on is written by this generation or a later one.
//!
//! From the checkpoint's head, a record is accepted only if its magic and CRC
//! are valid, its sequence number is exactly the next one and its generation
//! meets the floor (so do wrap markers). The scan stops at the first record that fails, so what is recovered is
//! always a prefix of what was appended. A torn write ends the log. Bytes
//! from an earlier lap of the circle have a lower sequence number. Bytes left
//! from before an earlier crash fail the floor, even where a later write
//! re-links them: for instance a wrap marker spanning two sectors, half new
//! and half old, that reassembles into a valid older marker.
//!
//! # Space
//!
//! Space is reclaimed only up to the last *durable* checkpoint: acknowledged
//! records stay intact until a checkpoint naming a later head has been
//! synced, because recovery starts from that checkpoint. When the log is full
//! the oldest records are evicted, the eviction is checkpointed and synced
//! before their bytes are reused, and the loss is counted. Eviction frees an
//! eighth of the data region beyond the record being placed, so a log that
//! stays full pays for one synced checkpoint per eighth of its size written,
//! not one per record: on macOS a sync is a full device flush.

use std::io;

/// Size of the header that holds the two checkpoint slots.
pub const HEADER_LEN: u64 = 4096;
const SLOT_LEN: usize = 64;
const CKPT_MAGIC: u32 = u32::from_le_bytes(*b"WCKP");
const REC_MAGIC: u32 = u32::from_le_bytes(*b"WAL1");
const WRAP_MAGIC: u32 = u32::from_le_bytes(*b"WALW");
const VERSION: u32 = 1;
/// Size of a record header.
pub const RECORD_HEADER: u64 = 24;

/// CRC-32C (Castagnoli), reflected, as in iSCSI and ext4.
pub fn crc32c(data: &[u8]) -> u32 {
    crc32c_update(!0, data) ^ !0
}

const fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0x82F6_3B78
            } else {
                c >> 1
            };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static CRC_TABLE: [u32; 256] = crc_table();

fn crc32c_update(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        crc = CRC_TABLE[((crc ^ u32::from(b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

/// Byte storage under the log: a file in production, a simulated disk in the
/// crash tests.
pub trait Storage {
    /// Fills `buf` from `off`.
    fn read_at(&self, buf: &mut [u8], off: u64) -> io::Result<()>;
    /// Writes all of `buf` at `off`.
    fn write_at(&mut self, buf: &[u8], off: u64) -> io::Result<()>;
    /// Makes every completed write durable.
    fn sync(&mut self) -> io::Result<()>;
}

#[cfg(unix)]
impl Storage for std::fs::File {
    fn read_at(&self, buf: &mut [u8], off: u64) -> io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(self, buf, off)
    }
    fn write_at(&mut self, buf: &[u8], off: u64) -> io::Result<()> {
        std::os::unix::fs::FileExt::write_all_at(self, buf, off)
    }
    fn sync(&mut self) -> io::Result<()> {
        self.sync_data()
    }
}

/// A position in the log: the offset where record `seq` starts (or a wrap
/// marker or end-of-region gap that leads to it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    /// Byte offset in the file.
    pub off: u64,
    /// Sequence number of the record found there.
    pub seq: u64,
}

/// What [`Wal::open`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recovery {
    /// First sequence number in the log (the durable head).
    pub first_seq: u64,
    /// Sequence number the next append gets.
    pub next_seq: u64,
    /// Generation of this open.
    pub generation: u32,
}

#[derive(Clone, Copy, Debug)]
struct Checkpoint {
    epoch: u64,
    head: Cursor,
    generation: u32,
    floor: Floor,
}

/// Every record and marker from `seq` on was written by generation `gen` or
/// a later one: they all follow the tail recovered by the open of `gen`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Floor {
    seq: u64,
    gen: u32,
}

struct Header {
    magic: u32,
    len: u32,
    seq: u64,
    generation: u32,
}

fn pad8(n: u64) -> u64 {
    (n + 7) & !7
}

/// True if `s` holds the header of a complete log of `capacity` bytes: a
/// valid identity and at least one valid checkpoint. Reads only; a log is
/// written as soon as it is opened, so this is how to classify a file
/// without changing it.
pub fn is_log<S: Storage>(s: &S, capacity: u64) -> bool {
    if Wal::<S>::check_capacity(capacity).is_err() {
        return false;
    }
    let mut idb = [0u8; 16];
    if s.read_at(&mut idb, ID_OFF).is_err() || parse_identity(&idb).is_none() {
        return false;
    }
    (0..2).any(|slot| {
        let mut b = [0u8; SLOT_LEN];
        s.read_at(&mut b, (slot * SLOT_LEN) as u64).is_ok()
            && parse_checkpoint(&b, capacity).is_some()
    })
}

/// Offset of the identity block, after the two checkpoint slots.
const ID_OFF: u64 = 2 * SLOT_LEN as u64;
const ID_MAGIC: u32 = u32::from_le_bytes(*b"WLID");

fn identity_block(id: u64) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[0..4].copy_from_slice(&ID_MAGIC.to_le_bytes());
    b[4..12].copy_from_slice(&id.to_le_bytes());
    let crc = crc32c(&b[..12]);
    b[12..16].copy_from_slice(&crc.to_le_bytes());
    b
}

fn parse_identity(b: &[u8; 16]) -> Option<u64> {
    let magic = u32::from_le_bytes(b[0..4].try_into().unwrap());
    let crc = u32::from_le_bytes(b[12..16].try_into().unwrap());
    (magic == ID_MAGIC && crc32c(&b[..12]) == crc)
        .then(|| u64::from_le_bytes(b[4..12].try_into().unwrap()))
}

/// A fresh log identity: SipHash with the keys of a new std `RandomState`,
/// whose seed std documents as a best-effort draw from a secure source of
/// randomness provided by the host, over a per-process counter, the clock
/// and the process id. The counter keeps every call in a process distinct
/// whatever the seed; the seed separates processes and machines. The
/// clock's resolution plays no part (macOS gives whole microseconds).
fn fresh_id() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static CALLS: AtomicU64 = AtomicU64::new(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(CALLS.fetch_add(1, Ordering::Relaxed));
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    h.write_u32(std::process::id());
    h.finish()
}

/// Largest record, header and padding included: a quarter of the data
/// region, rounded down to 8 bytes.
fn max_record(cap: u64) -> u64 {
    ((cap - HEADER_LEN) / 4) & !7
}

/// Extra space eviction frees beyond the record being placed. With the
/// largest record a quarter of the data region, both fit in an empty log.
fn evict_slab(cap: u64) -> u64 {
    ((cap - HEADER_LEN) / 8) & !7
}

/// The write-ahead log.
pub struct Wal<S: Storage> {
    s: S,
    cap: u64,
    generation: u32,
    epoch: u64,
    /// Oldest record still on disk; space before it is free. Durable.
    head: Cursor,
    /// Oldest record not yet acknowledged by the consumer.
    acked: Cursor,
    /// Where the next record goes.
    tail: Cursor,
    /// Records evicted unacknowledged because the log was full.
    dropped: u64,
    floor: Floor,
    id: u64,
}

impl<S: Storage> std::fmt::Debug for Wal<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wal")
            .field("cap", &self.cap)
            .field("generation", &self.generation)
            .field("head", &self.head)
            .field("acked", &self.acked)
            .field("tail", &self.tail)
            .field("dropped", &self.dropped)
            .finish()
    }
}

impl<S: Storage> Wal<S> {
    /// Largest payload a log of this capacity accepts: a quarter of the data
    /// region, so eviction can always make room.
    pub fn max_payload(&self) -> usize {
        (max_record(self.cap) - RECORD_HEADER) as usize
    }

    fn check_capacity(cap: u64) -> io::Result<()> {
        if cap % 8 != 0 || cap < HEADER_LEN + 4096 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "capacity must be a multiple of 8 and at least 8 KiB",
            ));
        }
        Ok(())
    }

    /// Formats a new, empty log of `capacity` bytes on `s`. Every byte is
    /// zeroed first, which allocates the file's blocks up front (a full disk
    /// shows here, not mid-recording) and leaves nothing from earlier content
    /// that recovery could mistake for a record.
    pub fn create(mut s: S, capacity: u64) -> io::Result<(Self, Recovery)> {
        Self::check_capacity(capacity)?;
        let zeros = vec![0u8; 1 << 20];
        let mut off = 0;
        while off < capacity {
            let n = (capacity - off).min(zeros.len() as u64) as usize;
            s.write_at(&zeros[..n], off)?;
            off += n as u64;
        }
        let id = fresh_id();
        s.write_at(&identity_block(id), ID_OFF)?;
        s.sync()?;
        let head = Cursor {
            off: HEADER_LEN,
            seq: 1,
        };
        let mut w = Wal {
            s,
            cap: capacity,
            generation: 1,
            epoch: 0,
            head,
            acked: head,
            tail: head,
            dropped: 0,
            floor: Floor { seq: 1, gen: 1 },
            id,
        };
        w.write_checkpoint(head)?;
        Ok((w, w_recovery(head, head, 1)))
    }

    /// Opens an existing log of `capacity` bytes and recovers it.
    pub fn open(s: S, capacity: u64) -> io::Result<(Self, Recovery)> {
        Self::check_capacity(capacity)?;
        let mut idb = [0u8; 16];
        s.read_at(&mut idb, ID_OFF)?;
        let id = parse_identity(&idb)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no valid WAL identity"))?;
        let mut best: Option<Checkpoint> = None;
        for slot in 0..2 {
            let mut b = [0u8; SLOT_LEN];
            s.read_at(&mut b, (slot * SLOT_LEN) as u64)?;
            if let Some(c) = parse_checkpoint(&b, capacity) {
                if best.map_or(true, |x| c.epoch > x.epoch) {
                    best = Some(c);
                }
            }
        }
        let c = best
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no valid WAL checkpoint"))?;
        let mut w = Wal {
            s,
            cap: capacity,
            generation: c.generation,
            epoch: c.epoch,
            head: c.head,
            acked: c.head,
            tail: c.head,
            dropped: 0,
            floor: c.floor,
            id,
        };
        // Walk the chain from the head to find the tail.
        let mut cur = c.head;
        // Sequence numbers rise, so the walk ends; a walk longer than one lap
        // would mean the format's invariants are broken, which is reported
        // rather than looped on.
        let mut walked = 0u64;
        while let Some((rec_off, h)) = w.find(cur)? {
            walked += pad8(RECORD_HEADER + u64::from(h.len));
            if walked > capacity - HEADER_LEN {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "WAL recovery walked more than one lap",
                ));
            }
            cur = Cursor {
                off: w.norm(rec_off + pad8(RECORD_HEADER + u64::from(h.len))),
                seq: h.seq + 1,
            };
        }
        w.tail = cur;
        // A new generation, durable before any record carries it.
        w.generation = c
            .generation
            .checked_add(1)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "generation overflow"))?;
        // Everything this open writes follows the recovered tail; anything
        // older found there later is stale. Durable before the first write.
        w.floor = Floor {
            seq: cur.seq,
            gen: w.generation,
        };
        w.write_checkpoint(c.head)?;
        let r = w_recovery(w.head, w.tail, w.generation);
        Ok((w, r))
    }

    fn data_start(&self) -> u64 {
        HEADER_LEN
    }

    /// An offset too close to the end for a header means the start.
    fn norm(&self, off: u64) -> u64 {
        if self.cap - off < RECORD_HEADER {
            self.data_start()
        } else {
            off
        }
    }

    fn read_header(&self, off: u64) -> io::Result<(Header, [u8; RECORD_HEADER as usize])> {
        let mut b = [0u8; RECORD_HEADER as usize];
        self.s.read_at(&mut b, off)?;
        let h = Header {
            magic: u32::from_le_bytes(b[0..4].try_into().unwrap()),
            len: u32::from_le_bytes(b[4..8].try_into().unwrap()),
            seq: u64::from_le_bytes(b[8..16].try_into().unwrap()),
            generation: u32::from_le_bytes(b[16..20].try_into().unwrap()),
        };
        Ok((h, b))
    }

    /// Finds record `at.seq` from `at`, following one wrap. Returns its
    /// offset and header, or `None` where the log ends.
    fn find(&self, at: Cursor) -> io::Result<Option<(u64, Header)>> {
        let mut off = at.off;
        for _ in 0..2 {
            if self.cap - off < RECORD_HEADER {
                off = self.data_start();
                continue;
            }
            let (h, raw) = self.read_header(off)?;
            if h.seq != at.seq || (h.seq >= self.floor.seq && h.generation < self.floor.gen) {
                return Ok(None);
            }
            let stored = u32::from_le_bytes(raw[20..24].try_into().unwrap());
            if h.magic == WRAP_MAGIC && h.len == 0 {
                // Not needed for correctness (a marker carries no data and
                // the record after it is checked in full), but cheap.
                if crc32c(&raw[..20]) != stored {
                    return Ok(None);
                }
                off = self.data_start();
                continue;
            }
            if h.magic != REC_MAGIC {
                return Ok(None);
            }
            let total = pad8(RECORD_HEADER + u64::from(h.len));
            if total > max_record(self.cap) || off + total > self.cap {
                return Ok(None);
            }
            let mut p = vec![0u8; h.len as usize];
            self.s.read_at(&mut p, off + RECORD_HEADER)?;
            if crc32c_update(crc32c_update(!0, &raw[..20]), &p) ^ !0 != stored {
                return Ok(None);
            }
            return Ok(Some((off, h)));
        }
        Ok(None)
    }

    /// Reads the record at `at`, returning its payload and the cursor of the
    /// next one, or `None` at the tail.
    pub fn read(&self, at: Cursor) -> io::Result<Option<(Vec<u8>, Cursor)>> {
        if at.seq >= self.tail.seq || at.seq < self.head.seq {
            return Ok(None);
        }
        let Some((off, h)) = self.find(at)? else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("record {} missing inside the live log", at.seq),
            ));
        };
        let mut p = vec![0u8; h.len as usize];
        self.s.read_at(&mut p, off + RECORD_HEADER)?;
        let next = Cursor {
            off: self.norm(off + pad8(RECORD_HEADER + u64::from(h.len))),
            seq: h.seq + 1,
        };
        Ok(Some((p, next)))
    }

    /// This log's identity: random, fixed when the log is created, so a
    /// receiver can tell a recreated log from the one it was following.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Oldest record kept: the durable head recovery starts from.
    pub fn head(&self) -> Cursor {
        self.head
    }

    /// Oldest record not yet acknowledged.
    pub fn acked(&self) -> Cursor {
        self.acked
    }

    /// Next sequence number to be appended.
    pub fn next_seq(&self) -> u64 {
        self.tail.seq
    }

    /// Records evicted before acknowledgement because the log was full.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Where free space for `need` bytes starts, and whether it wraps, given
    /// the durable head; `None` if there is not enough.
    fn place(&self, need: u64) -> Option<(u64, bool)> {
        let (s, e) = (self.data_start(), self.cap);
        let empty = self.head.seq == self.tail.seq;
        let (h, t) = (self.head.off, self.tail.off);
        // Region of the tail: where it would write without wrapping.
        let t = if e - t < RECORD_HEADER { s } else { t };
        if empty || t > h {
            if t + need <= e {
                return Some((t, false));
            }
            if s + need <= if empty { e } else { h } {
                return Some((t, true));
            }
            None
        } else if t < h && t + need <= h {
            Some((t, false))
        } else {
            None
        }
    }

    /// Appends one record; returns its sequence number. The record survives a
    /// process crash at once and a power cut after the next [`Wal::sync`].
    pub fn append(&mut self, payload: &[u8]) -> io::Result<u64> {
        if payload.len() > self.max_payload() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "payload larger than a quarter of the log",
            ));
        }
        let need = pad8(RECORD_HEADER + payload.len() as u64);
        if self.place(need).is_none() && self.acked != self.head {
            self.checkpoint()?;
        }
        if self.place(need).is_none() {
            let room = need + evict_slab(self.cap);
            while self.place(room).is_none() && self.head.seq != self.tail.seq {
                self.evict_oldest()?;
            }
            self.s.sync()?;
            self.write_checkpoint(self.head)?;
        }
        let (mut off, wraps) = self.place(need).expect("made room");
        if wraps {
            if self.cap - off >= RECORD_HEADER {
                let mut m = [0u8; RECORD_HEADER as usize];
                fill_header(&mut m, WRAP_MAGIC, 0, self.tail.seq, self.generation);
                let crc = crc32c(&m[..20]);
                m[20..24].copy_from_slice(&crc.to_le_bytes());
                self.s.write_at(&m, off)?;
            }
            off = self.data_start();
        }
        let mut b = vec![0u8; need as usize];
        fill_header(
            &mut b,
            REC_MAGIC,
            payload.len() as u32,
            self.tail.seq,
            self.generation,
        );
        b[RECORD_HEADER as usize..RECORD_HEADER as usize + payload.len()].copy_from_slice(payload);
        let crc = crc32c_update(crc32c_update(!0, &b[..20]), payload) ^ !0;
        b[20..24].copy_from_slice(&crc.to_le_bytes());
        self.s.write_at(&b, off)?;
        let seq = self.tail.seq;
        self.tail = Cursor {
            off: self.norm(off + need),
            seq: seq + 1,
        };
        Ok(seq)
    }

    fn evict_oldest(&mut self) -> io::Result<()> {
        let Some((_, next)) = self.read(self.head)? else {
            return Err(io::Error::other("log full with nothing to evict"));
        };
        if self.acked.seq <= self.head.seq {
            self.dropped += 1;
            self.acked = next;
        }
        self.head = next;
        Ok(())
    }

    /// Makes every appended record durable.
    pub fn sync(&mut self) -> io::Result<()> {
        self.s.sync()
    }

    /// Acknowledges every record up to and including `seq`: the consumer has
    /// them. Their space is reclaimed at the next [`Wal::checkpoint`].
    pub fn ack(&mut self, seq: u64) -> io::Result<()> {
        if seq >= self.tail.seq {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "acknowledging a record not yet appended",
            ));
        }
        while self.acked.seq <= seq {
            let (_, next) = self.read(self.acked)?.expect("inside the live log");
            self.acked = next;
        }
        Ok(())
    }

    /// Persists the acknowledged position as the new head (synced), which
    /// frees the space before it.
    pub fn checkpoint(&mut self) -> io::Result<()> {
        // Records must be durable before a checkpoint can point past them.
        self.s.sync()?;
        self.write_checkpoint(self.acked)?;
        self.head = self.acked;
        Ok(())
    }

    fn write_checkpoint(&mut self, head: Cursor) -> io::Result<()> {
        let epoch = self.epoch + 1;
        let mut b = [0u8; SLOT_LEN];
        b[0..4].copy_from_slice(&CKPT_MAGIC.to_le_bytes());
        b[4..8].copy_from_slice(&VERSION.to_le_bytes());
        b[8..16].copy_from_slice(&self.cap.to_le_bytes());
        b[16..24].copy_from_slice(&epoch.to_le_bytes());
        b[24..32].copy_from_slice(&head.off.to_le_bytes());
        b[32..40].copy_from_slice(&head.seq.to_le_bytes());
        b[40..44].copy_from_slice(&self.generation.to_le_bytes());
        b[44..48].copy_from_slice(&self.floor.gen.to_le_bytes());
        b[48..56].copy_from_slice(&self.floor.seq.to_le_bytes());
        let crc = crc32c(&b[..60]);
        b[60..64].copy_from_slice(&crc.to_le_bytes());
        self.s.write_at(&b, (epoch % 2) * SLOT_LEN as u64)?;
        self.s.sync()?;
        self.epoch = epoch;
        Ok(())
    }

    /// Where the next record goes.
    pub fn tail(&self) -> Cursor {
        self.tail
    }

    /// The storage, for tests that inspect or crash it.
    pub fn storage(&self) -> &S {
        &self.s
    }

    /// The storage, for tests that inject faults into it.
    pub fn storage_mut(&mut self) -> &mut S {
        &mut self.s
    }

    /// Gives the storage back.
    pub fn into_storage(self) -> S {
        self.s
    }
}

/// Creates a new log file at `path` (an existing file is an error), formats
/// it and makes it durable: the file's contents, then its directory entry,
/// so a power cut cannot make a log that has accepted records disappear.
#[cfg(unix)]
pub fn create_file(
    path: &std::path::Path,
    capacity: u64,
) -> io::Result<(Wal<std::fs::File>, Recovery)> {
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)?;
    let w = Wal::create(f, capacity)?;
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => std::path::Path::new("."),
    };
    std::fs::File::open(dir)?.sync_all()?;
    Ok(w)
}

/// Opens an existing log file at `path`; its length must be `capacity`.
#[cfg(unix)]
pub fn open_file(
    path: &std::path::Path,
    capacity: u64,
) -> io::Result<(Wal<std::fs::File>, Recovery)> {
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?;
    let len = f.metadata()?.len();
    if len != capacity {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("WAL file is {len} bytes, expected {capacity}"),
        ));
    }
    Wal::open(f, capacity)
}

fn w_recovery(head: Cursor, tail: Cursor, generation: u32) -> Recovery {
    Recovery {
        first_seq: head.seq,
        next_seq: tail.seq,
        generation,
    }
}

fn fill_header(b: &mut [u8], magic: u32, len: u32, seq: u64, generation: u32) {
    b[0..4].copy_from_slice(&magic.to_le_bytes());
    b[4..8].copy_from_slice(&len.to_le_bytes());
    b[8..16].copy_from_slice(&seq.to_le_bytes());
    b[16..20].copy_from_slice(&generation.to_le_bytes());
}

fn parse_checkpoint(b: &[u8; SLOT_LEN], cap: u64) -> Option<Checkpoint> {
    let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    let u64_at = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
    if u32_at(0) != CKPT_MAGIC || u32_at(4) != VERSION || u64_at(8) != cap {
        return None;
    }
    if crc32c(&b[..60]) != u32_at(60) {
        return None;
    }
    let head = Cursor {
        off: u64_at(24),
        seq: u64_at(32),
    };
    if head.off < HEADER_LEN || head.off >= cap || head.seq == 0 {
        return None;
    }
    Some(Checkpoint {
        epoch: u64_at(16),
        head,
        generation: u32_at(40),
        floor: Floor {
            gen: u32_at(44),
            seq: u64_at(48),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An in-memory disk with no failures.
    #[derive(Clone)]
    struct Mem(Vec<u8>);

    impl Storage for Mem {
        fn read_at(&self, buf: &mut [u8], off: u64) -> io::Result<()> {
            buf.copy_from_slice(&self.0[off as usize..off as usize + buf.len()]);
            Ok(())
        }
        fn write_at(&mut self, buf: &[u8], off: u64) -> io::Result<()> {
            self.0[off as usize..off as usize + buf.len()].copy_from_slice(buf);
            Ok(())
        }
        fn sync(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn all(w: &Wal<impl Storage>) -> Vec<Vec<u8>> {
        let (mut c, mut out) = (w.head(), Vec::new());
        while let Some((p, next)) = w.read(c).unwrap() {
            out.push(p);
            c = next;
        }
        out
    }

    #[test]
    fn records_survive_reopen_and_acknowledged_space_is_reused() {
        let cap = 16 * 1024;
        let (mut w, r) = Wal::create(Mem(vec![0; cap as usize]), cap).unwrap();
        assert_eq!((r.first_seq, r.next_seq, r.generation), (1, 1, 1));
        let payload = |i: u64| vec![i as u8; (i % 97) as usize];
        // Several laps of the circle, the consumer keeping up.
        for i in 1..=2000u64 {
            assert_eq!(w.append(&payload(i)).unwrap(), i);
            if i % 10 == 0 {
                w.ack(i - 3).unwrap();
                w.checkpoint().unwrap();
            }
        }
        assert_eq!(w.dropped(), 0);
        let kept = all(&w);
        let (w2, r2) = Wal::open(w.into_storage(), cap).unwrap();
        assert_eq!((r2.first_seq, r2.next_seq, r2.generation), (1998, 2001, 2));
        assert_eq!(all(&w2), kept);
        assert_eq!(kept, (1998..=2000).map(payload).collect::<Vec<_>>());
    }

    #[test]
    fn a_full_log_evicts_the_oldest_and_counts_them() {
        let cap = 8192;
        let (mut w, _) = Wal::create(Mem(vec![0; cap as usize]), cap).unwrap();
        for i in 0..100u64 {
            w.append(&[i as u8; 100]).unwrap();
        }
        // 4096 data bytes hold 32 records of 128 bytes. Each eviction frees
        // room for the record and a 512-byte slab (5 records), so 27 to 32
        // records remain, and every record not kept was counted.
        let kept = 100 - w.dropped();
        assert!((27..=32).contains(&kept), "{kept} kept");
        assert_eq!(w.head().seq, w.dropped() + 1);
        let (w2, r) = Wal::open(w.into_storage(), cap).unwrap();
        assert_eq!((r.first_seq, r.next_seq), (101 - kept, 101));
        let got = all(&w2);
        assert_eq!(got.len() as u64, kept);
        assert!(got
            .iter()
            .zip(101 - kept..)
            .all(|(p, i)| p == &vec![(i - 1) as u8; 100]));
    }

    /// Counts device syncs.
    struct Counting(Mem, u64);

    impl Storage for Counting {
        fn read_at(&self, buf: &mut [u8], off: u64) -> io::Result<()> {
            self.0.read_at(buf, off)
        }
        fn write_at(&mut self, buf: &[u8], off: u64) -> io::Result<()> {
            self.0.write_at(buf, off)
        }
        fn sync(&mut self) -> io::Result<()> {
            self.1 += 1;
            Ok(())
        }
    }

    #[test]
    fn a_log_that_stays_full_syncs_once_per_slab_not_once_per_record() {
        // On macOS each sync is a full device flush of several milliseconds;
        // two per record capped a full log at a few hundred records a second.
        let cap = 64 * 1024;
        let (mut w, _) = Wal::create(Counting(Mem(vec![0; cap as usize]), 0), cap).unwrap();
        let before = w.storage().1;
        let n = 20_000u64;
        for i in 0..n {
            w.append(&[i as u8; 100]).unwrap();
        }
        let syncs = w.storage().1 - before;
        // 61 440 data bytes hold 480 records of 128 bytes; a slab is 7 680
        // bytes, 60 records, so a round of eviction serves at least 60
        // appends and costs two syncs (the data, then the checkpoint).
        let rounds = (n - 480) / 60 + 1;
        assert!(w.dropped() > 0);
        assert!(syncs <= 2 * rounds, "{syncs} syncs for {n} appends");
        // And at least one checkpointed eviction per lap of the log.
        assert!(
            syncs >= 2 * ((n - 480) / 480),
            "{syncs}: eviction must still checkpoint"
        );
    }

    #[test]
    fn create_over_an_old_log_leaves_nothing_to_recover() {
        let cap = 8192;
        let (mut w, _) = Wal::create(Mem(vec![0; cap as usize]), cap).unwrap();
        for i in 0..20u8 {
            w.append(&[i; 40]).unwrap();
        }
        // Same sizes again in a fresh log: without zeroing, the old records
        // 2.. would line up and be accepted after the new record 1.
        let (mut w, _) = Wal::create(w.into_storage(), cap).unwrap();
        w.append(&[0xEE; 40]).unwrap();
        let (w, r) = Wal::open(w.into_storage(), cap).unwrap();
        assert_eq!((r.first_seq, r.next_seq), (1, 2));
        assert_eq!(all(&w), vec![vec![0xEE; 40]]);
    }

    #[test]
    fn the_identity_survives_reopen_changes_on_create_and_is_checked() {
        let cap = 8192;
        let (w, _) = Wal::create(Mem(vec![0; cap as usize]), cap).unwrap();
        let id = w.id();
        let (w, _) = Wal::open(w.into_storage(), cap).unwrap();
        assert_eq!(w.id(), id);
        let (w, _) = Wal::create(w.into_storage(), cap).unwrap();
        assert_ne!(w.id(), id, "a recreated log is a different log");
        // Back to back, far faster than any clock tick: every id distinct.
        let mut seen = std::collections::HashSet::new();
        for _ in 0..10_000 {
            assert!(seen.insert(fresh_id()), "a log id repeated");
        }
        let mut m = w.into_storage();
        m.0[ID_OFF as usize + 5] ^= 1;
        let e = Wal::open(m, cap).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn is_log_reads_the_header_only_and_rejects_torn_or_damaged_ones() {
        let cap = 8192;
        let (mut w, _) = Wal::create(Mem(vec![0; cap as usize]), cap).unwrap();
        w.append(b"x").unwrap();
        w.sync().unwrap();
        let m = w.into_storage();
        assert!(is_log(&m, cap));
        assert!(!is_log(&m, 2 * cap), "the wrong size is not this log");
        assert!(
            !is_log(&Mem(vec![0; cap as usize]), cap),
            "zeros: creation never finished"
        );
        let mut no_id = Mem(m.0.clone());
        no_id.0[ID_OFF as usize] ^= 1;
        assert!(!is_log(&no_id, cap));
        let mut no_ckpt = Mem(m.0.clone());
        no_ckpt.0[..2 * SLOT_LEN].fill(0);
        assert!(!is_log(&no_ckpt, cap));
        // One valid slot is enough: zeroing a slot leaves a log exactly when
        // the other slot is valid.
        for slot in 0..2 {
            let other = 1 - slot;
            let valid = parse_checkpoint(
                m.0[other * SLOT_LEN..(other + 1) * SLOT_LEN]
                    .try_into()
                    .unwrap(),
                cap,
            )
            .is_some();
            let mut z = Mem(m.0.clone());
            z.0[slot * SLOT_LEN..(slot + 1) * SLOT_LEN].fill(0);
            assert_eq!(is_log(&z, cap), valid, "slot {slot} zeroed");
        }
    }

    #[test]
    fn misuse_is_an_error() {
        let cap = 8192;
        let (mut w, _) = Wal::create(Mem(vec![0; cap as usize]), cap).unwrap();
        assert!(w.append(&vec![0; w.max_payload() + 1]).is_err());
        assert!(w.append(&vec![0; w.max_payload()]).is_ok());
        assert!(w.ack(5).is_err(), "acknowledging the future");
        assert!(Wal::create(Mem(vec![0; 4096]), 4096).is_err(), "too small");
        assert!(
            Wal::open(Mem(vec![0; 8192]), 8192).is_err(),
            "no checkpoint"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_real_file_round_trips() {
        let path = std::env::temp_dir().join(format!("wal-test-{}.log", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let cap = 64 * 1024;
        let (mut w, _) = create_file(&path, cap).unwrap();
        assert!(
            create_file(&path, cap).is_err(),
            "an existing log is never overwritten"
        );
        for i in 0..500u32 {
            w.append(&i.to_le_bytes()).unwrap();
        }
        w.sync().unwrap();
        drop(w);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), cap);
        assert!(open_file(&path, cap * 2).is_err(), "capacity mismatch");
        let (w, r) = open_file(&path, cap).unwrap();
        assert_eq!((r.first_seq, r.next_seq), (1, 501));
        let got: Vec<u32> = all(&w)
            .iter()
            .map(|p| u32::from_le_bytes(p[..4].try_into().unwrap()))
            .collect();
        assert_eq!(got, (0..500).collect::<Vec<_>>());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn crc32c_check_value() {
        // The standard check value for CRC-32C (RFC 3720, appendix B.4).
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
        assert_eq!(crc32c(&[0u8; 32]), 0x8A91_36AA);
    }
}
