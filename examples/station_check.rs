//! First-power-on acceptance check for a real station: reads what AnyShake
//! Observer forwards for `--seconds` and judges the hardware by numbers
//! rather than by eye. Works on any Explorer signal (it does not need the
//! simulator's test signal); `explorer_sim` is used only to test the tool.
//!
//! ```text
//! cargo run --release --example station_check -- [--addr 127.0.0.1:30000]
//!     [--seconds 60] [--codes EHZ,EHE,EHN,ENZ,ENE,ENN] [--rate 250]
//!     [--max-offset-s 5] [--gravity] [--stall-ms 2000] [--report-every 0]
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
//! Also printed, not judged: per-channel mean, standard deviation and peak;
//! the angle of the gravity vector from the vertical axis; and the timing of
//! delivery: the delay from each packet's last sample to its arrival here
//! (p50, p99, max), the time between consecutive packets of a channel
//! (p50, p99, max), and how many of those intervals reached `--stall-ms`
//! (Observer's v3 reader gives up on a packet after 2 s, see
//! anyshake/observer#49). Percentiles come from 1 ms histograms of fixed
//! size, so a run of days uses no more memory than a run of minutes.
//! `--report-every S` prints the cumulative tables every S seconds.

use anyshake_spsc_bridge::continuity::{Continuity, ContinuityTracker};
use anyshake_spsc_bridge::forwarder::{parse_line, Frame, LineFramer, CMD_REALTIME_ON};
use anyshake_spsc_bridge::response::Response;
use anyshake_spsc_bridge::station::{counts_per_g, gravity, ChannelStats, MsHistogram, Quantile};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Histogram range: delivery delays and intervals beyond a minute are
/// counted as out of range (their exact extremes are still kept).
const HIST_RANGE_MS: i64 = 60_000;

struct Chan {
    stats: ChannelStats,
    cont: ContinuityTracker,
    wrong_rate: u64,
    /// Arrival here minus the packet's last-sample time, ms.
    delay: MsHistogram,
    /// Time between consecutive packets of this channel, ms.
    interval: MsHistogram,
    last_arrival: Option<Instant>,
    stalls: u64,
}

impl Chan {
    fn new() -> Self {
        Self {
            stats: ChannelStats::default(),
            cont: ContinuityTracker::default(),
            wrong_rate: 0,
            delay: MsHistogram::new(HIST_RANGE_MS),
            interval: MsHistogram::new(HIST_RANGE_MS),
            last_arrival: None,
            stalls: 0,
        }
    }
}

fn q(h: &MsHistogram, p: f64) -> String {
    h.quantile(p).map_or("-".to_owned(), |v| v.to_string())
}

fn main() {
    let mut addr = "127.0.0.1:30000".to_owned();
    let mut seconds = 60u64;
    let mut codes = "EHZ,EHE,EHN,ENZ,ENE,ENN".to_owned();
    let mut rate = 250u32;
    let mut max_offset_s = 5.0f64;
    let mut want_gravity = false;
    let mut stall_ms = 2_000i64;
    let mut report_every = 0u64;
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
            "--stall-ms" => stall_ms = v.parse().expect("--stall-ms"),
            "--report-every" => report_every = v.parse().expect("--report-every"),
            _ => {
                eprintln!("usage: station_check [--addr A] [--seconds S] [--codes C,..] [--rate SPS] [--max-offset-s S] [--gravity] [--stall-ms MS] [--report-every S]");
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
    let start = Instant::now();
    let end = start + Duration::from_secs(seconds);
    let mut next_report = (report_every > 0).then(|| start + Duration::from_secs(report_every));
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
        let arrived = Instant::now();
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
            let c = chans.entry(h.channel.to_owned()).or_insert_with(Chan::new);
            if let Some(prev) = c.last_arrival {
                let gap = arrived.duration_since(prev).as_millis() as i64;
                c.interval.push(gap);
                if gap >= stall_ms {
                    c.stalls += 1;
                    eprintln!(
                        "stall: {} no packet for {gap} ms before t={}",
                        h.channel, h.timestamp_ms
                    );
                }
            }
            c.last_arrival = Some(arrived);
            if h.sample_rate != rate {
                c.wrong_rate += 1;
            }
            c.stats.push(&out[..p.len]);
            if h.sample_rate > 0 {
                let end_ms = h.timestamp_ms + (p.len as i64 * 1000) / i64::from(h.sample_rate);
                c.delay.push(now_ms - end_ms);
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
        if next_report.is_some_and(|t| Instant::now() >= t) {
            let elapsed = start.elapsed().as_secs();
            println!(
                "station_check: report at {elapsed} s ({lines} lines, {bad_lines} unparseable)"
            );
            print_timing(&codes, &chans, stall_ms);
            next_report = Some(Instant::now() + Duration::from_secs(report_every));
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
        let off_s = match c.delay.quantile(0.5) {
            Some(Quantile::Exact(m)) => m as f64 / 1000.0,
            _ => f64::NAN,
        };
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
    print_timing(&codes, &chans, stall_ms);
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

/// Delivery timing per channel, cumulative.
fn print_timing(codes: &[String], chans: &BTreeMap<String, Chan>, stall_ms: i64) {
    println!(
        "  chan  delay ms p50/p99/max      interval ms p50/p99/max   intervals >= {stall_ms} ms"
    );
    for code in codes {
        let Some(c) = chans.get(code) else { continue };
        let dmax = c
            .delay
            .min_max()
            .map_or("-".to_owned(), |(_, m)| m.to_string());
        let imax = c
            .interval
            .min_max()
            .map_or("-".to_owned(), |(_, m)| m.to_string());
        println!(
            "  {code}  {:>7}/{:>7}/{:>7}    {:>7}/{:>7}/{:>7}    {:>8}",
            q(&c.delay, 0.5),
            q(&c.delay, 0.99),
            dmax,
            q(&c.interval, 0.5),
            q(&c.interval, 0.99),
            imax,
            c.stalls
        );
    }
}
