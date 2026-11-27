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

/// What the mock station sends.
#[derive(Debug, Clone)]
pub struct MockStation {
    /// Channel codes, in Observer's order.
    pub channels: Vec<&'static str>,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Samples per channel per packet.
    pub packet_samples: usize,
    /// Number of packets to send.
    pub packets: usize,
    /// Timestamp of the first sample, Unix ms.
    pub start_ms: i64,
    /// Per-channel generators (same order as `channels`).
    pub synths: Vec<Synth>,
    /// Packet indices to skip entirely (simulated data gaps).
    pub skip_packets: Vec<usize>,
    /// Packet indices whose first line gets a corrupted checksum.
    pub corrupt_packets: Vec<usize>,
    /// Pause between packets (zero streams as fast as possible).
    pub pace: Duration,
}

impl MockStation {
    /// Serves exactly one client on `listener`, emulating Observer's
    /// Forwarder byte for byte. A realtime command from the client is
    /// accepted and ignored. Returns the number of lines written.
    pub fn serve_one(mut self, listener: &TcpListener) -> io::Result<u64> {
        let (mut sock, _) = listener.accept()?;
        sock.set_nodelay(true)?;
        sock.set_read_timeout(Some(Duration::from_millis(50)))?;
        let mut cmd = [0u8; 64];
        let _ = sock.read(&mut cmd);

        let mut buf = Vec::with_capacity(64 * 1024);
        let mut data = vec![0i32; self.packet_samples];
        let mut lines = 0u64;
        let period_ms = 1000.0 * self.packet_samples as f64 / f64::from(self.sample_rate);
        for p in 0..self.packets {
            buf.clear();
            let ts = self.start_ms + (p as f64 * period_ms).round() as i64;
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
            if !self.pace.is_zero() {
                std::thread::sleep(self.pace);
            }
        }
        sock.flush()?;
        Ok(lines)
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
