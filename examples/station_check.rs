//! First-power-on acceptance check for a real station: reads what AnyShake
//! Observer forwards for `--seconds` and judges the hardware by numbers
//! rather than by eye. Works on any Explorer signal (it does not need the
//! simulator's test signal); `explorer_sim` is used only to test the tool.
//!
//! ```text
//! cargo run --release --example station_check -- [--addr 127.0.0.1:30000]
//!     [--seconds 60] [--codes EHZ,EHE,EHN,ENZ,ENE,ENN] [--rate 250]
//!     [--max-offset-s 5] [--gravity]
//! ```
//!
//! Gates (exit 0 only if all hold):
//! * every channel in `--codes` arrives, every packet at `--rate` SPS, and no
//!   line fails to parse;
//! * no channel has a gap or overlap (timestamps against sample counts);
//! * no channel is flat (standard deviation zero over the window);
//! * the median offset between packet time and this computer's clock is
//!   within `--max-offset-s` (GNSS time on the Explorer against NTP here);
//! * with `--gravity` (station at rest, board level): the mean of the three
//!   accelerometer channels is 0.90 to 1.10 g, where 1 g is 16 384 counts
//!   from Observer's own E-C111G scale. The tolerance is a chosen margin for
//!   accelerometer zero-g offset and sensitivity error, not a vendor figure.
//!
//! Also printed, not judged: per-channel mean, standard deviation and peak,
//! and the angle of the gravity vector from the vertical axis.

use anyshake_spsc_bridge::continuity::{Continuity, ContinuityTracker};
use anyshake_spsc_bridge::forwarder::{parse_line, Frame, LineFramer, CMD_REALTIME_ON};
use anyshake_spsc_bridge::response::Response;
use anyshake_spsc_bridge::station::{counts_per_g, gravity, ChannelStats};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Default)]
struct Chan {
    stats: ChannelStats,
    cont: ContinuityTracker,
    wrong_rate: u64,
    offsets_ms: Vec<i64>,
}

fn main() {
    let mut addr = "127.0.0.1:30000".to_owned();
    let mut seconds = 60u64;
    let mut codes = "EHZ,EHE,EHN,ENZ,ENE,ENN".to_owned();
    let mut rate = 250u32;
    let mut max_offset_s = 5.0f64;
    let mut want_gravity = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--gravity" {
            want_gravity = true;
            continue;
        }
        let v = args.next().unwrap_or_default();
        match a.as_str() {
            "--addr" => addr = v,
            "--seconds" => seconds = v.parse().expect("--seconds"),
            "--codes" => codes = v,
            "--rate" => rate = v.parse().expect("--rate"),
            "--max-offset-s" => max_offset_s = v.parse().expect("--max-offset-s"),
            _ => {
                eprintln!("usage: station_check [--addr A] [--seconds S] [--codes C,..] [--rate SPS] [--max-offset-s S] [--gravity]");
                std::process::exit(2);
            }
        }
    }
    let codes: Vec<String> = codes.split(',').map(str::to_owned).collect();
    let mut chans: BTreeMap<String, Chan> = BTreeMap::new();
    let mut s = TcpStream::connect(&addr).unwrap_or_else(|e| {
        eprintln!("station_check: cannot connect to {addr}: {e}");
        std::process::exit(1)
    });
    s.set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    s.write_all(CMD_REALTIME_ON).unwrap();
    let (mut lines, mut bad_lines) = (0u64, 0u64);
    let mut framer = LineFramer::new(64 * 1024);
    let mut out = vec![0i32; 8192];
    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end {
        match s.read(framer.spare()) {
            Ok(0) => {
                eprintln!("station_check: Observer closed the connection");
                break;
            }
            Ok(n) => framer.commit(n),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => {
                eprintln!("station_check: {e}");
                break;
            }
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        while let Some(f) = framer.next_frame() {
            let Frame::Line(line) = f else {
                bad_lines += 1;
                continue;
            };
            let Ok(p) = parse_line(line, &mut out) else {
                bad_lines += 1;
                continue;
            };
            lines += 1;
            let h = &p.header;
            let c = chans.entry(h.channel.to_owned()).or_default();
            if h.sample_rate != rate {
                c.wrong_rate += 1;
            }
            c.stats.push(&out[..p.len]);
            if h.sample_rate > 0 {
                let end_ms = h.timestamp_ms + (p.len as i64 * 1000) / i64::from(h.sample_rate);
                c.offsets_ms.push(now_ms - end_ms);
            }
            if let Continuity::Gap { samples } =
                c.cont.observe(h.timestamp_ms, h.sample_rate, p.len)
            {
                eprintln!(
                    "gap: {} missing {samples} samples before t={}",
                    h.channel, h.timestamp_ms
                );
            }
        }
    }

    let mut fails: Vec<String> = Vec::new();
    println!("station_check: {lines} lines ({bad_lines} unparseable) in {seconds} s");
    if bad_lines > 0 {
        fails.push(format!("{bad_lines} unparseable lines"));
    }
    println!("  chan   samples  gaps(missing) overlaps   mean(counts)     std(counts)   peak(counts)  offset(s)");
    for code in &codes {
        let Some(c) = chans.get_mut(code) else {
            println!("  {code}: no data");
            fails.push(format!("{code}: no data"));
            continue;
        };
        c.offsets_ms.sort_unstable();
        let off_s = c
            .offsets_ms
            .get(c.offsets_ms.len() / 2)
            .map_or(f64::NAN, |&m| m as f64 / 1000.0);
        println!(
            "  {code}  {:>9}  {:>4}({:>6}) {:>8}  {:>14.1}  {:>14.1}  {:>13}  {:>8.3}",
            c.stats.n,
            c.cont.gaps,
            c.cont.missing_samples,
            c.cont.overlaps,
            c.stats.mean(),
            c.stats.std(),
            c.stats.peak(),
            off_s
        );
        if c.wrong_rate > 0 {
            fails.push(format!(
                "{code}: {} packets not at {rate} SPS",
                c.wrong_rate
            ));
        }
        if c.cont.gaps > 0 || c.cont.overlaps > 0 {
            fails.push(format!(
                "{code}: {} gaps, {} overlaps",
                c.cont.gaps, c.cont.overlaps
            ));
        }
        if c.stats.n > 0 && c.stats.std() == 0.0 {
            fails.push(format!("{code}: flat (every sample {})", c.stats.min));
        }
        if off_s.is_nan() || off_s.abs() > max_offset_s {
            fails.push(format!(
                "{code}: packet time is {off_s:.3} s from this computer's clock"
            ));
        }
    }
    let extra: Vec<&String> = chans.keys().filter(|k| !codes.contains(k)).collect();
    if !extra.is_empty() {
        println!("  also seen (not judged): {extra:?}");
    }
    let cpg = counts_per_g(Response::e_c111g_acceleration().scale);
    let mean = |k: &str| chans.get(k).map(|c| c.stats.mean());
    if let (Some(z), Some(e), Some(n)) = (mean("ENZ"), mean("ENE"), mean("ENN")) {
        let (g, angle) = gravity(z, e, n, cpg);
        println!(
            "  gravity: {g:.4} g ({:.0} counts per g), vector {angle:.2} deg from the ENZ axis",
            cpg
        );
        if want_gravity && !(0.90..=1.10).contains(&g) {
            fails.push(format!("gravity {g:.4} g is outside 0.90 to 1.10 g"));
        }
    } else if want_gravity {
        fails.push("gravity: ENZ, ENE and ENN are needed".to_owned());
    }
    for f in &fails {
        println!("  FAIL {f}");
    }
    let pass = fails.is_empty();
    println!("station_check: {}", if pass { "PASS" } else { "FAIL" });
    std::process::exit(if pass { 0 } else { 1 });
}
