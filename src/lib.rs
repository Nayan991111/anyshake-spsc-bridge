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
//! * [`synth`]: deterministic synthetic seismograms and a mock Observer.

#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]

pub mod continuity;
pub mod filter;
pub mod forwarder;
pub mod pipeline;
pub mod ring;
pub mod synth;
pub mod trigger;
