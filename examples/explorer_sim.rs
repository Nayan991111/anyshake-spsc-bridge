//! A software AnyShake Explorer: speaks serial protocol v3 over TCP so an
//! unmodified AnyShake Observer can run, archive and forward data with no
//! hardware attached. Point Observer's hardware endpoint at
//! `tcp://127.0.0.1:30100` with protocol `v3` and model `E-C111G`.
//!
//! ```text
//! cargo run --release --example explorer_sim -- [--port 30100] [--bind 127.0.0.1]
//!     [--sensors both|geophone|accelerometer] [--rate 250] [--interval 100]
//!     [--ntp] [--seed 1] [--phase-ms 0] [--jitter-ms 0]
//!     [--drop-every N] [--corrupt-every N] [--seconds S]
//! cargo run --release --example explorer_sim -- --verify FILE [--seed 1]
//!     [--phase-ms 0] [--jitter-ms 0]
//! ```
//!
//! Frames are byte-identical to the firmware's (`tests/explorer_firmware.rs`).
//! In GNSS mode (the default) timestamps are this computer's UTC clock,
//! standing in for GNSS time, and each frame is sent once its last sample
//! is due, with the measured send delay in variable slot 5 as the firmware
//! reports it. `--ntp` sends a free-running clock instead, so Observer
//! timestamps by NTP. `--phase-ms` and `--jitter-ms` stamp each frame off
//! the sample grid and up to that much late, as a real device does
//! ([`Timing`]); the checks take the same two flags. Samples come from
//! [`TestSignal`], a pure function of
//! (seed, channel, absolute sample index), so any copy of the data can be
//! checked exactly; `--verify` does that for decoded `data` lines.
//! The device id reads `53494D31` ("SIM1") in Observer, so simulated data
//! cannot be mistaken for a real station.

use anyshake_spsc_bridge::explorer::{
    encode_frame, packet_delay_word, DeviceConfig, GnssStatus, SampleType, Sensors, TestSignal,
    Timing, Variables,
};
use std::io::{self, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Opts {
    bind: String,
    port: u16,
    sensors: Sensors,
    rate: u32,
    interval: u32,
    gnss: bool,
    seed: u64,
    drop_every: u64,
    corrupt_every: u64,
    seconds: Option<u64>,
    verify: Option<String>,
    timing: Timing,
}

fn usage() -> ! {
    eprintln!(
        "usage: explorer_sim [--port P] [--bind ADDR] [--sensors both|geophone|accelerometer]\n\
         \x20                   [--rate SPS] [--interval MS] [--ntp] [--seed N]\n\
         \x20                   [--phase-ms MS] [--jitter-ms MS]\n\
         \x20                   [--drop-every N] [--corrupt-every N] [--seconds S]\n\
         \x20      explorer_sim --verify FILE [--seed N] [--phase-ms MS] [--jitter-ms MS]"
    );
    std::process::exit(2)
}

fn parse() -> Opts {
    let mut o = Opts {
        bind: "127.0.0.1".into(),
        port: 30100,
        sensors: Sensors::Both,
        rate: 250,
        interval: 100,
        gnss: true,
        seed: 1,
        drop_every: 0,
        corrupt_every: 0,
        seconds: None,
        verify: None,
        timing: Timing::default(),
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--ntp" {
            o.gnss = false;
            continue;
        }
        let v = args.next().unwrap_or_else(|| usage());
        let num = |v: &str| v.parse::<u64>().unwrap_or_else(|_| usage());
        match a.as_str() {
            "--bind" => o.bind = v,
            "--port" => o.port = num(&v) as u16,
            "--sensors" => {
                o.sensors = match v.as_str() {
                    "both" => Sensors::Both,
                    "geophone" => Sensors::Geophone,
                    "accelerometer" => Sensors::Accelerometer,
                    _ => usage(),
                }
            }
            "--rate" => o.rate = num(&v) as u32,
            "--interval" => o.interval = num(&v) as u32,
            "--seed" => o.seed = num(&v),
            "--drop-every" => o.drop_every = num(&v),
            "--corrupt-every" => o.corrupt_every = num(&v),
            "--seconds" => o.seconds = Some(num(&v)),
            "--verify" => o.verify = Some(v),
            "--phase-ms" => o.timing.phase_ms = v.parse().unwrap_or_else(|_| usage()),
            "--jitter-ms" => o.timing.jitter_ms = v.parse().unwrap_or_else(|_| usage()),
            _ => usage(),
        }
    }
    o
}

fn unix_us() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after 1970")
        .as_micros() as i64
}

fn sleep_until_us(t: i64) {
    let now = unix_us();
    if t > now {
        std::thread::sleep(Duration::from_micros((t - now) as u64));
    }
}

struct Stats {
    sent: u64,
    dropped: u64,
    corrupted: u64,
}

fn serve(mut s: TcpStream, o: &Opts, cfg: &DeviceConfig, started: Instant) -> io::Result<Stats> {
    s.set_nodelay(true)?;
    let sig = TestSignal::new(o.seed, o.rate);
    let iv = i64::from(o.interval);
    let period = i64::from(1000 / o.rate);
    let n = cfg.chunk_len();
    let vars = Variables {
        device_id: 0x5349_4D31,
        latitude: 0.0,
        longitude: 0.0,
        elevation: 0.0,
        temperature: 30.0,
        gnss: GnssStatus {
            locked: true,
            fix_valid: true,
            time_valid: true,
            hdop: Some(0.9),
            satellites: 12,
            pps_age_s: Some(0),
        },
    };
    // GNSS mode stamps frames with UTC; NTP mode with a free-running clock
    // whose zero is arbitrary. `offset` maps that clock to UTC for pacing.
    let now = unix_us() / 1000;
    let (first_ts, offset) = if o.gnss {
        ((now / iv - 1) * iv, 0)
    } else {
        let mcu = 1_000_000 + started.elapsed().as_millis() as i64;
        let mcu = mcu / iv * iv;
        (mcu, now / iv * iv - iv - mcu)
    };
    let mut bufs: Vec<(usize, SampleType, Vec<i32>)> =
        cfg.enabled().map(|(id, t)| (id, t, vec![0; n])).collect();
    let mut frame = Vec::with_capacity(cfg.frame_len());
    let mut st = Stats {
        sent: 0,
        dropped: 0,
        corrupted: 0,
    };
    let deadline = o.seconds.map(|s| Instant::now() + Duration::from_secs(s));
    let mut last_log = Instant::now();
    for k in 0i64.. {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            break;
        }
        let grid = first_ts + k * iv;
        // All samples of [grid, grid + interval) exist at grid + interval.
        sleep_until_us((grid + offset + iv) * 1000);
        for (id, t, b) in bufs.iter_mut() {
            sig.fill(*id, *t, grid / period, b);
        }
        let ts = o.timing.stamp(grid, k);
        let k1 = k as u64 + 1;
        if o.drop_every > 0 && k1 % o.drop_every == 0 {
            st.dropped += 1;
            continue;
        }
        let delay = packet_delay_word(ts, unix_us() - offset * 1000);
        let refs: Vec<&[i32]> = bufs.iter().map(|(_, _, b)| b.as_slice()).collect();
        frame.clear();
        encode_frame(&mut frame, cfg, ts, vars.word(ts, Some(delay)), &refs)
            .expect("test signal fits the frame");
        if o.corrupt_every > 0 && k1 % o.corrupt_every == 0 {
            frame[20] ^= 0x01; // a data byte; the checksum no longer matches
            st.corrupted += 1;
        }
        s.write_all(&frame)?;
        st.sent += 1;
        if last_log.elapsed() >= Duration::from_secs(10) {
            last_log = Instant::now();
            eprintln!(
                "explorer_sim: {} frames sent ({} dropped, {} corrupted on purpose)",
                st.sent, st.dropped, st.corrupted
            );
        }
    }
    Ok(st)
}

/// Checks `data <channel> <type> <timestamp_ms> <rate> <values...>` lines
/// (as written by `tools/observer_v3`) against the test signal.
fn verify(path: &str, seed: u64, timing: Timing) -> ! {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
        eprintln!("{path}: {e}");
        std::process::exit(2)
    });
    let (mut lines, mut samples, mut bad) = (0u64, 0u64, 0u64);
    for l in text.lines().filter(|l| l.starts_with("data ")) {
        let f: Vec<&str> = l.split(' ').collect();
        let id: usize = f[1].parse().expect("channel");
        let t = match f[2] {
            "int16" => SampleType::Int16,
            "int24" => SampleType::Int24,
            _ => SampleType::Int32,
        };
        let ts: i64 = f[3].parse().expect("timestamp");
        let rate: u32 = f[4].parse().expect("rate");
        let sig = TestSignal::new(seed, rate);
        lines += 1;
        let Some(n0) = timing.sample_index(ts, rate) else {
            bad += 1;
            eprintln!("timestamp {ts} is further from the sample grid than {timing:?} allows");
            continue;
        };
        for (i, v) in f[5..].iter().enumerate() {
            let got: i32 = v.parse().expect("sample");
            let want = sig.value(id, t, n0 + i as i64);
            samples += 1;
            if got != want {
                bad += 1;
                if bad <= 5 {
                    eprintln!("channel {id} t={ts} sample {i}: got {got}, want {want}");
                }
            }
        }
    }
    println!("verify: {lines} channel blocks, {samples} samples, {bad} mismatches");
    std::process::exit(if bad == 0 && samples > 0 { 0 } else { 1 })
}

fn main() {
    let o = parse();
    if let Some(p) = &o.verify {
        verify(p, o.seed, o.timing);
    }
    let cfg = DeviceConfig::firmware(o.sensors, o.rate, o.interval, o.gnss);
    if let Err(e) = cfg.word() {
        eprintln!("explorer_sim: {e}");
        std::process::exit(2);
    }
    if o.interval % (1000 / o.rate) != 0 || 1000 % o.rate != 0 {
        eprintln!("explorer_sim: the interval must hold a whole number of samples");
        std::process::exit(2);
    }
    if let Err(e) = o.timing.validate(o.rate) {
        eprintln!("explorer_sim: {e}");
        std::process::exit(2);
    }
    let listener = TcpListener::bind((o.bind.as_str(), o.port)).unwrap_or_else(|e| {
        eprintln!("explorer_sim: cannot listen on {}:{}: {e}", o.bind, o.port);
        std::process::exit(1)
    });
    eprintln!(
        "explorer_sim: listening on {}:{}; {:?} at {} SPS, {} ms frames, {} time, seed {}, stamps +{} ms and up to {} ms late",
        o.bind,
        o.port,
        o.sensors,
        o.rate,
        o.interval,
        if o.gnss { "GNSS (system UTC)" } else { "NTP" },
        o.seed,
        o.timing.phase_ms,
        o.timing.jitter_ms
    );
    let started = Instant::now();
    for conn in listener.incoming() {
        let s = match conn {
            Ok(s) => s,
            Err(e) => {
                eprintln!("explorer_sim: accept: {e}");
                continue;
            }
        };
        let peer = s.peer_addr().map(|a| a.to_string()).unwrap_or_default();
        eprintln!("explorer_sim: {peer} connected");
        let ended = serve(s, &o, &cfg, started);
        match ended {
            Ok(st) => {
                eprintln!(
                    "explorer_sim: done, {} frames sent ({} dropped, {} corrupted on purpose)",
                    st.sent, st.dropped, st.corrupted
                );
                if o.seconds.is_some() {
                    return;
                }
            }
            Err(e) => eprintln!("explorer_sim: {peer} disconnected ({e})"),
        }
    }
}
