//! Deterministic synthetic seismograms and a mock AnyShake Observer.
//!
//! Used for hardware-in-the-loop style tests before the instrument is
//! installed, and for cross-language reference checks: `tools/gen_reference.py`
//! reimplements [`XorShift64Star`] and [`Synth::sample`] bit for bit.

use crate::forwarder::{encode_line, Header};
use core::f64::consts::PI;
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::time::Duration;

/// xorshift64* generator (Vigna, 2016). Deterministic across platforms.
#[derive(Debug, Clone)]
pub struct XorShift64Star(u64);

impl XorShift64Star {
    /// Seeds the generator; a zero seed is replaced by a fixed constant.
    pub fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    /// Next 64-bit output.
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `[0, 1)` with 53 bits of resolution.
    pub fn uniform(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }

    /// Approximately Gaussian, zero mean, unit variance (Irwin-Hall, n = 4).
    pub fn noise(&mut self) -> f64 {
        let s = self.uniform() + self.uniform() + self.uniform() + self.uniform();
        (s - 2.0) * 3.0f64.sqrt()
    }
}

/// A decaying sinusoidal wavelet standing in for an earthquake arrival.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Arrival {
    /// Onset time in seconds from the start of the trace.
    pub onset_s: f64,
    /// Peak amplitude in counts.
    pub amplitude: f64,
    /// Dominant frequency in Hz.
    pub freq_hz: f64,
    /// Exponential decay time constant in seconds.
    pub decay_s: f64,
}

/// One synthetic channel: Gaussian background plus arrivals, rounded to counts.
#[derive(Debug, Clone)]
pub struct Synth {
    rng: XorShift64Star,
    /// Sample rate in Hz.
    pub fs: f64,
    /// Background noise standard deviation in counts.
    pub noise_counts: f64,
    /// Arrivals to superimpose.
    pub arrivals: Vec<Arrival>,
    index: u64,
}

impl Synth {
    /// Creates a generator.
    pub fn new(seed: u64, fs: f64, noise_counts: f64, arrivals: Vec<Arrival>) -> Self {
        Self {
            rng: XorShift64Star::new(seed),
            fs,
            noise_counts,
            arrivals,
            index: 0,
        }
    }

    /// Next sample in counts.
    pub fn sample(&mut self) -> i32 {
        let t = self.index as f64 / self.fs;
        self.index += 1;
        let mut x = self.noise_counts * self.rng.noise();
        for a in &self.arrivals {
            if t >= a.onset_s {
                let dt = t - a.onset_s;
                x += a.amplitude * (-dt / a.decay_s).exp() * (2.0 * PI * a.freq_hz * dt).sin();
            }
        }
        (x + 0.5).floor().clamp(i32::MIN as f64, i32::MAX as f64) as i32
    }

    /// Fills `out` with consecutive samples.
    pub fn fill(&mut self, out: &mut [i32]) {
        out.iter_mut().for_each(|v| *v = self.sample());
    }
}

/// How the mock treats the client's realtime command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandHandling {
    /// As Observer 1b42816: one `read()`, switched only if the bytes are
    /// exactly `AT+REALTIME=1\r\n`.
    Observer,
    /// Never switches, whatever the client sends.
    Ignore,
}

/// What the mock station sends.
#[derive(Debug, Clone)]
pub struct MockStation {
    /// Channel codes, in Observer's order.
    pub channels: Vec<&'static str>,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Samples per channel per device packet, used once the client has
    /// switched to realtime. Without the switch, events carry exactly one
    /// second (`sample_rate` samples), as Observer's normal bus does.
    pub realtime_samples: usize,
    /// Seconds of data to send.
    pub seconds: usize,
    /// Timestamp of the first sample, Unix ms.
    pub start_ms: i64,
    /// Each packet is stamped up to this many ms late, a deterministic
    /// function of the packet number, as a real device's clock reads are
    /// (see [`crate::explorer::Timing`]); 0 stamps exactly.
    pub late_ms: i64,
    /// Per-channel generators (same order as `channels`).
    pub synths: Vec<Synth>,
    /// Packet indices (in the active mode) to skip entirely (data gaps).
    pub skip_packets: Vec<usize>,
    /// Packet indices whose first line gets a corrupted checksum.
    pub corrupt_packets: Vec<usize>,
    /// Multiple of real time to stream at; `0.0` sends as fast as possible.
    /// Pacing sleeps one packet duration divided by `speed` after each packet.
    pub speed: f64,
    /// Realtime command handling.
    pub command: CommandHandling,
}

impl MockStation {
    /// Serves exactly one client on `listener`, emulating Observer's
    /// Forwarder byte for byte. Returns `(lines written, realtime active)`.
    ///
    /// Observer subscribes a new client to the normal bus and only switches
    /// when it reads the command; this mock waits up to 200 ms for the
    /// command before sending anything, so no 1 s event precedes the switch.
    pub fn serve_one(mut self, listener: &TcpListener) -> io::Result<(u64, bool)> {
        let (mut sock, _) = listener.accept()?;
        sock.set_nodelay(true)?;
        sock.set_read_timeout(Some(Duration::from_millis(200)))?;
        let mut cmd = [0u8; 64];
        let n = sock.read(&mut cmd).unwrap_or(0);
        let realtime = self.command == CommandHandling::Observer
            && &cmd[..n] == crate::forwarder::CMD_REALTIME_ON;

        let samples = if realtime {
            self.realtime_samples
        } else {
            self.sample_rate as usize
        };
        let packets = self.seconds * self.sample_rate as usize / samples;
        let mut buf = Vec::with_capacity(64 * 1024);
        let mut data = vec![0i32; samples];
        let mut lines = 0u64;
        let period_ms = 1000.0 * samples as f64 / f64::from(self.sample_rate);
        for p in 0..packets {
            buf.clear();
            let grid = self.start_ms + (p as f64 * period_ms).round() as i64;
            let ts = crate::explorer::Timing {
                phase_ms: 0,
                jitter_ms: self.late_ms,
            }
            .stamp(grid, p as i64);
            for (c, code) in self.channels.iter().enumerate() {
                self.synths[c].fill(&mut data);
                let h = Header {
                    channel_id: c as u32 + 1,
                    network: "AS",
                    station: "SHAKE",
                    location: "00",
                    channel: code,
                    timestamp_ms: ts,
                    sample_rate: self.sample_rate,
                };
                encode_line(&mut buf, &h, &data);
                if c == 0 && self.corrupt_packets.contains(&p) {
                    // Line ends "...,*XX\r\n": flip the checksum's low hex digit.
                    let n = buf.len();
                    buf[n - 3] = if buf[n - 3] == b'0' { b'1' } else { b'0' };
                }
            }
            if self.skip_packets.contains(&p) {
                continue;
            }
            sock.write_all(&buf)?;
            lines += self.channels.len() as u64;
            if self.speed > 0.0 {
                std::thread::sleep(Duration::from_secs_f64(period_ms / 1000.0 / self.speed));
            }
        }
        sock.flush()?;
        Ok((lines, realtime))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generator_is_deterministic() {
        let mut a = XorShift64Star::new(42);
        let mut b = XorShift64Star::new(42);
        for _ in 0..1000 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    /// The mock must accept and reject exactly what Observer 1b42816 does
    /// (anyshake/observer#45): one read, exact CRLF command.
    #[test]
    fn mock_switches_only_on_observers_exact_command() {
        use std::io::{BufRead, BufReader};
        use std::net::TcpStream;
        let cases: [(&[&[u8]], bool); 4] = [
            (&[b"AT+REALTIME=1\r\n"], true),
            (&[b"AT+REALTIME", b"=1\r\n"], false),
            (&[b"AT+REALTIME=1\n"], false),
            (&[b"AT+REALTIME=0\r\nAT+REALTIME=1\r\n"], false),
        ];
        for (writes, expect_realtime) in cases {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let mock = MockStation {
                channels: vec!["EHZ"],
                sample_rate: 250,
                realtime_samples: 25,
                seconds: 1,
                start_ms: 0,
                late_ms: 0,
                synths: vec![Synth::new(1, 250.0, 10.0, vec![])],
                skip_packets: vec![],
                corrupt_packets: vec![],
                speed: 0.0,
                command: CommandHandling::Observer,
            };
            let server = std::thread::spawn(move || mock.serve_one(&listener).unwrap());
            let mut c = TcpStream::connect(addr).unwrap();
            c.set_nodelay(true).unwrap();
            for w in writes {
                c.write_all(w).unwrap();
                std::thread::sleep(Duration::from_millis(30));
            }
            let mut first = String::new();
            BufReader::new(&c).read_line(&mut first).unwrap();
            let (_, realtime) = server.join().unwrap();
            assert_eq!(realtime, expect_realtime, "{writes:?}");
            let mut out = [0i32; 300];
            let p = crate::forwarder::parse_line(first.as_bytes(), &mut out).unwrap();
            assert_eq!(p.len, if expect_realtime { 25 } else { 250 }, "{writes:?}");
        }
    }

    #[test]
    fn noise_has_unit_variance() {
        let mut r = XorShift64Star::new(7);
        let n = 200_000;
        let (mut s, mut s2) = (0.0, 0.0);
        for _ in 0..n {
            let v = r.noise();
            s += v;
            s2 += v * v;
        }
        let mean = s / n as f64;
        let var = s2 / n as f64 - mean * mean;
        assert!(mean.abs() < 0.01, "mean {mean}");
        assert!((var - 1.0).abs() < 0.01, "variance {var}");
    }
}
