//! AnyShake Observer TCP Forwarder wire protocol.
//!
//! Observer's Forwarder service (default `localhost:30000`) writes one ASCII
//! line per channel per event:
//!
//! ```text
//! $<id>,<net>,<sta>,<loc>,<chan>,<unix_ms>,<sps>,<d0>,<d1>,...,<dn>,*<XX>\r\n
//! ```
//!
//! * `id` is the numeric channel id, `net/sta/loc/chan` the SEED codes
//!   (`loc` may be empty), `unix_ms` the UTC time of the first sample in
//!   milliseconds, `sps` the integer sample rate, `d*` the raw int32 counts.
//! * `XX` is two upper-case hex digits: the XOR of all four bytes of every
//!   sample. XOR is commutative, so the value is independent of byte order.
//! * By default a client receives one event per second. Sending
//!   [`CMD_REALTIME_ON`] switches the connection to one event per device
//!   packet; [`CMD_REALTIME_OFF`] switches back.
//!
//! Observer disconnects a client whose subscription queue overflows, so the
//! socket reader must never wait on downstream processing.
//!
//! Everything here is allocation-free except [`LineFramer::new`].

use core::fmt;
use core::str;

/// Default Forwarder listen port in AnyShake Observer.
pub const DEFAULT_PORT: u16 = 30000;
/// Switches the connection to one event per device packet.
pub const CMD_REALTIME_ON: &[u8] = b"AT+REALTIME=1\r\n";
/// Switches the connection back to one event per second.
pub const CMD_REALTIME_OFF: &[u8] = b"AT+REALTIME=0\r\n";

/// Header fields of one Forwarder line. String fields borrow from the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header<'a> {
    /// Numeric channel id assigned by Observer.
    pub channel_id: u32,
    /// SEED network code.
    pub network: &'a str,
    /// SEED station code.
    pub station: &'a str,
    /// SEED location code (may be empty).
    pub location: &'a str,
    /// SEED channel code, e.g. `EHZ`.
    pub channel: &'a str,
    /// UTC time of the first sample, Unix epoch milliseconds.
    pub timestamp_ms: i64,
    /// Sample rate in samples per second.
    pub sample_rate: u32,
}

/// A successfully parsed line: its header and the number of samples written
/// into the caller's buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet<'a> {
    /// Header fields.
    pub header: Header<'a>,
    /// Number of samples written to the output slice.
    pub len: usize,
    /// Checksum carried on the wire (verified equal to the computed one).
    pub checksum: u8,
}

/// Why a line was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// Line does not start with `$`.
    MissingStart,
    /// No `,*XX` checksum trailer.
    MissingChecksum,
    /// Checksum trailer is not two hex digits.
    BadChecksumDigits,
    /// Fewer than the seven header fields.
    TooFewFields,
    /// A numeric field failed to parse; the value is the 0-based field index.
    BadNumber(usize),
    /// A code field is not valid UTF-8; the value is the field index.
    BadText(usize),
    /// More samples than the output buffer holds.
    TooManySamples {
        /// Capacity of the caller's buffer.
        capacity: usize,
    },
    /// Wire checksum differs from the checksum of the parsed samples.
    ChecksumMismatch {
        /// Checksum on the wire.
        wire: u8,
        /// Checksum computed from the samples.
        computed: u8,
    },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingStart => f.write_str("line does not start with '$'"),
            Self::MissingChecksum => f.write_str("missing ',*XX' checksum trailer"),
            Self::BadChecksumDigits => f.write_str("checksum is not two hex digits"),
            Self::TooFewFields => f.write_str("fewer than 7 header fields"),
            Self::BadNumber(i) => write!(f, "field {i} is not a valid integer"),
            Self::BadText(i) => write!(f, "field {i} is not valid UTF-8"),
            Self::TooManySamples { capacity } => write!(f, "more than {capacity} samples"),
            Self::ChecksumMismatch { wire, computed } => {
                write!(
                    f,
                    "checksum mismatch: wire {wire:02X}, computed {computed:02X}"
                )
            }
        }
    }
}

impl std::error::Error for ParseError {}

/// XOR of the four bytes of one sample.
#[inline]
pub const fn sample_checksum(v: i32) -> u8 {
    let u = v as u32;
    let x = u ^ (u >> 16);
    ((x ^ (x >> 8)) & 0xFF) as u8
}

/// Observer's per-line checksum: XOR over all bytes of all samples.
pub fn checksum(samples: &[i32]) -> u8 {
    samples.iter().fold(0u8, |acc, &v| acc ^ sample_checksum(v))
}

#[inline]
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'F' => Some(b - b'A' + 10),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

/// Parses a signed decimal integer with no surrounding whitespace.
#[inline]
fn parse_i64(s: &[u8]) -> Option<i64> {
    let (neg, digits) = match s.split_first() {
        Some((b'-', rest)) => (true, rest),
        _ => (false, s),
    };
    if digits.is_empty() || digits.len() > 19 {
        return None;
    }
    // Accumulate as a negative number so i64::MIN is representable.
    let mut acc: i64 = 0;
    for &b in digits {
        let d = b.wrapping_sub(b'0');
        if d > 9 {
            return None;
        }
        acc = acc.checked_mul(10)?.checked_sub(i64::from(d))?;
    }
    if neg {
        Some(acc)
    } else {
        acc.checked_neg()
    }
}

/// Parses one Forwarder line (with or without the trailing `\r\n`), writing
/// the samples into `out` and verifying the checksum.
pub fn parse_line<'a>(line: &'a [u8], out: &mut [i32]) -> Result<Packet<'a>, ParseError> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let body = line.strip_prefix(b"$").ok_or(ParseError::MissingStart)?;

    // Trailer: ",*XX" at the very end.
    if body.len() < 4 || &body[body.len() - 4..body.len() - 2] != b",*" {
        return Err(ParseError::MissingChecksum);
    }
    let hi = hex_val(body[body.len() - 2]).ok_or(ParseError::BadChecksumDigits)?;
    let lo = hex_val(body[body.len() - 1]).ok_or(ParseError::BadChecksumDigits)?;
    let wire = (hi << 4) | lo;
    let payload = &body[..body.len() - 4];

    let mut fields = payload.splitn(8, |&b| b == b',');
    let mut next = || fields.next();
    let f_id = next().ok_or(ParseError::TooFewFields)?;
    let f_net = next().ok_or(ParseError::TooFewFields)?;
    let f_sta = next().ok_or(ParseError::TooFewFields)?;
    let f_loc = next().ok_or(ParseError::TooFewFields)?;
    let f_chan = next().ok_or(ParseError::TooFewFields)?;
    let f_ts = next().ok_or(ParseError::TooFewFields)?;
    let f_sps = next().ok_or(ParseError::TooFewFields)?;
    // Observer always writes a comma after the sample rate, so an empty data
    // section still yields an (empty) eighth field.
    let f_data = next().ok_or(ParseError::TooFewFields)?;

    let text = |f: &'a [u8], i: usize| str::from_utf8(f).map_err(|_| ParseError::BadText(i));
    let channel_id = parse_i64(f_id)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or(ParseError::BadNumber(0))?;
    let timestamp_ms = parse_i64(f_ts).ok_or(ParseError::BadNumber(5))?;
    let sample_rate = parse_i64(f_sps)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| v > 0)
        .ok_or(ParseError::BadNumber(6))?;
    let header = Header {
        channel_id,
        network: text(f_net, 1)?,
        station: text(f_sta, 2)?,
        location: text(f_loc, 3)?,
        channel: text(f_chan, 4)?,
        timestamp_ms,
        sample_rate,
    };

    let mut len = 0usize;
    let mut computed = 0u8;
    let capacity = out.len();
    if !f_data.is_empty() {
        for (k, tok) in f_data.split(|&b| b == b',').enumerate() {
            let v = parse_i64(tok)
                .and_then(|v| i32::try_from(v).ok())
                .ok_or(ParseError::BadNumber(7 + k))?;
            let slot = out
                .get_mut(len)
                .ok_or(ParseError::TooManySamples { capacity })?;
            *slot = v;
            computed ^= sample_checksum(v);
            len += 1;
        }
    }
    if computed != wire {
        return Err(ParseError::ChecksumMismatch { wire, computed });
    }
    Ok(Packet {
        header,
        len,
        checksum: wire,
    })
}

/// Appends one line in Observer's exact byte format to `buf`.
///
/// Byte-for-byte identical to Observer's own formatter; this is what the
/// mock station and the hardware-in-the-loop tests emit.
pub fn encode_line(buf: &mut Vec<u8>, h: &Header<'_>, samples: &[i32]) {
    use std::io::Write as _;
    // Writing into a Vec cannot fail.
    let _ = write!(
        buf,
        "${},{},{},{},{},{},{},",
        h.channel_id, h.network, h.station, h.location, h.channel, h.timestamp_ms, h.sample_rate
    );
    for (i, v) in samples.iter().enumerate() {
        if i > 0 {
            buf.push(b',');
        }
        let _ = write!(buf, "{v}");
    }
    let _ = write!(buf, ",*{:02X}\r\n", checksum(samples));
}

/// Splits a TCP byte stream into `\n`-terminated lines.
///
/// Holds one fixed buffer allocated up front. Lines longer than the buffer
/// are discarded whole and reported, then framing resumes at the next `\n`.
#[derive(Debug)]
pub struct LineFramer {
    buf: Box<[u8]>,
    start: usize,
    end: usize,
    scan: usize,
    discarding: bool,
    overlong: u64,
}

/// One framing result.
#[derive(Debug, PartialEq, Eq)]
pub enum Frame<'a> {
    /// A complete line including its `\r\n`.
    Line(&'a [u8]),
    /// A line exceeded the buffer and was dropped.
    Overlong,
}

impl LineFramer {
    /// Creates a framer whose longest accepted line is `capacity` bytes.
    pub fn new(capacity: usize) -> Self {
        Self {
            buf: vec![0u8; capacity.max(16)].into_boxed_slice(),
            start: 0,
            end: 0,
            scan: 0,
            discarding: false,
            overlong: 0,
        }
    }

    /// Free space at the tail, compacting first if that frees room.
    /// Fill it, then call [`LineFramer::commit`] with the byte count.
    ///
    /// Returns an empty slice only while a complete line is still waiting to
    /// be taken with [`LineFramer::next_frame`]; drain, then retry.
    pub fn spare(&mut self) -> &mut [u8] {
        if self.start > 0 && self.end == self.buf.len() {
            self.buf.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.scan -= self.start;
            self.start = 0;
        }
        if self.end == self.buf.len() {
            if self.buf[self.start..self.end].contains(&b'\n') {
                return &mut [];
            }
            // Full with no line terminator: the current line is too long.
            // Drop what we have and skip everything up to the next '\n'.
            if !self.discarding {
                self.overlong += 1;
            }
            self.discarding = true;
            self.start = 0;
            self.end = 0;
            self.scan = 0;
        }
        &mut self.buf[self.end..]
    }

    /// Marks `n` bytes written into [`LineFramer::spare`] as received.
    pub fn commit(&mut self, n: usize) {
        self.end = (self.end + n).min(self.buf.len());
    }

    /// Copies as much of `data` as fits and returns the byte count taken.
    /// Drain with [`LineFramer::next_frame`] before feeding the remainder.
    pub fn feed(&mut self, data: &[u8]) -> usize {
        let spare = self.spare();
        let n = spare.len().min(data.len());
        spare[..n].copy_from_slice(&data[..n]);
        self.commit(n);
        n
    }

    /// Returns the next complete line, if one is buffered.
    pub fn next_frame(&mut self) -> Option<Frame<'_>> {
        let Some(off) = self.buf[self.scan..self.end]
            .iter()
            .position(|&b| b == b'\n')
        else {
            self.scan = self.end;
            return None;
        };
        let line_end = self.scan + off + 1;
        let line_start = self.start;
        self.start = line_end;
        self.scan = line_end;
        if self.start == self.end {
            self.start = 0;
            self.end = 0;
            self.scan = 0;
        }
        if self.discarding {
            self.discarding = false;
            return Some(Frame::Overlong);
        }
        // `start/end` may have been reset to 0 above, but the bytes stay in
        // place until the next `spare` call, which the borrow prevents.
        Some(Frame::Line(&self.buf[line_start..line_end]))
    }

    /// Lines dropped for exceeding the buffer.
    pub fn overlong_count(&self) -> u64 {
        self.overlong
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines produced by Observer's own formatter (forwarder/start.go @ 1b42816).
    const GOLDEN: &[u8] = include_bytes!("../tests/data/forwarder_golden.txt");

    fn golden_lines() -> Vec<&'static [u8]> {
        GOLDEN.split_inclusive(|&b| b == b'\n').collect()
    }

    #[test]
    fn parses_every_golden_line_and_reencodes_byte_identically() {
        let mut buf = [0i32; 1024];
        let mut re = Vec::new();
        let lines = golden_lines();
        assert_eq!(lines.len(), 9);
        for line in lines {
            let p = parse_line(line, &mut buf)
                .unwrap_or_else(|e| panic!("{e}: {:?}", str::from_utf8(line)));
            re.clear();
            encode_line(&mut re, &p.header, &buf[..p.len]);
            assert_eq!(re.as_slice(), line);
        }
    }

    #[test]
    fn golden_six_channel_packet_fields() {
        let mut buf = [0i32; 64];
        let lines = golden_lines();
        let p = parse_line(lines[0], &mut buf).unwrap();
        assert_eq!(p.header.channel_id, 1);
        assert_eq!(p.header.channel, "EHZ");
        assert_eq!(p.header.network, "AS");
        assert_eq!(p.header.station, "SHAKE");
        assert_eq!(p.header.location, "00");
        assert_eq!(p.header.timestamp_ms, 1_795_763_567_516);
        assert_eq!(p.header.sample_rate, 250);
        assert_eq!(p.len, 25);
        assert_eq!(buf[0], -100_000);
        assert_eq!(buf[24], 90_056);
        let codes: Vec<_> = lines[..6]
            .iter()
            .map(|l| parse_line(l, &mut buf).unwrap().header.channel)
            .collect();
        assert_eq!(codes, ["EHZ", "EHE", "EHN", "ENZ", "ENE", "ENN"]);
    }

    #[test]
    fn golden_extremes_empty_location_epoch() {
        let mut buf = [0i32; 8];
        let lines = golden_lines();
        let p = parse_line(lines[6], &mut buf).unwrap();
        assert_eq!(&buf[..p.len], &[i32::MAX, i32::MIN, 0, -1, 1]);
        assert_eq!(p.header.sample_rate, 100);
        let p = parse_line(lines[7], &mut buf).unwrap();
        assert_eq!(p.header.location, "");
        assert_eq!(&buf[..p.len], &[42]);
        let p = parse_line(lines[8], &mut buf).unwrap();
        assert_eq!(p.header.timestamp_ms, 0);
        assert_eq!(p.header.channel_id, 3);
    }

    #[test]
    fn empty_data_section() {
        // Observer formats an empty []int32 as "", leaving ",," before "*00".
        let mut buf = [0i32; 4];
        let p = parse_line(b"$1,AS,SHAKE,00,EHZ,0,250,,*00\r\n", &mut buf).unwrap();
        assert_eq!(p.len, 0);
    }

    #[test]
    fn rejects_corruption() {
        let mut buf = [0i32; 64];
        let good = golden_lines()[6];
        assert!(parse_line(good, &mut buf).is_ok());

        // Corrupt a sample (2147483647 -> 2147483646). The checksum covers
        // samples only, so a corrupted header field is not detectable.
        let mut flipped = good.to_vec();
        let at = flipped
            .windows(10)
            .position(|w| w == b"2147483647")
            .unwrap()
            + 9;
        flipped[at] = b'6';
        assert_eq!(
            parse_line(&flipped, &mut buf),
            Err(ParseError::ChecksumMismatch {
                wire: 0x01,
                computed: 0x00
            })
        );

        assert_eq!(
            parse_line(&good[1..], &mut buf),
            Err(ParseError::MissingStart)
        );
        assert_eq!(
            parse_line(b"$1,AS,SHAKE,00,EHZ,0,250,1*00\r\n", &mut buf),
            Err(ParseError::MissingChecksum)
        );
        assert_eq!(
            parse_line(b"$1,AS,SHAKE,00,EHZ,0,250,1,*G0\r\n", &mut buf),
            Err(ParseError::BadChecksumDigits)
        );
        assert_eq!(
            parse_line(b"$1,AS,SHAKE,00,EHZ,0,*00\r\n", &mut buf),
            Err(ParseError::TooFewFields)
        );
        assert_eq!(
            parse_line(b"$1,AS,SHAKE,00,EHZ,0,0,,*00\r\n", &mut buf),
            Err(ParseError::BadNumber(6))
        );
        assert_eq!(
            parse_line(b"$1,AS,SHAKE,00,EHZ,0,250,2147483648,*80\r\n", &mut buf),
            Err(ParseError::BadNumber(7))
        );
        assert_eq!(
            parse_line(b"$1,AS,SHAKE,00,EHZ,0,250,1,,2,*03\r\n", &mut buf),
            Err(ParseError::BadNumber(8))
        );
        let mut tiny = [0i32; 2];
        assert_eq!(
            parse_line(b"$1,AS,SHAKE,00,EHZ,0,250,1,2,3,*00\r\n", &mut tiny),
            Err(ParseError::TooManySamples { capacity: 2 })
        );
    }

    #[test]
    fn checksum_matches_bytewise_definition() {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..10_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let v = state as i32;
            let bytewise = v.to_le_bytes().iter().fold(0u8, |a, b| a ^ b);
            assert_eq!(sample_checksum(v), bytewise);
        }
    }

    /// Feeds `data` in `seg`-byte writes, draining after each, as a socket
    /// reader would. Returns every frame as owned bytes.
    fn run_framer(capacity: usize, data: &[u8], seg: usize) -> (Vec<Vec<u8>>, u64) {
        let mut framer = LineFramer::new(capacity);
        let mut frames = Vec::new();
        for mut chunk in data.chunks(seg) {
            while !chunk.is_empty() {
                let n = framer.feed(chunk);
                chunk = &chunk[n..];
                while let Some(f) = framer.next_frame() {
                    frames.push(match f {
                        Frame::Line(l) => l.to_vec(),
                        Frame::Overlong => b"OVERLONG".to_vec(),
                    });
                }
            }
        }
        (frames, framer.overlong_count())
    }

    #[test]
    fn framer_reassembles_across_arbitrary_segment_splits() {
        let expected: Vec<Vec<u8>> = golden_lines().iter().map(|l| l.to_vec()).collect();
        // Capacities from "just fits the longest line" up; segments from 1 byte up.
        let longest = expected.iter().map(Vec::len).max().unwrap();
        for capacity in [longest, longest + 1, 512, 4096] {
            for seg in [1usize, 2, 3, 7, 64, 1500, GOLDEN.len()] {
                let (frames, overlong) = run_framer(capacity, GOLDEN, seg);
                assert_eq!(overlong, 0, "capacity {capacity} segment {seg}");
                assert_eq!(frames, expected, "capacity {capacity} segment {seg}");
            }
        }
    }

    #[test]
    fn framer_drops_overlong_line_once_and_resyncs() {
        let mut data = vec![b'x'; 100];
        data.extend_from_slice(b"\r\n$1,AS,SHAKE,00,EHZ,0,250,,*00\r\n");
        for seg in [1usize, 5, 31, 200] {
            let (frames, overlong) = run_framer(32, &data, seg);
            assert_eq!(overlong, 1, "segment {seg}");
            assert_eq!(frames.len(), 2, "segment {seg}");
            assert_eq!(frames[0], b"OVERLONG");
            assert_eq!(frames[1], b"$1,AS,SHAKE,00,EHZ,0,250,,*00\r\n");
        }
    }
}
