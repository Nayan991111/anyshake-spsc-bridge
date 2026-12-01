//! `anyshake-spsc-bridge`: attach to AnyShake Observer's TCP Forwarder and
//! report triggers, gaps and link statistics as one line per event.
//!
//! Runs until killed; reconnects with capped exponential backoff whenever
//! Observer restarts or the link drops.

use anyshake_spsc_bridge::pipeline::{run_session, Config, Event, RealtimeStatus};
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
  --once               exit after the first session instead of reconnecting
  -h, --help           show this help
";

fn parse_args() -> Result<(Config, bool), String> {
    let mut cfg = Config::default();
    let mut once = false;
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
            "--once" => once = true,
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown option '{other}'")),
        }
    }
    Ok((cfg, once))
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

fn log(event: &Event) {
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
    let (cfg, once) = match parse_args() {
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
        match run_session(&cfg, |e| log(&e)) {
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
