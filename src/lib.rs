//! Non-intrusive Rust companion for AnyShake Observer.
//!
//! Attaches to Observer's TCP Forwarder, moves parsed packets from a socket
//! reader thread to a DSP thread through a wait-free SPSC ring, audits
//! waveform continuity per channel, and runs a causal high-pass + mains-notch
//! conditioner feeding an STA/LTA trigger.
//!
//! Modules:
//! * [`forwarder`]: wire protocol parser, encoder and stream framer.
//! * [`ring`]: bounded SPSC ring buffer.
//! * [`continuity`]: gap / overlap audit from packet timestamps.
//! * [`filter`]: Butterworth and notch filters as second-order sections.
//! * [`trigger`]: classic and recursive STA/LTA, on/off hysteresis.
//! * [`pipeline`]: the two-thread station pipeline.
//! * [`spectral`]: FFT and Welch PSD equivalent to `matplotlib.mlab.psd`.
//! * [`response`]: instrument responses, including the E-C111G.
//! * [`ppsd`]: McNamara & Buland PPSD equivalent to ObsPy's `PPSD`.
//! * [`noise_models`]: Peterson (1993) NLNM / NHNM.
//! * [`synth`]: deterministic synthetic seismograms and a mock Observer.
//! * [`explorer`]: the Explorer's serial protocol v3 and a time-addressed
//!   test signal, for driving an unmodified Observer without hardware.
//! * [`hvsr`]: Nakamura H/V with Konno-Ohmachi smoothing and SESAME criteria.
//! * [`wal`]: crash-consistent circular write-ahead log.

#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

pub mod continuity;
pub mod explorer;
pub mod filter;
pub mod forwarder;
pub mod hvsr;
pub mod noise_models;
pub mod pipeline;
pub mod polarization;
pub mod ppsd;
pub mod response;
pub mod ring;
pub mod spectral;
pub mod station;
pub mod synth;
pub mod trigger;
pub mod uplink;
pub mod wal;
