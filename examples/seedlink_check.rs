//! Checks what AnyShake Observer serves over SeedLink against the Explorer
//! simulator's test signal, sample by sample.
//!
//! ```text
//! cargo run --release --example seedlink_check -- [--addr 127.0.0.1:18000]
//!     [--station SHAKE] [--network AS] [--select 00EHZ.D,00EHE.D,...]
//!     [--seed 1] [--seconds 60] [--raw FILE] [--phase-ms 0] [--jitter-ms 0]
//! ```
//!
//! Speaks SeedLink 3 (`STATION`, `SELECT`, `DATA`, `END`) and decodes each
//! 512-byte miniSEED 2 record: fixed header, blockette 1000, uncompressed
//! INT16 or INT32 data (Observer's default; compressed records are counted
//! and reported, not decoded). `--raw` saves the received packets so the
//! decoding can be cross-checked with ObsPy.

use anyshake_spsc_bridge::continuity::{Continuity, ContinuityTracker};
use anyshake_spsc_bridge::explorer::{SignalCheck, Timing};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// One decoded miniSEED record.
#[derive(Debug, PartialEq)]
struct Record {
    channel: String,
    /// Start time in units of 100 µs since the Unix epoch.
    start_100us: i64,
    rate: f64,
    data: Vec<i32>,
}

#[derive(Debug, PartialEq)]
enum RecordError {
    Short,
    NoBlockette1000,
    Encoding(u8),
    Layout,
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    // Howard Hinnant's algorithm, proleptic Gregorian.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn decode_record(r: &[u8]) -> Result<Record, RecordError> {
    if r.len() < 64 {
        return Err(RecordError::Short);
    }
    // Header byte order: the year must be plausible in one of them.
    let be = (1900..=2500).contains(&u16::from_be_bytes([r[20], r[21]]));
    let u16_at = |o: usize| {
        if be {
            u16::from_be_bytes([r[o], r[o + 1]])
        } else {
            u16::from_le_bytes([r[o], r[o + 1]])
        }
    };
    let i16_at = |o: usize| u16_at(o) as i16;
    let i32_at = |o: usize| {
        let b = [r[o], r[o + 1], r[o + 2], r[o + 3]];
        if be {
            i32::from_be_bytes(b)
        } else {
            i32::from_le_bytes(b)
        }
    };
    let channel = String::from_utf8_lossy(&r[15..18]).trim().to_owned();
    let (year, doy) = (i64::from(u16_at(20)), i64::from(u16_at(22)));
    let (hh, mm, ss) = (i64::from(r[24]), i64::from(r[25]), i64::from(r[26]));
    let fract = i64::from(u16_at(28));
    let nsamp = usize::from(u16_at(30));
    let (factor, mult) = (f64::from(i16_at(32)), f64::from(i16_at(34)));
    let rate = match (factor > 0.0, mult > 0.0) {
        _ if factor == 0.0 => 0.0,
        (true, true) => factor * mult,
        (true, false) => -factor / mult,
        (false, true) => -mult / factor,
        (false, false) => 1.0 / (factor * mult),
    };
    let activity = r[36];
    let correction = i64::from(i32_at(40));
    let data_off = usize::from(u16_at(44));
    let mut blk = usize::from(u16_at(46));
    let mut encoding = None;
    let mut word_be = true;
    while blk != 0 && blk + 8 <= r.len() {
        if u16_at(blk) == 1000 {
            encoding = Some(r[blk + 4]);
            word_be = r[blk + 5] == 1;
        }
        let next = usize::from(u16_at(blk + 2));
        if next <= blk {
            break;
        }
        blk = next;
    }
    let encoding = encoding.ok_or(RecordError::NoBlockette1000)?;
    let mut start = ((days_from_civil(year, 1, 1) + doy - 1) * 86_400 + hh * 3600 + mm * 60 + ss)
        * 10_000
        + fract;
    if activity & 0x02 == 0 {
        start += correction; // correction not yet applied to the start time
    }
    let width = match encoding {
        1 => 2,
        3 => 4,
        e => return Err(RecordError::Encoding(e)),
    };
    let end = data_off + nsamp * width;
    if data_off < 48 || end > r.len() {
        return Err(RecordError::Layout);
    }
    let data = r[data_off..end]
        .chunks_exact(width)
        .map(|c| match (width, word_be) {
            (2, true) => i32::from(i16::from_be_bytes([c[0], c[1]])),
            (2, false) => i32::from(i16::from_le_bytes([c[0], c[1]])),
            (_, true) => i32::from_be_bytes([c[0], c[1], c[2], c[3]]),
            (_, false) => i32::from_le_bytes([c[0], c[1], c[2], c[3]]),
        })
        .collect();
    Ok(Record {
        channel,
        start_100us: start,
        rate,
        data,
    })
}

fn main() {
    let mut addr = "127.0.0.1:18000".to_owned();
    let mut station = "SHAKE".to_owned();
    let mut network = "AS".to_owned();
    let mut select = "00EHZ.D,00EHE.D,00EHN.D,00ENZ.D,00ENE.D,00ENN.D".to_owned();
    let mut seed = 1u64;
    let mut seconds = 60u64;
    let mut raw: Option<String> = None;
    let mut timing = Timing::default();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let v = args.next().unwrap_or_default();
        match a.as_str() {
            "--addr" => addr = v,
            "--station" => station = v,
            "--network" => network = v,
            "--select" => select = v,
            "--seed" => seed = v.parse().expect("--seed"),
            "--seconds" => seconds = v.parse().expect("--seconds"),
            "--raw" => raw = Some(v),
            "--phase-ms" => timing.phase_ms = v.parse().expect("--phase-ms"),
            "--jitter-ms" => timing.jitter_ms = v.parse().expect("--jitter-ms"),
            _ => {
                eprintln!("usage: seedlink_check [--addr A] [--station S] [--network N] [--select L] [--seed N] [--seconds S] [--raw FILE] [--phase-ms MS] [--jitter-ms MS]");
                std::process::exit(2);
            }
        }
    }
    let mut s = TcpStream::connect(&addr).unwrap_or_else(|e| {
        eprintln!("seedlink_check: cannot connect to {addr}: {e}");
        std::process::exit(1)
    });
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut command = |c: &str, expect_reply: bool| {
        s.write_all(format!("{c}\r\n").as_bytes()).unwrap();
        if expect_reply {
            let mut b = [0u8; 64];
            let n = s.read(&mut b).unwrap_or(0);
            let reply = String::from_utf8_lossy(&b[..n]).trim().to_owned();
            if reply != "OK" {
                eprintln!("seedlink_check: '{c}' answered '{reply}'");
                std::process::exit(1);
            }
        }
    };
    command(&format!("STATION {station} {network}"), true);
    for sel in select.split(',') {
        command(&format!("SELECT {sel}"), true);
    }
    command("DATA", true);
    command("END", false);

    let codes = ["EHZ", "EHE", "EHN", "ENZ", "ENE", "ENN"];
    let mut check = SignalCheck::new(seed, &codes).with_timing(timing);
    let mut cont: BTreeMap<String, ContinuityTracker> = BTreeMap::new();
    let mut raw_out = raw.map(|p| std::fs::File::create(p).expect("--raw file"));
    let (mut records, mut undecodable, mut reported) = (0u64, BTreeMap::new(), 0);
    let mut buf = Vec::new();
    let mut chunk = [0u8; 65536];
    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end {
        match s.read(&mut chunk) {
            Ok(0) => {
                eprintln!("seedlink_check: server closed the connection");
                break;
            }
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue
            }
            Err(e) => {
                eprintln!("seedlink_check: {e}");
                break;
            }
        }
        while buf.len() >= 520 {
            let pkt: Vec<u8> = buf.drain(..520).collect();
            assert_eq!(&pkt[..2], b"SL", "not a SeedLink data packet");
            if let Some(f) = raw_out.as_mut() {
                f.write_all(&pkt).unwrap();
            }
            match decode_record(&pkt[8..]) {
                Ok(r) => {
                    records += 1;
                    let rate = r.rate.round() as u32;
                    // The signal is addressed in whole milliseconds.
                    if r.start_100us % 10 != 0 || f64::from(rate) != r.rate {
                        check.off_grid += 1;
                        continue;
                    }
                    let ts_ms = r.start_100us / 10;
                    if check.check(&r.channel, ts_ms, rate, &r.data).is_some() && reported < 5 {
                        reported += 1;
                        eprintln!(
                            "mismatch: {} start={}e-4 s rate={}",
                            r.channel, r.start_100us, r.rate
                        );
                    }
                    let c = cont.entry(r.channel.clone()).or_default();
                    if let Continuity::Gap { samples } = c.observe(ts_ms, rate, r.data.len()) {
                        eprintln!("gap: {} missing {samples} samples", r.channel);
                    }
                }
                Err(e) => *undecodable.entry(format!("{e:?}")).or_insert(0u64) += 1,
            }
        }
    }
    println!(
        "seedlink_check: {records} records, {} samples compared, {} mismatches, {} off-grid, undecodable {undecodable:?}",
        check.samples, check.mismatches, check.off_grid
    );
    for (ch, c) in &cont {
        println!(
            "  {ch}: {} samples, {} gaps ({} missing), {} overlaps",
            c.samples, c.gaps, c.missing_samples, c.overlaps
        );
    }
    let discontinuous = cont.values().any(|c| c.gaps > 0 || c.overlaps > 0);
    if discontinuous {
        println!("seedlink_check: gaps or overlaps on a loss-free local link");
    }
    let pass = check.passed() && undecodable.is_empty() && !discontinuous;
    println!("seedlink_check: {}", if pass { "PASS" } else { "FAIL" });
    std::process::exit(if pass { 0 } else { 1 });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A record laid out by hand from the SEED 2.4 manual: big-endian
    /// header, blockette 1000 at byte 48, INT32 data at byte 64.
    #[test]
    fn decodes_a_hand_built_record() {
        let mut r = vec![0u8; 512];
        r[..6].copy_from_slice(b"000001");
        r[6] = b'D';
        r[8..13].copy_from_slice(b"SHAKE");
        r[13..15].copy_from_slice(b"00");
        r[15..18].copy_from_slice(b"EHZ");
        r[18..20].copy_from_slice(b"AS");
        r[20..22].copy_from_slice(&2026u16.to_be_bytes());
        r[22..24].copy_from_slice(&335u16.to_be_bytes()); // 1 December
        r[24] = 3;
        r[25] = 50;
        r[26] = 7;
        r[28..30].copy_from_slice(&2280u16.to_be_bytes()); // .2280 s
        r[30..32].copy_from_slice(&3u16.to_be_bytes());
        r[32..34].copy_from_slice(&250i16.to_be_bytes());
        r[34..36].copy_from_slice(&1i16.to_be_bytes());
        r[39] = 1;
        r[40..44].copy_from_slice(&5i32.to_be_bytes()); // +0.5 ms, not applied
        r[44..46].copy_from_slice(&64u16.to_be_bytes());
        r[46..48].copy_from_slice(&48u16.to_be_bytes());
        r[48..50].copy_from_slice(&1000u16.to_be_bytes());
        r[52] = 3; // INT32
        r[53] = 1; // big-endian
        r[54] = 9; // 512 bytes
        for (i, v) in [-7i32, i32::MAX, i32::MIN].iter().enumerate() {
            r[64 + 4 * i..68 + 4 * i].copy_from_slice(&v.to_be_bytes());
        }
        let got = decode_record(&r).unwrap();
        let t =
            (days_from_civil(2026, 12, 1) * 86_400 + 3 * 3600 + 50 * 60 + 7) * 10_000 + 2280 + 5;
        assert_eq!(
            got,
            Record {
                channel: "EHZ".into(),
                start_100us: t,
                rate: 250.0,
                data: vec![-7, i32::MAX, i32::MIN],
            }
        );
        // Correction already applied (activity bit 1): not added again.
        r[36] = 0x02;
        assert_eq!(decode_record(&r).unwrap().start_100us, t - 5);
        // Steim2 is reported, never misread as integers.
        r[52] = 11;
        assert_eq!(decode_record(&r), Err(RecordError::Encoding(11)));
        // Rate factor/multiplier forms.
        r[52] = 3;
        r[32..34].copy_from_slice(&(-10i16).to_be_bytes()); // 1/10 Hz
        r[34..36].copy_from_slice(&1i16.to_be_bytes());
        assert_eq!(decode_record(&r).unwrap().rate, 0.1);
    }

    /// 60 records captured from Observer v4.12.0's SeedLink server; the
    /// reference decoding is ObsPy's (`tools/seedlink_reference.py`).
    #[test]
    fn decoding_matches_obspy_on_records_from_observer() {
        let raw = include_bytes!("../tests/data/seedlink_observer_v4.12.0.bin");
        let reference = include_str!("../tests/data/seedlink_observer_v4.12.0.obspy.txt");
        let lines: Vec<&str> = reference.lines().filter(|l| !l.starts_with('#')).collect();
        assert_eq!(raw.len(), 520 * lines.len());
        let mut check = SignalCheck::new(1, &["EHZ", "EHE", "EHN", "ENZ", "ENE", "ENN"]);
        for (pkt, want) in raw.chunks_exact(520).zip(lines) {
            assert_eq!(&pkt[..2], b"SL");
            let r = decode_record(&pkt[8..]).unwrap();
            let f: Vec<&str> = want.split(' ').collect();
            let mut h = 0xCBF2_9CE4_8422_2325u64;
            for b in r.data.iter().flat_map(|v| v.to_le_bytes()) {
                h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3);
            }
            assert_eq!(r.channel, f[0]);
            assert_eq!(r.start_100us, f[1].parse::<i64>().unwrap());
            assert_eq!(r.rate, f[2].parse::<f64>().unwrap());
            assert_eq!(r.data.len(), f[3].parse::<usize>().unwrap());
            assert_eq!(h, f[4].parse::<u64>().unwrap(), "{want}");
            // Recorded from explorer_sim with seed 1: every sample is the signal.
            assert_eq!(
                check.check(&r.channel, r.start_100us / 10, 250, &r.data),
                None
            );
        }
        assert!(check.passed());
    }

    #[test]
    fn civil_days() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(days_from_civil(2026, 12, 1), 20_788);
    }
}
