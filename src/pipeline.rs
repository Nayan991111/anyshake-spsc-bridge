//! Two-thread station pipeline.
//!
//! ```text
//! Observer Forwarder --TCP--> reader thread --SPSC ring--> DSP thread --> events
//!                             (frame, parse,               (continuity audit,
//!                              checksum, push)              HP + mains notch,
//!                                                           STA/LTA, hysteresis)
//! ```
//!
//! The reader never waits on the DSP thread: Observer disconnects a client
//! whose subscription queue overflows, so a full ring is counted as an
//! overflow and the block is dropped rather than stalling the socket.

use crate::continuity::{Continuity, ContinuityTracker};
use crate::filter::{butterworth, mains_notches, Band, Sos};
use crate::forwarder::{parse_line, Frame, LineFramer, ParseError, CMD_REALTIME_ON};
use crate::hvsr::{HvsrLiveConfig, HvsrReport, HvsrStream};
use crate::ppsd::{PpsdConfig, PpsdStream};
use crate::response::Response;
use crate::ring::{self, Consumer, Producer};
use crate::trigger::{ClassicStaLta, Hysteresis, Transition};
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// Largest packet the pipeline accepts, in samples per channel.
/// One-second events at 1000 SPS fit.
pub const MAX_SAMPLES: usize = 1024;
/// Ring capacity in blocks: about 40 s of 6-channel realtime traffic.
pub const RING_BLOCKS: usize = 256;
/// Longest Forwarder line accepted, in bytes.
pub const MAX_LINE: usize = 16 * 1024;

/// One parsed channel packet as it travels through the ring.
#[derive(Clone, Copy)]
pub struct Block {
    code: [u8; 8],
    code_len: u8,
    /// UTC time of the first sample, Unix ms.
    pub t0_ms: i64,
    /// Sample rate in SPS.
    pub fs: u32,
    /// Valid samples in `data`.
    pub len: u16,
    /// Raw counts.
    pub data: [i32; MAX_SAMPLES],
}

impl Block {
    fn empty() -> Self {
        Self {
            code: [0; 8],
            code_len: 0,
            t0_ms: 0,
            fs: 0,
            len: 0,
            data: [0; MAX_SAMPLES],
        }
    }

    /// SEED channel code.
    pub fn channel(&self) -> &str {
        core::str::from_utf8(&self.code[..usize::from(self.code_len)]).unwrap_or("?")
    }

    /// Valid samples.
    pub fn samples(&self) -> &[i32] {
        &self.data[..usize::from(self.len)]
    }
}

/// Detector and conditioning settings.
#[derive(Debug, Clone)]
pub struct Config {
    /// Observer Forwarder address, e.g. `127.0.0.1:30000`.
    pub addr: String,
    /// Ask Observer for per-packet (realtime) events instead of 1 s events.
    pub realtime: bool,
    /// Channels that run the trigger; continuity is audited on all channels.
    pub trigger_channels: Vec<String>,
    /// STA window in seconds.
    pub sta_s: f64,
    /// LTA window in seconds.
    pub lta_s: f64,
    /// Trigger-on ratio.
    pub on: f64,
    /// Trigger-off ratio.
    pub off: f64,
    /// High-pass corner in Hz (causal Butterworth).
    pub highpass_hz: f64,
    /// High-pass order.
    pub highpass_order: usize,
    /// Mains frequency to notch, with harmonics below Nyquist.
    pub mains_hz: Option<f64>,
    /// Notch quality factor.
    pub notch_q: f64,
    /// Channels that get a live PPSD (empty: none). Each needs an `?H?`
    /// (velocity) or `?N?` (acceleration) code to select the E-C111G
    /// response, and holds one window of samples as `f64`.
    pub ppsd_channels: Vec<String>,
    /// PPSD window, overlap, smoothing and histogram settings.
    pub ppsd: PpsdConfig,
    /// Channels for live H/V as [north, east, vertical], e.g. EHN, EHE, EHZ
    /// (`None`: off). The three must share one instrument response, which
    /// then cancels in the ratio.
    pub hvsr_channels: Option<[String; 3]>,
    /// H/V window, report and spectral settings.
    pub hvsr: HvsrLiveConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            addr: format!("127.0.0.1:{}", crate::forwarder::DEFAULT_PORT),
            realtime: true,
            trigger_channels: vec!["EHZ".into()],
            sta_s: 1.0,
            lta_s: 10.0,
            on: 3.5,
            off: 1.5,
            highpass_hz: 0.5,
            highpass_order: 4,
            mains_hz: Some(50.0),
            notch_q: 30.0,
            ppsd_channels: Vec::new(),
            ppsd: PpsdConfig::default(),
            hvsr_channels: None,
            hvsr: HvsrLiveConfig::default(),
        }
    }
}

/// Something the DSP thread reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Trigger opened.
    TriggerOn {
        /// Channel code.
        channel: String,
        /// Onset time, Unix ms.
        at_ms: f64,
        /// The ratio was already above the on threshold at the first sample
        /// where it exists (end of warm-up after a connect, gap or rate
        /// change): the event began earlier, so `at_ms` is only an upper
        /// bound on the true onset. Not flagged: onsets shortly after that
        /// sample, which can also be late if the event began during warm-up.
        censored: bool,
    },
    /// Trigger closed.
    TriggerOff {
        /// Channel code.
        channel: String,
        /// Onset time, Unix ms.
        on_ms: f64,
        /// Last sample at or above the off threshold, Unix ms.
        off_ms: f64,
        /// Largest STA/LTA ratio while open.
        peak_ratio: f64,
        /// The onset was censored, see [`Event::TriggerOn`].
        censored: bool,
    },
    /// Samples missing before a packet.
    Gap {
        /// Channel code.
        channel: String,
        /// Start of the packet after the gap, Unix ms.
        at_ms: i64,
        /// Missing samples.
        samples: i64,
    },
    /// Samples received twice.
    Overlap {
        /// Channel code.
        channel: String,
        /// Start of the repeated packet, Unix ms.
        at_ms: i64,
        /// Repeated samples.
        samples: i64,
    },
    /// Verdict on whether Observer honoured the realtime request.
    Realtime(RealtimeStatus),
    /// One PPSD window: smoothed PSD in dB re 1 (m/s²)²/Hz, as ObsPy's
    /// `PPSD` computes it, over a window of contiguous samples.
    Ppsd {
        /// Channel code.
        channel: String,
        /// Time of the window's first sample, Unix ms.
        start_ms: i64,
        /// Period of each value, seconds (shared by all windows).
        periods_s: Arc<[f64]>,
        /// Smoothed PSD per period bin, dB.
        psd_db: Vec<f32>,
    },
    /// One H/V report with its SESAME assessment.
    Hvsr(Box<HvsrReport>),
}

/// Whether Observer honoured `AT+REALTIME=1`, judged from packet sizes.
///
/// Observer's normal bus always emits exactly `sample_rate` samples per
/// channel per event. The realtime bus emits one device packet per event,
/// which is shorter than a second unless the Explorer's packet interval is
/// set to 1000 ms. Packet sizes alone therefore prove the switch, but can
/// never prove its absence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RealtimeStatus {
    /// A packet shorter than one second arrived; only the realtime bus
    /// produces those.
    Confirmed {
        /// Samples per channel in that packet.
        samples_per_packet: u16,
    },
    /// Three consecutive one-second packets and none shorter: the request
    /// was ignored, or the device packet interval is 1000 ms.
    Unconfirmed,
}

/// Packets of one second seen before reporting [`RealtimeStatus::Unconfirmed`].
/// Observer subscribes a client to the normal bus before reading its command,
/// so the first event may legitimately be a one-second one.
const REALTIME_GRACE_PACKETS: u32 = 3;

#[derive(Debug, Default)]
struct RealtimeCheck {
    channel: Option<String>,
    full_seconds: u32,
    verdict: Option<RealtimeStatus>,
}

impl RealtimeCheck {
    /// Updates from one block; returns a verdict when it first appears or
    /// changes from unconfirmed to confirmed.
    fn observe(&mut self, block: &Block) -> Option<RealtimeStatus> {
        if matches!(self.verdict, Some(RealtimeStatus::Confirmed { .. })) {
            return None;
        }
        let channel = self
            .channel
            .get_or_insert_with(|| block.channel().to_owned());
        if channel != block.channel() {
            return None;
        }
        if u32::from(block.len) < block.fs {
            let v = RealtimeStatus::Confirmed {
                samples_per_packet: block.len,
            };
            self.verdict = Some(v);
            return Some(v);
        }
        self.full_seconds += 1;
        if self.verdict.is_none() && self.full_seconds >= REALTIME_GRACE_PACKETS {
            self.verdict = Some(RealtimeStatus::Unconfirmed);
            return self.verdict;
        }
        None
    }
}

/// Counters shared by both threads.
#[derive(Debug, Default)]
pub struct Stats {
    /// Bytes read from the socket.
    pub bytes: AtomicU64,
    /// Lines parsed successfully.
    pub lines_ok: AtomicU64,
    /// Lines with a checksum mismatch.
    pub checksum_errors: AtomicU64,
    /// Lines rejected for any other reason.
    pub parse_errors: AtomicU64,
    /// Lines longer than the framer buffer.
    pub overlong_lines: AtomicU64,
    /// Blocks dropped because the ring was full.
    pub ring_overflows: AtomicU64,
    /// Blocks processed by the DSP thread.
    pub blocks_processed: AtomicU64,
}

/// End-of-run summary.
#[derive(Debug, Clone)]
pub struct Report {
    /// Final counter values: ok, checksum, parse, overlong, overflow, processed.
    pub lines_ok: u64,
    /// Checksum mismatches.
    pub checksum_errors: u64,
    /// Other parse errors.
    pub parse_errors: u64,
    /// Overlong lines.
    pub overlong_lines: u64,
    /// Ring overflows.
    pub ring_overflows: u64,
    /// Blocks processed.
    pub blocks_processed: u64,
    /// Continuity audit per channel.
    pub continuity: BTreeMap<String, ContinuityTracker>,
    /// Realtime verdict; `None` if realtime was not requested or too little
    /// data arrived to decide.
    pub realtime: Option<RealtimeStatus>,
}

/// UTC time of sample `index` within a contiguous segment that started at
/// sample `base.0` with timestamp `base.1` ms.
fn index_to_ms(base: (u64, i64), fs: u32, index: u64) -> f64 {
    base.1 as f64 + (index - base.0) as f64 * 1000.0 / f64::from(fs)
}

struct ChannelState {
    fs: u32,
    conditioner: Option<Sos>,
    detector: Option<(ClassicStaLta, Hysteresis)>,
    continuity: ContinuityTracker,
    index: u64,
    segment_base: (u64, i64),
    /// Index of the first sample with a ratio in the current segment.
    first_ratio: Option<u64>,
    open: Option<Open>,
}

/// An open trigger.
#[derive(Clone, Copy)]
struct Open {
    on_ms: f64,
    peak: f64,
    censored: bool,
}

impl ChannelState {
    fn new(cfg: &Config, code: &str, fs: u32) -> io::Result<Self> {
        let fsf = f64::from(fs);
        let triggers = cfg.trigger_channels.iter().any(|c| c == code);
        let invalid =
            |e: &dyn std::fmt::Display| io::Error::new(io::ErrorKind::InvalidInput, e.to_string());
        let (conditioner, detector) = if triggers {
            let mut sections =
                butterworth(cfg.highpass_order, Band::HighPass, cfg.highpass_hz, fsf)
                    .map_err(|e| invalid(&e))?;
            if let Some(m) = cfg.mains_hz {
                sections.extend(mains_notches(m, cfg.notch_q, fsf).map_err(|e| invalid(&e))?);
            }
            let nsta = (cfg.sta_s * fsf).round() as usize;
            let nlta = (cfg.lta_s * fsf).round() as usize;
            let sta = ClassicStaLta::new(nsta, nlta).map_err(|e| invalid(&e))?;
            let hyst = Hysteresis::new(cfg.on, cfg.off).map_err(|e| invalid(&e))?;
            (Some(Sos::new(sections)), Some((sta, hyst)))
        } else {
            (None, None)
        };
        Ok(Self {
            fs,
            conditioner,
            detector,
            continuity: ContinuityTracker::default(),
            index: 0,
            segment_base: (0, 0),
            first_ratio: None,
            open: None,
        })
    }

    /// Ends the current contiguous segment: closes any open trigger at the
    /// last good sample and restarts filters and detector warm-up.
    fn break_segment(&mut self, code: &str, sink: &mut dyn FnMut(Event)) {
        let (base, fs) = (self.segment_base, self.fs);
        if let Some((sta, hyst)) = self.detector.as_mut() {
            if let Some(t) = hyst.finish() {
                let o = self.open.take().expect("hysteresis open implies Open");
                sink(Event::TriggerOff {
                    channel: code.into(),
                    on_ms: o.on_ms,
                    off_ms: index_to_ms(base, fs, t.off),
                    peak_ratio: o.peak,
                    censored: o.censored,
                });
            }
            sta.reset();
        }
        self.first_ratio = None;
        if let Some(c) = self.conditioner.as_mut() {
            c.reset();
        }
    }

    /// Audits continuity and runs the trigger; returns the continuity verdict.
    fn process(&mut self, block: &Block, sink: &mut dyn FnMut(Event)) -> Continuity {
        let code = block.channel();
        let verdict = self
            .continuity
            .observe(block.t0_ms, block.fs, usize::from(block.len));
        match verdict {
            Continuity::Contiguous | Continuity::Unresolvable => {}
            Continuity::First | Continuity::RateChange => {
                self.segment_base = (self.index, block.t0_ms);
            }
            Continuity::Gap { samples } => {
                sink(Event::Gap {
                    channel: code.into(),
                    at_ms: block.t0_ms,
                    samples,
                });
                self.break_segment(code, sink);
                self.segment_base = (self.index, block.t0_ms);
            }
            Continuity::Overlap { samples } => {
                sink(Event::Overlap {
                    channel: code.into(),
                    at_ms: block.t0_ms,
                    samples,
                });
                return verdict; // never feed repeated samples to the detector
            }
        }

        let Some(cond) = self.conditioner.as_mut() else {
            self.index += u64::from(block.len);
            return verdict;
        };
        let (sta, hyst) = self
            .detector
            .as_mut()
            .expect("detector exists with conditioner");
        for &raw in block.samples() {
            let i = self.index;
            self.index += 1;
            let y = cond.process(f64::from(raw));
            let ratio = sta.update(y);
            if ratio.is_some() && self.first_ratio.is_none() {
                self.first_ratio = Some(i);
            }
            if let (Some(r), Some(o)) = (ratio, self.open.as_mut()) {
                o.peak = o.peak.max(r);
            }
            match hyst.update(i, ratio) {
                None => {}
                Some(Transition::On(on)) => {
                    let at_ms = index_to_ms(self.segment_base, self.fs, on);
                    let censored = Some(on) == self.first_ratio;
                    self.open = Some(Open {
                        on_ms: at_ms,
                        peak: ratio.unwrap_or(0.0),
                        censored,
                    });
                    sink(Event::TriggerOn {
                        channel: code.into(),
                        at_ms,
                        censored,
                    });
                }
                Some(Transition::Off(t)) => {
                    let o = self.open.take().expect("hysteresis open implies Open");
                    sink(Event::TriggerOff {
                        channel: code.into(),
                        on_ms: o.on_ms,
                        off_ms: index_to_ms(self.segment_base, self.fs, t.off),
                        peak_ratio: o.peak,
                        censored: o.censored,
                    });
                }
            }
        }
        verdict
    }
}

fn reader_loop(
    mut sock: TcpStream,
    mut tx: Producer<Block, RING_BLOCKS>,
    stats: &Stats,
    dsp: &thread::Thread,
    stop: Option<&AtomicBool>,
) -> io::Result<()> {
    let mut framer = LineFramer::new(MAX_LINE);
    let mut block = Block::empty();
    loop {
        if stop.is_some_and(|s| s.load(Ordering::Relaxed)) {
            return Ok(());
        }
        let spare = framer.spare();
        debug_assert!(!spare.is_empty(), "framer is drained after every read");
        let n = match sock.read(spare) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                ) =>
            {
                continue
            }
            Err(e) => return Err(e),
        };
        framer.commit(n);
        stats.bytes.fetch_add(n as u64, Ordering::Relaxed);
        let mut pushed = false;
        while let Some(frame) = framer.next_frame() {
            let line = match frame {
                Frame::Line(l) => l,
                Frame::Overlong => {
                    stats.overlong_lines.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
            };
            match parse_line(line, &mut block.data) {
                Ok(p) => {
                    let code = p.header.channel.as_bytes();
                    let k = code.len().min(block.code.len());
                    block.code[..k].copy_from_slice(&code[..k]);
                    block.code_len = k as u8;
                    block.t0_ms = p.header.timestamp_ms;
                    block.fs = p.header.sample_rate;
                    block.len = p.len as u16;
                    stats.lines_ok.fetch_add(1, Ordering::Relaxed);
                    if tx.push(block).is_err() {
                        stats.ring_overflows.fetch_add(1, Ordering::Relaxed);
                    }
                    pushed = true;
                }
                Err(ParseError::ChecksumMismatch { .. }) => {
                    stats.checksum_errors.fetch_add(1, Ordering::Relaxed);
                }
                Err(_) => {
                    stats.parse_errors.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        if pushed {
            dsp.unpark();
        }
    }
}

/// Hands a block to its channel, creating the channel on first sight. On a
/// sample-rate change the open trigger is closed at its last sample and the
/// filters restart at the new rate, while the continuity totals carry on.
fn route(
    channels: &mut BTreeMap<String, ChannelState>,
    cfg: &Config,
    block: &Block,
    sink: &mut dyn FnMut(Event),
) -> io::Result<Continuity> {
    let code = block.channel();
    match channels.get_mut(code) {
        None => {
            channels.insert(code.to_owned(), ChannelState::new(cfg, code, block.fs)?);
        }
        Some(state) if state.fs != block.fs => {
            state.break_segment(code, sink);
            let continuity = std::mem::take(&mut state.continuity);
            *state = ChannelState::new(cfg, code, block.fs)?;
            state.continuity = continuity;
        }
        Some(_) => {}
    }
    Ok(channels
        .get_mut(code)
        .expect("present")
        .process(block, sink))
}

/// Work for the PPSD thread.
enum PpsdMsg {
    /// Discard the partial window of a channel (gap, rate change).
    Reset(String),
    /// Contiguous samples of a channel.
    Samples {
        channel: String,
        t0_ms: i64,
        fs: u32,
        data: Vec<i32>,
    },
}

/// The E-C111G response for a channel, chosen by its SEED instrument code.
fn response_for(code: &str) -> Result<Response, String> {
    match code.as_bytes().get(1) {
        Some(b'H') => Ok(Response::e_c111g_velocity()),
        Some(b'N') => Ok(Response::e_c111g_acceleration()),
        _ => Err(format!(
            "PPSD channel {code}: instrument code must be H (velocity) or N (acceleration)"
        )),
    }
}

/// Computes PPSD windows off the DSP thread, so a window (61 ms on an M4,
/// unmeasured on a station SBC) never delays triggering or fills the ring.
/// Stops at the first error, which it reports.
fn ppsd_worker(cfg: &PpsdConfig, rx: Receiver<PpsdMsg>, tx: Sender<Result<Event, String>>) {
    let mut streams: BTreeMap<String, (PpsdStream, Arc<[f64]>)> = BTreeMap::new();
    for msg in rx {
        match msg {
            PpsdMsg::Reset(channel) => {
                if let Some((s, _)) = streams.get_mut(&channel) {
                    s.reset();
                }
            }
            PpsdMsg::Samples {
                channel,
                t0_ms,
                fs,
                data,
            } => {
                let stale = streams
                    .get(&channel)
                    .map_or(true, |(s, _)| s.sample_rate() != f64::from(fs));
                if stale {
                    let made = response_for(&channel).and_then(|r| {
                        PpsdStream::new(f64::from(fs), &r, cfg)
                            .map_err(|e| format!("PPSD channel {channel} at {fs} SPS: {e}"))
                    });
                    match made {
                        Ok(s) => {
                            let periods: Arc<[f64]> = s.ppsd().period_centers().into();
                            streams.insert(channel.clone(), (s, periods));
                        }
                        Err(e) => {
                            let _ = tx.send(Err(e));
                            return;
                        }
                    }
                }
                let (s, periods) = streams.get_mut(&channel).expect("created above");
                for (start_ms, psd_db) in s.push_timed(t0_ms, &data) {
                    let ev = Event::Ppsd {
                        channel: channel.clone(),
                        start_ms,
                        periods_s: Arc::clone(periods),
                        psd_db,
                    };
                    if tx.send(Ok(ev)).is_err() {
                        return;
                    }
                }
            }
        }
    }
}

/// Work for the H/V thread: a block of one component (0 north, 1 east,
/// 2 vertical), marked transient if a trigger was open during it.
struct HvsrMsg {
    comp: usize,
    t0_ms: i64,
    fs: u32,
    data: Vec<i32>,
    transient: bool,
}

/// Computes H/V windows off the DSP thread. Stops at the first error.
fn hvsr_worker(cfg: &HvsrLiveConfig, rx: Receiver<HvsrMsg>, tx: Sender<Result<Event, String>>) {
    let mut st = match HvsrStream::new(cfg) {
        Ok(s) => s,
        Err(e) => {
            let _ = tx.send(Err(format!("HVSR: {e}")));
            return;
        }
    };
    for m in rx {
        match st.push(m.comp, m.t0_ms, m.fs, &m.data, m.transient) {
            Ok(Some(r)) => {
                if tx.send(Ok(Event::Hvsr(Box::new(r)))).is_err() {
                    return;
                }
            }
            Ok(None) => {}
            Err(e) => {
                let _ = tx.send(Err(format!("HVSR: {e}")));
                return;
            }
        }
    }
}

fn dsp_loop(
    cfg: &Config,
    mut rx: Consumer<Block, RING_BLOCKS>,
    stats: &Stats,
    done: &AtomicBool,
    tap: Option<&(dyn Fn(&Block) + Sync)>,
    sink: &mut dyn FnMut(Event),
) -> io::Result<(BTreeMap<String, ContinuityTracker>, Option<RealtimeStatus>)> {
    let mut channels: BTreeMap<String, ChannelState> = BTreeMap::new();
    let mut realtime = RealtimeCheck::default();
    let ppsd_on = !cfg.ppsd_channels.is_empty();
    let deliver = |r: Result<Event, String>, sink: &mut dyn FnMut(Event)| match r {
        Ok(e) => {
            sink(e);
            Ok(())
        }
        Err(e) => Err(io::Error::new(io::ErrorKind::InvalidInput, e)),
    };
    thread::scope(|s| -> io::Result<()> {
        let (to_worker, work) = mpsc::channel();
        let (to_hvsr, hvsr_work) = mpsc::channel::<HvsrMsg>();
        let (results, from_worker) = mpsc::channel();
        if ppsd_on {
            let tx = results.clone();
            s.spawn(|| ppsd_worker(&cfg.ppsd, work, tx));
        }
        if cfg.hvsr_channels.is_some() {
            let tx = results.clone();
            s.spawn(|| hvsr_worker(&cfg.hvsr, hvsr_work, tx));
        }
        drop(results); // the workers hold the only senders
        loop {
            match rx.pop() {
                Some(block) => {
                    if let Some(t) = tap {
                        t(&block);
                    }
                    if cfg.realtime {
                        if let Some(v) = realtime.observe(&block) {
                            sink(Event::Realtime(v));
                        }
                    }
                    let mut triggered = false;
                    let verdict = route(&mut channels, cfg, &block, &mut |e: Event| {
                        triggered |=
                            matches!(e, Event::TriggerOn { .. } | Event::TriggerOff { .. });
                        sink(e)
                    })?;
                    let code = block.channel();
                    if let Some(hc) = &cfg.hvsr_channels {
                        if let Some(comp) = hc.iter().position(|c| c == code) {
                            if !matches!(verdict, Continuity::Overlap { .. }) {
                                // SESAME anti-triggering: a window is rejected
                                // if any trigger was open while it was recorded.
                                let transient =
                                    triggered || channels.values().any(|c| c.open.is_some());
                                let _ = to_hvsr.send(HvsrMsg {
                                    comp,
                                    t0_ms: block.t0_ms,
                                    fs: block.fs,
                                    data: block.samples().to_vec(),
                                    transient,
                                });
                            }
                        }
                    }
                    if ppsd_on && cfg.ppsd_channels.iter().any(|c| c == code) {
                        let restart = matches!(
                            verdict,
                            Continuity::First | Continuity::Gap { .. } | Continuity::RateChange
                        );
                        if restart {
                            let _ = to_worker.send(PpsdMsg::Reset(code.to_owned()));
                        }
                        // Repeated samples never enter a window; unresolvable
                        // continuity (above 500 SPS) is treated as contiguous,
                        // as the trigger path does.
                        if !matches!(verdict, Continuity::Overlap { .. }) {
                            let _ = to_worker.send(PpsdMsg::Samples {
                                channel: code.to_owned(),
                                t0_ms: block.t0_ms,
                                fs: block.fs,
                                data: block.samples().to_vec(),
                            });
                        }
                    }
                    stats.blocks_processed.fetch_add(1, Ordering::Relaxed);
                }
                None => {
                    if done.load(Ordering::Acquire) && rx.is_empty() {
                        break;
                    }
                    thread::park_timeout(Duration::from_millis(20));
                }
            }
            while let Ok(r) = from_worker.try_recv() {
                deliver(r, sink)?;
            }
        }
        // Let the workers finish every window already complete, in order.
        drop(to_worker);
        drop(to_hvsr);
        for r in from_worker.iter() {
            deliver(r, sink)?;
        }
        Ok(())
    })?;
    for (code, st) in channels.iter_mut() {
        st.break_segment(code, sink);
    }
    let continuity = channels
        .into_iter()
        .map(|(k, v)| (k, v.continuity))
        .collect();
    Ok((continuity, realtime.verdict))
}

/// Optional additions to a session.
#[derive(Default, Clone, Copy)]
pub struct Hooks<'a> {
    /// Called on the DSP thread with every parsed block, in stream order,
    /// before it is routed (e.g. to spool it for an uplink).
    pub tap: Option<&'a (dyn Fn(&Block) + Sync)>,
    /// Ends the session, as if Observer had closed it, within
    /// [`READ_POLL`] of being set.
    pub stop: Option<&'a AtomicBool>,
}

/// Longest a blocked read waits before the session checks for a stop.
pub const READ_POLL: Duration = Duration::from_millis(250);

/// Connects once, processes the stream until Observer closes it, and
/// returns the run summary. Every event is passed to `sink` on the DSP
/// thread in stream order.
pub fn run_session<F>(cfg: &Config, sink: F) -> io::Result<Report>
where
    F: FnMut(Event) + Send,
{
    run_session_with(cfg, Hooks::default(), sink)
}

/// [`run_session`] with [`Hooks`].
pub fn run_session_with<F>(cfg: &Config, hooks: Hooks<'_>, mut sink: F) -> io::Result<Report>
where
    F: FnMut(Event) + Send,
{
    let mut sock = TcpStream::connect(&cfg.addr)?;
    sock.set_nodelay(true)?;
    sock.set_read_timeout(Some(READ_POLL))?;
    if cfg.realtime {
        sock.write_all(CMD_REALTIME_ON)?;
    }
    let (tx, rx) = ring::channel::<Block, RING_BLOCKS>();
    let stats = Arc::new(Stats::default());
    let done = Arc::new(AtomicBool::new(false));

    // If the DSP thread fails (an invalid setting for the stream's sample
    // rate), shut the socket so the reader stops instead of counting
    // overflows forever on a stream that never ends.
    let shut = sock.try_clone()?;
    let (continuity, realtime) = thread::scope(|s| -> io::Result<_> {
        let dsp = s.spawn(|| {
            let r = dsp_loop(cfg, rx, &stats, &done, hooks.tap, &mut sink);
            if r.is_err() {
                let _ = shut.shutdown(Shutdown::Both);
            }
            r
        });
        let reader_result = reader_loop(sock, tx, &stats, dsp.thread(), hooks.stop);
        done.store(true, Ordering::Release);
        dsp.thread().unpark();
        let out = dsp.join().expect("DSP thread panicked")?;
        reader_result?;
        Ok(out)
    })?;

    let get = |c: &AtomicU64| c.load(Ordering::Relaxed);
    Ok(Report {
        lines_ok: get(&stats.lines_ok),
        checksum_errors: get(&stats.checksum_errors),
        parse_errors: get(&stats.parse_errors),
        overlong_lines: get(&stats.overlong_lines),
        ring_overflows: get(&stats.ring_overflows),
        blocks_processed: get(&stats.blocks_processed),
        continuity,
        realtime,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(code: &str, fs: u32, len: u16) -> Block {
        let mut b = Block::empty();
        b.code[..code.len()].copy_from_slice(code.as_bytes());
        b.code_len = code.len() as u8;
        b.fs = fs;
        b.len = len;
        b
    }

    #[test]
    fn one_second_event_before_the_switch_does_not_count_as_failure() {
        // Observer subscribes to the normal bus first, so a 1 s event may
        // precede the realtime packets.
        let mut c = RealtimeCheck::default();
        assert_eq!(c.observe(&block("EHZ", 250, 250)), None);
        assert_eq!(
            c.observe(&block("EHZ", 250, 25)),
            Some(RealtimeStatus::Confirmed {
                samples_per_packet: 25
            })
        );
        assert_eq!(
            c.observe(&block("EHZ", 250, 250)),
            None,
            "confirmed is final"
        );
    }

    #[test]
    fn unconfirmed_after_grace_then_upgrades_on_a_short_packet() {
        let mut c = RealtimeCheck::default();
        assert_eq!(c.observe(&block("EHZ", 250, 250)), None);
        assert_eq!(c.observe(&block("EHZ", 250, 250)), None);
        assert_eq!(
            c.observe(&block("EHZ", 250, 250)),
            Some(RealtimeStatus::Unconfirmed)
        );
        assert_eq!(c.observe(&block("EHZ", 250, 250)), None, "reported once");
        assert_eq!(
            c.observe(&block("EHZ", 250, 50)),
            Some(RealtimeStatus::Confirmed {
                samples_per_packet: 50
            })
        );
    }

    #[test]
    fn rate_change_closes_the_trigger_and_keeps_continuity_totals() {
        let cfg = Config {
            mains_hz: None,
            ..Config::default()
        };
        let mut channels = BTreeMap::new();
        let mut events = Vec::new();
        let mut sink = |e: Event| events.push(e);
        let mut t = 0i64;
        let mut send = |chs: &mut BTreeMap<String, ChannelState>,
                        fs: u32,
                        amp: i32,
                        sink: &mut dyn FnMut(Event)| {
            let mut b = block("EHZ", fs, (fs / 10) as u16);
            for (i, v) in b.data[..usize::from(b.len)].iter_mut().enumerate() {
                *v = if i % 2 == 0 { amp } else { -amp };
            }
            b.t0_ms = t;
            t += 100;
            route(chs, &cfg, &b, sink).unwrap();
        };
        for _ in 0..150 {
            send(&mut channels, 250, 10, &mut sink); // 15 s quiet
        }
        for _ in 0..5 {
            send(&mut channels, 250, 10_000, &mut sink); // loud: trigger opens
        }
        for _ in 0..10 {
            send(&mut channels, 100, 10, &mut sink); // rate changes mid-trigger
        }
        let ons = events
            .iter()
            .filter(|e| matches!(e, Event::TriggerOn { .. }))
            .count();
        let offs = events
            .iter()
            .filter(|e| matches!(e, Event::TriggerOff { .. }))
            .count();
        assert_eq!((ons, offs), (1, 1), "{events:?}");
        let c = &channels["EHZ"].continuity;
        assert_eq!((c.packets, c.samples), (165, 155 * 25 + 10 * 10));
        assert_eq!(channels["EHZ"].fs, 100);
    }

    /// An event already under way when the LTA fills must be flagged:
    /// its reported onset is the end of warm-up, not the event start.
    #[test]
    fn onset_at_end_of_warm_up_is_censored_and_later_ones_are_not() {
        let cfg = Config {
            mains_hz: None,
            ..Config::default()
        };
        let mut channels = BTreeMap::new();
        let mut events = Vec::new();
        let mut sink = |e: Event| events.push(e);
        let mut t = 0i64;
        let mut send =
            |chs: &mut BTreeMap<String, ChannelState>, amp: i32, sink: &mut dyn FnMut(Event)| {
                let mut b = block("EHZ", 250, 25);
                for (i, v) in b.data[..25].iter_mut().enumerate() {
                    *v = if i % 2 == 0 { amp } else { -amp };
                }
                b.t0_ms = t;
                t += 100;
                route(chs, &cfg, &b, sink).unwrap();
            };
        // Quiet for 9.5 s, loud across the end of warm-up (10 s), quiet,
        // then a second loud burst at 40 s.
        for k in 0..600 {
            let loud = (95..140).contains(&k) || (400..420).contains(&k);
            send(&mut channels, if loud { 20_000 } else { 10 }, &mut sink);
        }
        let ons: Vec<(f64, bool)> = events
            .iter()
            .filter_map(|e| match e {
                Event::TriggerOn {
                    at_ms, censored, ..
                } => Some((*at_ms, *censored)),
                _ => None,
            })
            .collect();
        assert_eq!(ons.len(), 2, "{events:?}");
        assert!(ons[0].1, "first onset sits at the end of warm-up");
        assert!((ons[0].0 - 9996.0).abs() < 1.0, "{ons:?}");
        assert!(!ons[1].1);
        assert!(ons[1].0 >= 40_000.0 && ons[1].0 < 40_200.0, "{ons:?}");
        let offs: Vec<bool> = events
            .iter()
            .filter_map(|e| match e {
                Event::TriggerOff { censored, .. } => Some(*censored),
                _ => None,
            })
            .collect();
        assert_eq!(offs, vec![true, false]);
    }

    #[test]
    fn only_the_first_channel_seen_is_counted() {
        // Six lines per event must count as one packet, not six.
        let mut c = RealtimeCheck::default();
        for _ in 0..2 {
            for code in ["EHZ", "EHE", "EHN", "ENZ", "ENE", "ENN"] {
                assert_eq!(c.observe(&block(code, 250, 250)), None);
            }
        }
        assert_eq!(
            c.observe(&block("EHZ", 250, 250)),
            Some(RealtimeStatus::Unconfirmed)
        );
    }
}
