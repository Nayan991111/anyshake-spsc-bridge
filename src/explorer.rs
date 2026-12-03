//! AnyShake Explorer serial protocol v3, as the device sends it and as
//! AnyShake Observer reads it, plus a time-addressable test signal.
//!
//! Wire format (firmware `User/Src/packet.c`, Observer
//! `internal/hardware/explorer/proto_v3*.go`):
//!
//! ```text
//! 01 FE | timestamp i64 LE (ms) | config u32 LE | variable u32 LE |
//! channel data (channel-major, little-endian) | xor u8 | EF 10
//! ```
//!
//! The checksum is the XOR of every byte from the first timestamp byte to
//! the last data byte. Observer finds a frame only when the *next* frame's
//! header arrives (`EF 10 01 FE`), so each frame is delivered one packet
//! interval after it is sent. [`Deframer`] and [`decode_packet`] reproduce
//! Observer's reader exactly, including that delay and its validity checks.
//!
//! Config word: bits 31..30 packet interval index, 29..27 sample rate index,
//! 26 GNSS time, then two bits per channel (channel 1 at 25..24, channel 8 at
//! 11..10; 0 disabled, 1 int16, 2 int24, 3 int32), and bits 9..0 select
//! which variables the firmware reports. One variable rides in each frame,
//! chosen by `(timestamp / 1000) % 10`: 0 device id, 1..3 latitude,
//! longitude, elevation (f32), 4 temperature (f32), 5 packet delay (µs from
//! the frame timestamp to transmission), 6 GNSS status.

use std::fmt;

/// Frame header.
pub const HEADER: [u8; 2] = [0x01, 0xFE];
/// Frame trailer.
pub const TRAILER: [u8; 2] = [0xEF, 0x10];
/// Bytes from the timestamp to the checksum inclusive, excluding channel data.
pub const PACKET_FIXED_LEN: usize = 8 + 4 + 4 + 1;
/// Largest read Observer accepts before giving up on a frame.
pub const OBSERVER_MAX_READ: usize = 2 + 8 + 4 + 4 + 32_000 + 1 + 2;
/// Packet intervals selectable in the config word, in milliseconds.
pub const PACKET_INTERVALS_MS: [u32; 4] = [100, 200, 500, 1000];
/// Sample rates selectable in the config word, in samples per second.
pub const SAMPLE_RATES: [u32; 8] = [10, 20, 50, 100, 200, 250, 500, 1000];
/// Value the firmware sends when it cannot measure the packet delay.
pub const DELAY_UNAVAILABLE: u32 = u32::MAX;

/// Variable-report enable bits (the low ten bits of the config word).
pub mod var {
    /// Device id, slot 0.
    pub const DEVICE_ID: u16 = 1 << 0;
    /// Latitude, slot 1.
    pub const LATITUDE: u16 = 1 << 1;
    /// Longitude, slot 2.
    pub const LONGITUDE: u16 = 1 << 2;
    /// Elevation, slot 3.
    pub const ELEVATION: u16 = 1 << 3;
    /// Temperature, slot 4.
    pub const TEMPERATURE: u16 = 1 << 4;
    /// Packet delay, slot 5.
    pub const PACKET_DELAY: u16 = 1 << 5;
    /// GNSS status, slot 6.
    pub const GNSS_STATUS: u16 = 1 << 6;
}

/// On-wire sample encoding of one channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleType {
    /// Two bytes, signed.
    Int16,
    /// Three bytes, signed (sign-extended by the reader).
    Int24,
    /// Four bytes, signed.
    Int32,
}

impl SampleType {
    fn code(self) -> u32 {
        match self {
            SampleType::Int16 => 1,
            SampleType::Int24 => 2,
            SampleType::Int32 => 3,
        }
    }

    fn from_code(c: u32) -> Option<Self> {
        match c & 3 {
            1 => Some(SampleType::Int16),
            2 => Some(SampleType::Int24),
            3 => Some(SampleType::Int32),
            _ => None,
        }
    }

    /// Bytes per sample.
    pub fn bytes(self) -> usize {
        self.code() as usize + 1
    }

    /// Inclusive range of representable values.
    pub fn range(self) -> (i32, i32) {
        match self {
            SampleType::Int16 => (i16::MIN.into(), i16::MAX.into()),
            SampleType::Int24 => (-(1 << 23), (1 << 23) - 1),
            SampleType::Int32 => (i32::MIN, i32::MAX),
        }
    }
}

/// Which sensors the firmware streams.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sensors {
    /// Geophones only: channels 1..3, int32.
    Geophone,
    /// Accelerometer only: channels 4..6, int16.
    Accelerometer,
    /// Both ("6D" mode): channels 1..3 int32 and 4..6 int16.
    Both,
}

/// Decoded or to-be-encoded device configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceConfig {
    /// Packet interval in ms; one of [`PACKET_INTERVALS_MS`].
    pub packet_interval_ms: u32,
    /// Samples per second; one of [`SAMPLE_RATES`].
    pub sample_rate: u32,
    /// Timestamps come from GNSS (true) or a free-running MCU clock.
    pub gnss: bool,
    /// Channel 1..8 encodings; `None` disables the channel.
    pub channels: [Option<SampleType>; 8],
    /// Variable-report enable bits, see [`var`].
    pub variables: u16,
}

/// A configuration the v3 word cannot express or Observer cannot read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigError {
    /// Interval not in [`PACKET_INTERVALS_MS`].
    PacketInterval(u32),
    /// Rate not in [`SAMPLE_RATES`].
    SampleRate(u32),
    /// Bits above bit 9 set.
    Variables(u16),
    /// No channel enabled.
    NoChannels,
    /// Channel data exceeds Observer's 32 000-byte read limit.
    TooLarge(usize),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::PacketInterval(v) => write!(f, "packet interval {v} ms not encodable"),
            ConfigError::SampleRate(v) => write!(f, "sample rate {v} SPS not encodable"),
            ConfigError::Variables(v) => write!(f, "variable bits {v:#x} exceed 10 bits"),
            ConfigError::NoChannels => write!(f, "no channel enabled"),
            ConfigError::TooLarge(n) => write!(f, "{n} data bytes exceed Observer's 32000"),
        }
    }
}

impl std::error::Error for ConfigError {}

impl DeviceConfig {
    /// The configuration firmware `dde90ce` reports: geophone channels as
    /// int32, accelerometer channels as int16, device id, temperature and
    /// packet delay always, and location plus GNSS status in GNSS mode.
    pub fn firmware(
        sensors: Sensors,
        sample_rate: u32,
        packet_interval_ms: u32,
        gnss: bool,
    ) -> Self {
        let mut channels = [None; 8];
        if sensors != Sensors::Accelerometer {
            channels[..3].copy_from_slice(&[Some(SampleType::Int32); 3]);
        }
        if sensors != Sensors::Geophone {
            channels[3..6].copy_from_slice(&[Some(SampleType::Int16); 3]);
        }
        let mut variables = var::DEVICE_ID | var::TEMPERATURE | var::PACKET_DELAY;
        if gnss {
            variables |= var::LATITUDE | var::LONGITUDE | var::ELEVATION | var::GNSS_STATUS;
        }
        DeviceConfig {
            packet_interval_ms,
            sample_rate,
            gnss,
            channels,
            variables,
        }
    }

    /// Encodes the 32-bit config word.
    pub fn word(&self) -> Result<u32, ConfigError> {
        let iv = PACKET_INTERVALS_MS
            .iter()
            .position(|&v| v == self.packet_interval_ms)
            .ok_or(ConfigError::PacketInterval(self.packet_interval_ms))?;
        let sr = SAMPLE_RATES
            .iter()
            .position(|&v| v == self.sample_rate)
            .ok_or(ConfigError::SampleRate(self.sample_rate))?;
        if self.variables >> 10 != 0 {
            return Err(ConfigError::Variables(self.variables));
        }
        if self.channels.iter().all(Option::is_none) {
            return Err(ConfigError::NoChannels);
        }
        if self.data_len() > 32_000 {
            return Err(ConfigError::TooLarge(self.data_len()));
        }
        let mut w = (iv as u32) << 30 | (sr as u32) << 27 | u32::from(self.gnss) << 26;
        for (i, ch) in self.channels.iter().enumerate() {
            w |= ch.map_or(0, SampleType::code) << (24 - 2 * i);
        }
        Ok(w | u32::from(self.variables))
    }

    /// Decodes a config word. Every word decodes: all indices are in range.
    pub fn from_word(w: u32) -> Self {
        let mut channels = [None; 8];
        for (i, ch) in channels.iter_mut().enumerate() {
            *ch = SampleType::from_code(w >> (24 - 2 * i));
        }
        DeviceConfig {
            packet_interval_ms: PACKET_INTERVALS_MS[(w >> 30) as usize & 3],
            sample_rate: SAMPLE_RATES[(w >> 27) as usize & 7],
            gnss: (w >> 26) & 1 == 1,
            channels,
            variables: (w & 0x3FF) as u16,
        }
    }

    /// Samples per channel per frame, computed as Observer does:
    /// `interval / (1000 / rate)` in integer arithmetic.
    pub fn chunk_len(&self) -> usize {
        (self.packet_interval_ms / (1000 / self.sample_rate)) as usize
    }

    /// Enabled channels as (1-based channel id, encoding), in wire order.
    pub fn enabled(&self) -> impl Iterator<Item = (usize, SampleType)> + '_ {
        self.channels
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.map(|t| (i + 1, t)))
    }

    /// Bytes of channel data per frame.
    pub fn data_len(&self) -> usize {
        self.enabled().map(|(_, t)| t.bytes()).sum::<usize>() * self.chunk_len()
    }

    /// Bytes per frame on the wire, header to trailer.
    pub fn frame_len(&self) -> usize {
        HEADER.len() + PACKET_FIXED_LEN + self.data_len() + TRAILER.len()
    }
}

/// GNSS receiver state reported in variable slot 6.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GnssStatus {
    /// PPS disciplining is active.
    pub locked: bool,
    /// Position fix valid.
    pub fix_valid: bool,
    /// NMEA time valid.
    pub time_valid: bool,
    /// Horizontal dilution of precision; `None` reports unavailable.
    pub hdop: Option<f32>,
    /// Satellites in use (saturates at 31).
    pub satellites: u8,
    /// Seconds since the last PPS edge; `None` reports no PPS yet.
    pub pps_age_s: Option<u16>,
}

impl GnssStatus {
    /// The status word, with the firmware's rounding and saturation.
    pub fn word(&self) -> u32 {
        let hdop = match self.hdop {
            Some(h) if (0.0..25.5).contains(&h) => (h * 10.0 + 0.5) as u32,
            _ => 0xFF,
        };
        u32::from(self.locked)
            | u32::from(self.fix_valid) << 1
            | u32::from(self.time_valid) << 2
            | hdop << 3
            | u32::from(self.satellites.min(31)) << 11
            | u32::from(self.pps_age_s.unwrap_or(u16::MAX)) << 16
    }
}

/// Slowly varying device facts carried one per frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Variables {
    /// Device id (Observer shows it as 8 hex digits).
    pub device_id: u32,
    /// Degrees.
    pub latitude: f32,
    /// Degrees.
    pub longitude: f32,
    /// Metres.
    pub elevation: f32,
    /// Degrees Celsius.
    pub temperature: f32,
    /// Receiver state.
    pub gnss: GnssStatus,
}

impl Variables {
    /// The variable word for a frame stamped `timestamp_ms`. Like the
    /// firmware, the slot's value is sent whether or not its enable bit is
    /// set. `packet_delay_us` is the time from the frame timestamp to
    /// transmission; `None` sends [`DELAY_UNAVAILABLE`].
    pub fn word(&self, timestamp_ms: i64, packet_delay_us: Option<u32>) -> u32 {
        match (timestamp_ms / 1000) % 10 {
            0 => self.device_id,
            1 => self.latitude.to_bits(),
            2 => self.longitude.to_bits(),
            3 => self.elevation.to_bits(),
            4 => self.temperature.to_bits(),
            5 => packet_delay_us.unwrap_or(DELAY_UNAVAILABLE),
            6 => self.gnss.word(),
            _ => 0,
        }
    }
}

/// Packet delay as the firmware encodes it: microseconds from the frame
/// timestamp to transmission, [`DELAY_UNAVAILABLE`] if negative or too large.
pub fn packet_delay_word(timestamp_ms: i64, sent_at_us: i64) -> u32 {
    let d = sent_at_us - timestamp_ms * 1000;
    if d < 0 || d >= i64::from(u32::MAX) {
        DELAY_UNAVAILABLE
    } else {
        d as u32
    }
}

/// Samples that do not fit the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodeError {
    /// Invalid configuration.
    Config(ConfigError),
    /// Wrong number of channel slices.
    ChannelCount {
        /// Enabled channels.
        expected: usize,
        /// Slices given.
        got: usize,
    },
    /// A channel slice has the wrong length.
    ChunkLength {
        /// 1-based channel id.
        channel: usize,
        /// Samples per channel per frame.
        expected: usize,
        /// Samples given.
        got: usize,
    },
    /// A sample does not fit the channel encoding.
    OutOfRange {
        /// 1-based channel id.
        channel: usize,
        /// Offending value.
        value: i32,
    },
}

impl From<ConfigError> for EncodeError {
    fn from(e: ConfigError) -> Self {
        EncodeError::Config(e)
    }
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for EncodeError {}

/// Appends one complete frame (header to trailer) to `out`. `data` holds one
/// slice per enabled channel, in channel order, each `chunk_len()` long.
pub fn encode_frame(
    out: &mut Vec<u8>,
    config: &DeviceConfig,
    timestamp_ms: i64,
    variable: u32,
    data: &[&[i32]],
) -> Result<(), EncodeError> {
    let word = config.word()?;
    let n = config.chunk_len();
    let expected = config.enabled().count();
    if data.len() != expected {
        return Err(EncodeError::ChannelCount {
            expected,
            got: data.len(),
        });
    }
    for ((id, t), d) in config.enabled().zip(data) {
        if d.len() != n {
            return Err(EncodeError::ChunkLength {
                channel: id,
                expected: n,
                got: d.len(),
            });
        }
        let (lo, hi) = t.range();
        if let Some(&v) = d.iter().find(|&&v| v < lo || v > hi) {
            return Err(EncodeError::OutOfRange {
                channel: id,
                value: v,
            });
        }
    }
    out.reserve(config.frame_len());
    out.extend_from_slice(&HEADER);
    let start = out.len();
    out.extend_from_slice(&timestamp_ms.to_le_bytes());
    out.extend_from_slice(&word.to_le_bytes());
    out.extend_from_slice(&variable.to_le_bytes());
    for ((_, t), d) in config.enabled().zip(data) {
        for &v in d.iter() {
            out.extend_from_slice(&v.to_le_bytes()[..t.bytes()]);
        }
    }
    let x = out[start..].iter().fold(0u8, |a, &b| a ^ b);
    out.push(x);
    out.extend_from_slice(&TRAILER);
    Ok(())
}

/// Observer's frame reader: bytes accumulate until they end with
/// `EF 10 01 FE`; everything before those four bytes is one packet.
#[derive(Debug)]
pub struct Deframer {
    buf: Vec<u8>,
}

/// What the reader produced after one byte.
#[derive(Debug, PartialEq, Eq)]
pub enum Deframed<'a> {
    /// Need more bytes.
    Pending,
    /// One packet: the bytes before the delimiter. The first packet of a
    /// stream still carries the leading header and fails validation, as in
    /// Observer.
    Packet(&'a [u8]),
    /// More than [`OBSERVER_MAX_READ`] bytes without a delimiter. Observer's
    /// reader stops (and the session reconnects) in this case.
    Overflow,
}

impl Default for Deframer {
    fn default() -> Self {
        Self::new()
    }
}

impl Deframer {
    /// Empty reader.
    pub fn new() -> Self {
        Deframer {
            buf: Vec::with_capacity(4096),
        }
    }

    /// Discards a partial packet (Observer does this on a read timeout).
    pub fn reset(&mut self) {
        self.buf.clear();
    }

    /// Feeds one byte.
    pub fn push(&mut self, b: u8) -> Deframed<'_> {
        if self
            .buf
            .ends_with(&[TRAILER[0], TRAILER[1], HEADER[0], HEADER[1]])
        {
            self.buf.clear();
        }
        self.buf.push(b);
        if self.buf.len() > OBSERVER_MAX_READ {
            self.buf.clear();
            return Deframed::Overflow;
        }
        let delim = [TRAILER[0], TRAILER[1], HEADER[0], HEADER[1]];
        if self.buf.ends_with(&delim) {
            let n = self.buf.len() - delim.len();
            Deframed::Packet(&self.buf[..n])
        } else {
            Deframed::Pending
        }
    }
}

/// One validated packet.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// Device timestamp, ms (UTC in GNSS mode, MCU clock otherwise).
    pub timestamp_ms: i64,
    /// Decoded config word.
    pub config: DeviceConfig,
    /// Raw variable word.
    pub variable: u32,
    /// Samples of each enabled channel, in channel order, paired with the
    /// 1-based channel id.
    pub channels: Vec<(usize, Vec<i32>)>,
}

/// Why Observer would reject a packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// Shorter than the 17 fixed bytes.
    Short(usize),
    /// XOR mismatch.
    Checksum {
        /// Byte received.
        got: u8,
        /// Byte computed.
        want: u8,
    },
    /// Length disagrees with the config word.
    Length {
        /// Bytes received.
        got: usize,
        /// Bytes the config word implies.
        want: usize,
    },
}

/// Validates and decodes one packet exactly as Observer's `processPacket`
/// and `getChannelData` do: length at least 17, XOR checksum, then exact
/// length for the advertised channels.
pub fn decode_packet(p: &[u8]) -> Result<Frame, DecodeError> {
    if p.len() < PACKET_FIXED_LEN {
        return Err(DecodeError::Short(p.len()));
    }
    let (body, last) = p.split_at(p.len() - 1);
    let want = body.iter().fold(0u8, |a, &b| a ^ b);
    if want != last[0] {
        return Err(DecodeError::Checksum { got: last[0], want });
    }
    let word = u32::from_le_bytes(p[8..12].try_into().expect("4 bytes"));
    let config = DeviceConfig::from_word(word);
    let need = PACKET_FIXED_LEN + config.data_len();
    if p.len() != need {
        return Err(DecodeError::Length {
            got: p.len(),
            want: need,
        });
    }
    let n = config.chunk_len();
    let mut off = 16;
    let mut channels = Vec::new();
    for (id, t) in config.enabled() {
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            let b = &p[off..off + t.bytes()];
            v.push(match t {
                SampleType::Int16 => i32::from(i16::from_le_bytes([b[0], b[1]])),
                SampleType::Int24 => i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8,
                SampleType::Int32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            });
            off += t.bytes();
        }
        channels.push((id, v));
    }
    Ok(Frame {
        timestamp_ms: i64::from_le_bytes(p[..8].try_into().expect("8 bytes")),
        config,
        variable: u32::from_le_bytes(p[12..16].try_into().expect("4 bytes")),
        channels,
    })
}

/// A deterministic test waveform addressed by absolute time.
///
/// The value of channel `c` at sample index `n` (sample time `n / rate`
/// seconds after the Unix epoch) is a pure function of `(seed, c, n)`, so any
/// copy of the data (Forwarder lines, SeedLink, the MiniSEED archive) can be
/// checked sample by sample without coordination. Only `+`, `-`, `*`, `/`,
/// `floor`, `round` and integer operations are used, all exactly specified
/// by IEEE 754, so every platform produces the same integers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TestSignal {
    /// Seed for the noise.
    pub seed: u64,
    /// Samples per second.
    pub sample_rate: u32,
    /// Noise standard deviation, counts, for int32 (geophone) channels.
    pub noise: f64,
    /// Tone amplitude, counts, for int32 channels.
    pub tone_amplitude: f64,
    /// Tone frequency in millihertz.
    pub tone_mhz: u32,
    /// An event begins every this many seconds (0 disables events).
    pub event_period_s: u32,
    /// Event peak amplitude, counts, for int32 channels.
    pub event_amplitude: f64,
    /// Scale applied to int16 (accelerometer) channels.
    pub accel_scale: f64,
}

/// Event burst frequency, millihertz.
const EVENT_MHZ: i128 = 5_000;
/// Event duration in seconds.
const EVENT_LEN_S: i64 = 12;

impl TestSignal {
    /// Default parameters for a given seed and rate: 2000-count noise, a
    /// 1 Hz 20 000-count tone, and a 5 Hz 400 000-count event every minute
    /// on the geophone channels; accelerometer channels at 1/100 scale.
    pub fn new(seed: u64, sample_rate: u32) -> Self {
        TestSignal {
            seed,
            sample_rate,
            noise: 2000.0,
            tone_amplitude: 20_000.0,
            tone_mhz: 1000,
            event_period_s: 60,
            event_amplitude: 400_000.0,
            accel_scale: 0.01,
        }
    }

    /// Sample `n` of 1-based channel `channel` encoded as `t`.
    pub fn value(&self, channel: usize, t: SampleType, n: i64) -> i32 {
        let fs = i128::from(self.sample_rate);
        let c = channel as u64;
        // Noise: Irwin-Hall sum of four uniforms, scaled to unit variance.
        let mut h = self.seed ^ c.wrapping_mul(0xD6E8_FEB8_6659_FD93) ^ (n as u64);
        let mut s = 0.0;
        for _ in 0..4 {
            h = splitmix64(h);
            s += (h >> 11) as f64 * (1.0 / (1u64 << 53) as f64);
        }
        let noise = (s - 2.0) * 1.732_050_807_568_877_2;
        // Tone, phase-shifted per channel so channels differ.
        let phase = cycle_fraction(i128::from(n) * i128::from(self.tone_mhz), fs * 1000)
            + 0.125 * (channel as f64 - 1.0);
        let tone = sin_cycles(phase);
        // Event: 5 Hz burst, linear 0.5 s rise, cubic decay to zero.
        let mut event = 0.0;
        if self.event_period_s > 0 {
            let period = i128::from(self.event_period_s) * fs;
            let k = i128::from(n).rem_euclid(period);
            let len = i128::from(EVENT_LEN_S) * fs;
            if k < len {
                let tau = k as f64 / fs as f64;
                let rise = if tau < 0.5 { tau / 0.5 } else { 1.0 };
                let x = 1.0 - tau / EVENT_LEN_S as f64;
                let env = rise * x * x * x;
                let ph = cycle_fraction(k * EVENT_MHZ, fs * 1000) + 0.25 * (channel as f64 - 1.0);
                event = env * sin_cycles(ph);
            }
        }
        let mut v = noise * self.noise + tone * self.tone_amplitude + event * self.event_amplitude;
        if t != SampleType::Int32 {
            v *= self.accel_scale;
        }
        let (lo, hi) = t.range();
        v.round().clamp(f64::from(lo), f64::from(hi)) as i32
    }

    /// Fills `out` with samples `n0, n0 + 1, ...`.
    pub fn fill(&self, channel: usize, t: SampleType, n0: i64, out: &mut [i32]) {
        for (i, o) in out.iter_mut().enumerate() {
            *o = self.value(channel, t, n0 + i as i64);
        }
    }
}

/// Packet timestamps relative to the sample grid, for the simulator and the
/// checks that read its samples back.
///
/// A real Explorer stamps a packet with its clock reading at the first
/// sample, truncated to milliseconds: off the sample grid by a constant
/// phase, and late by a varying fraction (truncation, read latency) that the
/// firmware bounds at 2 ms between packets (`PACKET_INTERVAL_TOLERANCE_MS`).
/// Here every stamp is the grid time plus `phase_ms` plus a lateness of 0 to
/// `jitter_ms`, a deterministic function of the packet number so that runs
/// repeat exactly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    /// Constant offset of every stamp from the sample grid, ms.
    pub phase_ms: i64,
    /// Largest lateness of a stamp, ms.
    pub jitter_ms: i64,
}

impl Timing {
    /// Checks that every stamp still names one sample at `rate` SPS (the
    /// lateness stays below one sample period).
    pub fn validate(&self, rate: u32) -> Result<(), String> {
        if rate == 0 || 1000 % rate != 0 {
            return Err(format!("{rate} SPS has no whole-millisecond period"));
        }
        let period = i64::from(1000 / rate);
        if !(0..period).contains(&self.jitter_ms) {
            return Err(format!(
                "jitter {} ms must be at least 0 and below the {period} ms period",
                self.jitter_ms
            ));
        }
        Ok(())
    }

    /// Stamp of packet `k` whose first sample lies on the grid at `grid_ms`.
    pub fn stamp(&self, grid_ms: i64, k: i64) -> i64 {
        let late = (splitmix64(k as u64 ^ 0x7469_6D69_6E67) % (self.jitter_ms as u64 + 1)) as i64;
        grid_ms + self.phase_ms + late
    }

    /// Index (since the epoch) of the sample a stamp belongs to at `rate`
    /// SPS, or `None` if the stamp is later than the jitter allows.
    pub fn sample_index(&self, stamp_ms: i64, rate: u32) -> Option<i64> {
        if rate == 0 || 1000 % rate != 0 {
            return None;
        }
        let period = i64::from(1000 / rate);
        let d = stamp_ms - self.phase_ms;
        (d.rem_euclid(period) <= self.jitter_ms).then(|| d.div_euclid(period))
    }
}

/// Checks Observer's output, block by block, against a [`TestSignal`].
///
/// Channel codes map to device channels by position, as in Observer's
/// `channel_codes` setting; channels 1..3 are int32 and 4..6 int16, as the
/// firmware sends them.
#[derive(Clone, Debug)]
pub struct SignalCheck {
    seed: u64,
    codes: Vec<String>,
    timing: Timing,
    /// Blocks checked.
    pub blocks: u64,
    /// Samples compared.
    pub samples: u64,
    /// Samples that differ from the signal.
    pub mismatches: u64,
    /// Blocks whose timestamp is further from the sample grid than the
    /// timing allows.
    pub off_grid: u64,
    /// Blocks from channel codes not in the list.
    pub unknown_channel: u64,
}

impl SignalCheck {
    /// Checker for `seed`, with Observer's channel codes in device order.
    pub fn new(seed: u64, codes: &[&str]) -> Self {
        SignalCheck {
            seed,
            codes: codes.iter().map(|c| (*c).to_owned()).collect(),
            timing: Timing::default(),
            blocks: 0,
            samples: 0,
            mismatches: 0,
            off_grid: 0,
            unknown_channel: 0,
        }
    }

    /// The same checker for a simulator run with phase and jitter.
    pub fn with_timing(mut self, timing: Timing) -> Self {
        self.timing = timing;
        self
    }

    /// Checks one block; returns the index of the first bad sample, if any.
    pub fn check(
        &mut self,
        channel: &str,
        timestamp_ms: i64,
        rate: u32,
        data: &[i32],
    ) -> Option<usize> {
        self.blocks += 1;
        let Some(pos) = self.codes.iter().position(|c| c == channel) else {
            self.unknown_channel += 1;
            return None;
        };
        let id = pos + 1;
        let t = if id <= 3 {
            SampleType::Int32
        } else {
            SampleType::Int16
        };
        let Some(n0) = self.timing.sample_index(timestamp_ms, rate) else {
            self.off_grid += 1;
            return Some(0);
        };
        let sig = TestSignal::new(self.seed, rate);
        let mut first = None;
        for (i, &v) in data.iter().enumerate() {
            self.samples += 1;
            if v != sig.value(id, t, n0 + i as i64) {
                self.mismatches += 1;
                first.get_or_insert(i);
            }
        }
        first
    }

    /// True when samples were compared and all matched.
    pub fn passed(&self) -> bool {
        self.samples > 0 && self.mismatches == 0 && self.off_grid == 0
    }
}

fn splitmix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// `(num mod den) / den` as an exactly rounded double.
fn cycle_fraction(num: i128, den: i128) -> f64 {
    num.rem_euclid(den) as f64 / den as f64
}

/// `sin(2 pi p)` from additions and multiplications only (absolute error
/// below 1e-7), so it is bit-identical on every IEEE 754 platform.
pub fn sin_cycles(p: f64) -> f64 {
    let mut p = p - p.floor();
    let mut sign = 1.0;
    if p >= 0.5 {
        p -= 0.5;
        sign = -1.0;
    }
    if p > 0.25 {
        p = 0.5 - p;
    }
    let x = p * std::f64::consts::TAU;
    let x2 = x * x;
    let poly = 1.0
        - x2 / 6.0 * (1.0 - x2 / 20.0 * (1.0 - x2 / 42.0 * (1.0 - x2 / 72.0 * (1.0 - x2 / 110.0))));
    sign * x * poly
}

#[cfg(test)]
mod tests {
    #[test]
    fn timing_stamps_map_back_to_their_sample() {
        use super::Timing;
        let t = Timing {
            phase_ms: 3,
            jitter_ms: 2,
        };
        assert!(t.validate(250).is_ok());
        assert!(Timing {
            phase_ms: 0,
            jitter_ms: 4
        }
        .validate(250)
        .is_err());
        let mut late = [0u32; 3];
        for k in 0..3000i64 {
            let n = 1_764_000_000_000 / 4 + k * 25;
            let stamp = t.stamp(n * 4, k);
            late[(stamp - n * 4 - 3) as usize] += 1;
            assert_eq!(t.sample_index(stamp, 250), Some(n), "packet {k}");
        }
        assert!(late.iter().all(|&c| c > 900), "lateness spread {late:?}");
        assert_eq!(t.sample_index(1_000_000_006, 250), None, "3 ms late");
        assert_eq!(Timing::default().sample_index(1_000, 250), Some(250));
        assert_eq!(Timing::default().sample_index(1_001, 250), None);
    }

    use super::*;

    #[test]
    fn firmware_6d_gnss_word_matches_hand_assembly() {
        // packet.c: interval 100 ms -> 0, 250 SPS -> 5, GNSS -> bit 26,
        // ch1..3 int32 (3), ch4..6 int16 (1), variable bits 0..6.
        let want =
            5u32 << 27 | 1 << 26 | 3 << 24 | 3 << 22 | 3 << 20 | 1 << 18 | 1 << 16 | 1 << 14 | 0x7F;
        let c = DeviceConfig::firmware(Sensors::Both, 250, 100, true);
        assert_eq!(c.word(), Ok(want));
        assert_eq!(c.chunk_len(), 25);
        assert_eq!(c.data_len(), 25 * (3 * 4 + 3 * 2));
        assert_eq!(DeviceConfig::from_word(want), c);
        // NTP mode drops location and GNSS status (bits 1, 2, 3, 6).
        let ntp = DeviceConfig::firmware(Sensors::Both, 250, 100, false);
        assert_eq!(ntp.word().unwrap() & 0x3FF, 0b011_0001);
    }

    #[test]
    fn every_word_round_trips() {
        let mut x = 0x1234_5678_9ABC_DEF0u64;
        for _ in 0..100_000 {
            x = splitmix64(x);
            let w = x as u32;
            let c = DeviceConfig::from_word(w);
            if c.channels.iter().any(Option::is_some) && c.data_len() <= 32_000 {
                assert_eq!(c.word(), Ok(w), "{w:#010x}");
            }
        }
    }

    #[test]
    fn encode_then_observer_decode() {
        let sig = TestSignal::new(7, 250);
        for sensors in [Sensors::Both, Sensors::Geophone, Sensors::Accelerometer] {
            for gnss in [true, false] {
                let c = DeviceConfig::firmware(sensors, 250, 100, gnss);
                let n = c.chunk_len();
                let data: Vec<Vec<i32>> = c
                    .enabled()
                    .map(|(id, t)| {
                        let mut v = vec![0; n];
                        sig.fill(id, t, 1000, &mut v);
                        v
                    })
                    .collect();
                let refs: Vec<&[i32]> = data.iter().map(Vec::as_slice).collect();
                let mut wire = Vec::new();
                for k in 0..3i64 {
                    encode_frame(&mut wire, &c, 1_795_800_000_000 + 100 * k, k as u32, &refs)
                        .unwrap();
                }
                assert_eq!(wire.len(), 3 * c.frame_len());
                let mut d = Deframer::new();
                let mut got = Vec::new();
                for &b in &wire {
                    if let Deframed::Packet(p) = d.push(b) {
                        got.push(decode_packet(p));
                    }
                }
                // The first packet carries the stream's leading header and
                // the last is not delimited yet, exactly as in Observer.
                assert_eq!(got.len(), 2);
                assert!(got[0].is_err());
                let f = got[1].as_ref().unwrap();
                assert_eq!(f.timestamp_ms, 1_795_800_000_100);
                assert_eq!(f.variable, 1);
                assert_eq!(f.config, c);
                for ((id, v), want) in f.channels.iter().zip(&data) {
                    assert_eq!(v, want, "channel {id}");
                }
            }
        }
    }

    #[test]
    fn corruption_and_misframing_are_rejected() {
        let c = DeviceConfig::firmware(Sensors::Both, 250, 100, true);
        let zeros = vec![0i32; c.chunk_len()];
        let refs = vec![zeros.as_slice(); 6];
        let mut f = Vec::new();
        encode_frame(&mut f, &c, 42, 0, &refs).unwrap();
        let body = &f[2..f.len() - 2];
        assert!(decode_packet(body).is_ok());
        let mut bad = body.to_vec();
        bad[40] ^= 0x10;
        assert!(matches!(
            decode_packet(&bad),
            Err(DecodeError::Checksum { .. })
        ));
        // A truncated packet whose checksum happens to match still fails on length.
        let mut short = body[..body.len() - 3].to_vec();
        let x = short[..short.len() - 1].iter().fold(0, |a, &b| a ^ b);
        *short.last_mut().unwrap() = x;
        assert!(matches!(
            decode_packet(&short),
            Err(DecodeError::Length { .. })
        ));
        assert_eq!(decode_packet(&body[..10]), Err(DecodeError::Short(10)));
    }

    #[test]
    fn encoder_rejects_what_the_wire_cannot_carry() {
        let c = DeviceConfig::firmware(Sensors::Accelerometer, 250, 100, true);
        let big = vec![40_000i32; 25];
        let ok = vec![0i32; 25];
        let mut out = Vec::new();
        assert_eq!(
            encode_frame(&mut out, &c, 0, 0, &[&ok, &ok, &big]),
            Err(EncodeError::OutOfRange {
                channel: 6,
                value: 40_000
            })
        );
        assert!(matches!(
            encode_frame(&mut out, &c, 0, 0, &[&ok, &ok]),
            Err(EncodeError::ChannelCount { .. })
        ));
        assert!(out.is_empty());
        // The largest v3 frame (8 x int32 x 1000 samples) is exactly
        // Observer's 32 000-byte limit, so every encodable word is readable.
        let mut max = DeviceConfig::firmware(Sensors::Both, 1000, 1000, true);
        max.channels = [Some(SampleType::Int32); 8];
        assert_eq!(max.data_len(), 32_000);
        assert!(max.word().is_ok());
        max.sample_rate = 777;
        assert_eq!(max.word(), Err(ConfigError::SampleRate(777)));
    }

    #[test]
    fn variable_slots_follow_the_firmware() {
        let v = Variables {
            device_id: 0x5349_4D31,
            latitude: 22.5,
            longitude: 88.25,
            elevation: 9.0,
            temperature: 31.5,
            gnss: GnssStatus {
                locked: true,
                fix_valid: true,
                time_valid: true,
                hdop: Some(0.94),
                satellites: 40,
                pps_age_s: Some(0),
            },
        };
        assert_eq!(v.word(10_000, None), 0x5349_4D31);
        assert_eq!(v.word(11_999, None), 22.5f32.to_bits());
        assert_eq!(v.word(15_000, Some(1234)), 1234);
        assert_eq!(v.word(15_000, None), DELAY_UNAVAILABLE);
        // hdop 0.94 -> 9, satellites saturate at 31.
        assert_eq!(v.word(16_000, None), 0b111 | 9 << 3 | 31 << 11);
        assert_eq!(v.word(17_000, None), 0);
        assert_eq!(packet_delay_word(1000, 1_000_000 + 7), 7);
        assert_eq!(packet_delay_word(1000, 999_999), DELAY_UNAVAILABLE);
        assert_eq!(packet_delay_word(1000, 999_995), DELAY_UNAVAILABLE);
        assert_eq!(packet_delay_word(0, i64::from(u32::MAX)), DELAY_UNAVAILABLE);
        assert_eq!(packet_delay_word(0, i64::from(u32::MAX) - 1), u32::MAX - 1);
    }

    #[test]
    fn signal_check_accepts_the_signal_and_nothing_else() {
        let codes = ["EHZ", "EHE", "EHN", "ENZ", "ENE", "ENN"];
        let s = TestSignal::new(5, 250);
        let mut c = SignalCheck::new(5, &codes);
        let t0 = 1_795_800_000_100i64;
        let mut v = vec![0; 25];
        s.fill(2, SampleType::Int32, t0 / 4, &mut v);
        assert_eq!(c.check("EHE", t0, 250, &v), None);
        s.fill(5, SampleType::Int16, t0 / 4, &mut v);
        assert_eq!(c.check("ENE", t0, 250, &v), None);
        assert!(c.passed());
        // Wrong channel, shifted by one sample, one flipped sample, off-grid time.
        assert_eq!(c.check("ENN", t0, 250, &v), Some(0));
        assert!(c.check("ENE", t0 + 4, 250, &v).is_some());
        v[7] += 1;
        assert_eq!(c.check("ENE", t0, 250, &v), Some(7));
        assert_eq!(c.check("ENE", t0 + 1, 250, &v), Some(0));
        assert_eq!(c.check("XYZ", t0, 250, &v), None);
        assert_eq!((c.off_grid, c.unknown_channel), (1, 1));
        assert!(!c.passed());
    }

    #[test]
    fn sin_cycles_is_accurate() {
        let mut worst = 0.0f64;
        for i in 0..100_000 {
            let p = i as f64 / 100_000.0 - 3.0;
            worst = worst.max((sin_cycles(p) - (p * std::f64::consts::TAU).sin()).abs());
        }
        assert!(worst < 1e-7, "{worst}");
    }

    #[test]
    fn test_signal_is_bounded_and_time_addressed() {
        let s = TestSignal::new(1, 250);
        let mut a = vec![0; 1000];
        s.fill(1, SampleType::Int32, 438_950_000_000, &mut a);
        for (i, &v) in a.iter().enumerate() {
            assert_eq!(v, s.value(1, SampleType::Int32, 438_950_000_000 + i as i64));
        }
        for n in (0..250 * 120).step_by(7) {
            let v = s.value(4, SampleType::Int16, n);
            assert!(v.abs() < 6000, "{v}");
        }
        // Channels differ, and an event raises the amplitude.
        assert_ne!(
            s.value(1, SampleType::Int32, 5),
            s.value(2, SampleType::Int32, 5)
        );
        let rms = |n0: i64| {
            let mut v = vec![0; 250];
            s.fill(1, SampleType::Int32, n0, &mut v);
            (v.iter().map(|&x| (x as f64).powi(2)).sum::<f64>() / 250.0).sqrt()
        };
        assert!(rms(250 * 60) > 5.0 * rms(250 * 30));
    }
}
