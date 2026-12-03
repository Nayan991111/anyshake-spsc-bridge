//! `anyshake-spsc-bridge`: attach to AnyShake Observer's TCP Forwarder and
//! report triggers, gaps and link statistics as one line per event.
//!
//! Runs until killed; reconnects with capped exponential backoff whenever
//! Observer restarts or the link drops.

use anyshake_spsc_bridge::hvsr::HvsrReport;
use anyshake_spsc_bridge::noise_models::{nhnm_db, nlnm_db};
use anyshake_spsc_bridge::pipeline::{run_session, Config, Event, RealtimeStatus};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const USAGE: &str = "\
Usage: anyshake-spsc-bridge [options]

  --addr HOST:PORT     Observer Forwarder address   [127.0.0.1:30000]
  --channels LIST      comma-separated trigger channels [EHZ]
  --sta SECONDS        STA window                   [1.0]
  --lta SECONDS        LTA window                   [10.0]
  --on RATIO           trigger-on threshold         [3.5]
  --off RATIO          trigger-off threshold        [1.5]
  --highpass HZ        causal Butterworth corner    [0.5]
  --mains HZ|off       mains notch fundamental      [50]
  --no-realtime        use Observer's 1 s events instead of per-packet
  --ppsd LIST          channels with a live PPSD, e.g. EHZ,EHN,EHE [none]
  --ppsd-length SEC    PPSD window, 50% overlap          [3600]
  --ppsd-out DIR       append each window to DIR/ppsd_<channel>.csv
  --hvsr N,E,Z         live H/V on these channels, e.g. EHN,EHE,EHZ [off]
  --hvsr-window SEC    H/V window length                [60]
  --hvsr-windows N     accepted windows per H/V report  [30]
  --hvsr-out DIR       append each report to DIR/hvsr.csv
  --once               exit after the first session instead of reconnecting
  -h, --help           show this help
";

struct Opts {
    cfg: Config,
    once: bool,
    ppsd_out: Option<PathBuf>,
    hvsr_out: Option<PathBuf>,
}

fn parse_args() -> Result<Opts, String> {
    let mut cfg = Config::default();
    let mut once = false;
    let mut ppsd_out = None;
    let mut hvsr_out = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        let num = |name: &str, v: String| {
            v.parse::<f64>()
                .map_err(|_| format!("{name}: '{v}' is not a number"))
        };
        match arg.as_str() {
            "--addr" => cfg.addr = value("--addr")?,
            "--channels" => {
                cfg.trigger_channels = value("--channels")?
                    .split(',')
                    .map(|s| s.trim().to_owned())
                    .collect()
            }
            "--sta" => cfg.sta_s = num("--sta", value("--sta")?)?,
            "--lta" => cfg.lta_s = num("--lta", value("--lta")?)?,
            "--on" => cfg.on = num("--on", value("--on")?)?,
            "--off" => cfg.off = num("--off", value("--off")?)?,
            "--highpass" => cfg.highpass_hz = num("--highpass", value("--highpass")?)?,
            "--mains" => {
                let v = value("--mains")?;
                cfg.mains_hz = if v == "off" {
                    None
                } else {
                    Some(num("--mains", v)?)
                };
            }
            "--no-realtime" => cfg.realtime = false,
            "--ppsd" => {
                cfg.ppsd_channels = value("--ppsd")?
                    .split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect()
            }
            "--ppsd-length" => {
                cfg.ppsd.ppsd_length_s = num("--ppsd-length", value("--ppsd-length")?)?
            }
            "--ppsd-out" => ppsd_out = Some(PathBuf::from(value("--ppsd-out")?)),
            "--hvsr" => {
                let v: Vec<String> = value("--hvsr")?
                    .split(',')
                    .map(|s| s.trim().to_owned())
                    .collect();
                let [n, e, z]: [String; 3] = v
                    .try_into()
                    .map_err(|_| "--hvsr needs three channels: north,east,vertical".to_string())?;
                cfg.hvsr_channels = Some([n, e, z]);
            }
            "--hvsr-window" => cfg.hvsr.window_s = num("--hvsr-window", value("--hvsr-window")?)?,
            "--hvsr-windows" => {
                let v = value("--hvsr-windows")?;
                cfg.hvsr.windows_per_report = v
                    .parse()
                    .map_err(|_| format!("--hvsr-windows: '{v}' is not a whole number"))?;
            }
            "--hvsr-out" => hvsr_out = Some(PathBuf::from(value("--hvsr-out")?)),
            "--once" => once = true,
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown option '{other}'")),
        }
    }
    if ppsd_out.is_some() && cfg.ppsd_channels.is_empty() {
        return Err("--ppsd-out needs --ppsd".into());
    }
    if hvsr_out.is_some() && cfg.hvsr_channels.is_none() {
        return Err("--hvsr-out needs --hvsr".into());
    }
    Ok(Opts {
        cfg,
        once,
        ppsd_out,
        hvsr_out,
    })
}

/// Compares one PPSD window with Peterson's models where both the E-C111G
/// passband (0.5 to 27 Hz) and the models (periods from 0.1 s) are
/// defined: periods 0.1 s to 2 s, i.e. 0.5 to 10 Hz.
fn ppsd_summary(periods: &[f64], psd: &[f32]) -> (usize, usize, usize) {
    let (mut n, mut below, mut above) = (0, 0, 0);
    for (&t, &db) in periods.iter().zip(psd) {
        if !(0.1..=2.0).contains(&t) {
            continue;
        }
        let (Some(lo), Some(hi)) = (nlnm_db(t), nhnm_db(t)) else {
            continue;
        };
        n += 1;
        below += usize::from(f64::from(db) < lo);
        above += usize::from(f64::from(db) > hi);
    }
    (n, below, above)
}

/// Appends one window to `dir/ppsd_<channel>.csv`, writing the header of
/// periods first if the file is new.
fn append_ppsd(
    dir: &Path,
    channel: &str,
    start_ms: i64,
    periods: &[f64],
    psd: &[f32],
) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("ppsd_{channel}.csv"));
    let new = !path.exists();
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    let mut line = String::new();
    if new {
        line.push_str("start_utc,start_ms");
        for t in periods {
            line.push_str(&format!(",{t:.6}"));
        }
        line.push('\n');
    }
    line.push_str(&format!("{},{start_ms}", utc(start_ms as f64)));
    for v in psd {
        line.push_str(&format!(",{v:.2}"));
    }
    line.push('\n');
    f.write_all(line.as_bytes())
}

fn utc(ms: f64) -> String {
    let total_ms = ms.round() as i64;
    let (secs, milli) = (total_ms.div_euclid(1000), total_ms.rem_euclid(1000));
    let (days, sod) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant), proleptic Gregorian.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{milli:03}Z",
        sod / 3600,
        sod % 3600 / 60,
        sod % 60
    )
}

/// Appends one H/V report to `dir/hvsr.csv` (mean curve per frequency).
fn append_hvsr(dir: &Path, r: &HvsrReport) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join("hvsr.csv");
    let new = !path.exists();
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    let mut line = String::new();
    if new {
        line.push_str("first_utc,last_utc,window_s,windows,rejected,degenerate,f0_hz,a0,reliability,clarity,window_starts_ms");
        for x in &r.frequencies {
            line.push_str(&format!(",{x:.6}"));
        }
        line.push('\n');
    }
    let flags = |b: &[bool]| {
        b.iter()
            .map(|&x| if x { '1' } else { '0' })
            .collect::<String>()
    };
    let (f0, a0, rel, cla) = match &r.sesame {
        Some(s) => (
            format!("{:.6}", s.f0),
            format!("{:.4}", s.a0),
            flags(&s.reliability),
            flags(&s.clarity),
        ),
        None => (String::new(), String::new(), String::new(), String::new()),
    };
    line.push_str(&format!(
        "{},{},{},{},{},{},{f0},{a0},{rel},{cla},{}",
        utc(r.first_ms as f64),
        utc(r.last_ms as f64),
        r.window_s,
        r.stats.windows,
        r.rejected,
        r.degenerate,
        r.window_starts_ms
            .iter()
            .map(|t| t.to_string())
            .collect::<Vec<_>>()
            .join(" ")
    ));
    for v in &r.stats.mean {
        line.push_str(&format!(",{v:.6}"));
    }
    line.push('\n');
    f.write_all(line.as_bytes())
}

fn log(event: &Event, ppsd_out: Option<&Path>, hvsr_out: Option<&Path>) {
    match event {
        Event::TriggerOn { channel, at_ms, censored } => println!(
            "trigger_on  chan={channel} onset={} censored={}",
            utc(*at_ms),
            u8::from(*censored)
        ),
        Event::TriggerOff { channel, on_ms, off_ms, peak_ratio, censored } => println!(
            "trigger_off chan={channel} onset={} end={} duration_s={:.2} peak_ratio={peak_ratio:.2} censored={}",
            utc(*on_ms),
            utc(*off_ms),
            (off_ms - on_ms) / 1000.0,
            u8::from(*censored)
        ),
        Event::Gap { channel, at_ms, samples } => {
            println!("gap         chan={channel} resumed={} missing_samples={samples}", utc(*at_ms as f64))
        }
        Event::Overlap { channel, at_ms, samples } => {
            println!("overlap     chan={channel} at={} repeated_samples={samples}", utc(*at_ms as f64))
        }
        Event::Realtime(RealtimeStatus::Confirmed { samples_per_packet }) => {
            println!("realtime    status=confirmed samples_per_packet={samples_per_packet}")
        }
        Event::Ppsd { channel, start_ms, periods_s, psd_db } => {
            let (n, below, above) = ppsd_summary(periods_s, psd_db);
            println!(
                "ppsd        chan={channel} start={} bins_0.5_10hz={n} below_nlnm={below} above_nhnm={above}",
                utc(*start_ms as f64)
            );
            if let Some(dir) = ppsd_out {
                if let Err(e) = append_ppsd(dir, channel, *start_ms, periods_s, psd_db) {
                    eprintln!("ppsd_write_err chan={channel} error=\"{e}\"");
                }
            }
        }
        Event::Hvsr(r) => {
            let head = format!(
                "hvsr        from={} to={} windows={} rejected={} degenerate={}",
                utc(r.first_ms as f64),
                utc(r.last_ms as f64),
                r.stats.windows,
                r.rejected,
                r.degenerate
            );
            match &r.sesame {
                Some(s) => println!(
                    "{head} f0_hz={:.3} a0={:.2} reliability={}/3 clarity={}/6 reliable={} clear={}",
                    s.f0,
                    s.a0,
                    s.reliability.iter().filter(|&&x| x).count(),
                    s.clarity.iter().filter(|&&x| x).count(),
                    u8::from(s.reliable()),
                    u8::from(s.clear())
                ),
                None => println!("{head} peak=none"),
            }
            if let Some(dir) = hvsr_out {
                if let Err(e) = append_hvsr(dir, r) {
                    eprintln!("hvsr_write_err error=\"{e}\"");
                }
            }
        }
        Event::Realtime(RealtimeStatus::Unconfirmed) => println!(
            "realtime    status=unconfirmed reason=\"only 1 s packets: request ignored, or device packet interval is 1000 ms\""
        ),
    }
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn main() -> ExitCode {
    let Opts {
        cfg,
        once,
        ppsd_out,
        hvsr_out,
    } = match parse_args() {
        Ok(v) => v,
        Err(msg) => {
            if msg.is_empty() {
                print!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            eprintln!("error: {msg}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let mut backoff = Duration::from_secs(1);
    loop {
        println!("connect     addr={} at={}", cfg.addr, utc(now_ms()));
        match run_session(&cfg, |e| log(&e, ppsd_out.as_deref(), hvsr_out.as_deref())) {
            Ok(r) => {
                backoff = Duration::from_secs(1);
                println!(
                    "session_end lines_ok={} checksum_errors={} parse_errors={} overlong={} ring_overflows={} blocks={}",
                    r.lines_ok, r.checksum_errors, r.parse_errors, r.overlong_lines, r.ring_overflows, r.blocks_processed
                );
                for (chan, c) in &r.continuity {
                    println!(
                        "continuity  chan={chan} packets={} samples={} gaps={} missing_samples={} overlaps={} completeness={:.6}",
                        c.packets, c.samples, c.gaps, c.missing_samples, c.overlaps, c.completeness()
                    );
                }
            }
            // An invalid setting (or address) fails the same way every
            // time, so report it once and stop instead of retrying.
            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
            Err(e) => eprintln!(
                "session_err addr={} error=\"{e}\" retry_in_s={}",
                cfg.addr,
                backoff.as_secs()
            ),
        }
        if once {
            return ExitCode::SUCCESS;
        }
        std::thread::sleep(backoff);
        backoff = (backoff * 2).min(Duration::from_secs(60));
    }
}

#[cfg(test)]
mod tests {
    use super::utc;

    #[test]
    fn utc_formatting() {
        assert_eq!(utc(0.0), "1970-01-01T00:00:00.000Z");
        assert_eq!(utc(951_782_400_000.0), "2000-02-29T00:00:00.000Z");
        assert_eq!(utc(1_795_763_567_516.0), "2026-11-27T07:12:47.516Z");
        assert_eq!(utc(-1.0), "1969-12-31T23:59:59.999Z");
    }
}
