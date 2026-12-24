# ⚡ anyshake-spsc-bridge

### **Non-Intrusive Rust Companion for AnyShake Observer: Lock-Free SPSC Ingestion, Verified STA/LTA Triggering an ObsPy-Equivalent PPSD Engine (NLNM/NHNM) and SESAME-Assessed HVSR for the 0.5-27 Hz Passband, and Crash-Consistent Store-and-Forward Across Link Outages; Polarization Gating on a Dated Build Schedule**

![Platform](https://img.shields.io/badge/PLATFORM-ARM64_LINUX_%7C_APPLE_SILICON-black?style=for-the-badge&logo=linux)
![Rust](https://img.shields.io/badge/RUST-1.75%2B-orange?style=for-the-badge&logo=rust)
![Passband](https://img.shields.io/badge/PASSBAND-0.5--27_Hz_%7C_6--CH-008080?style=for-the-badge)
![STA/LTA](https://img.shields.io/badge/STA%2FLTA-O%281%29_PER_SAMPLE_%7C_NO_PER--SAMPLE_ALLOCATION-brightgreen?style=for-the-badge)
![Status](https://img.shields.io/badge/STATUS-v0.8.2_STORE_AND_FORWARD_%2B_LIVE_PPSD_%2B_HVSR%2C_VERIFIED_ON_THE_OFFICIAL_OBSERVER_RELEASE_%7C_AWAITING_HARDWARE-orange?style=for-the-badge)
![License](https://img.shields.io/badge/LICENSE-MIT-blue?style=for-the-badge)
[![CI](https://github.com/Nayan991111/anyshake-spsc-bridge/actions/workflows/ci.yml/badge.svg)](https://github.com/Nayan991111/anyshake-spsc-bridge/actions/workflows/ci.yml)
[![DOI](https://zenodo.org/badge/DOI/10.5281/zenodo.24899033.svg)](https://doi.org/10.5281/zenodo.24899033)

> **Deployment Status:** `v0.8.2: Forwarder ingestion, continuity audit, trigger path, live PPSD and live HVSR with the SESAME criteria, each verified against AnyShake Observer, SciPy or ObsPy; a crash-safe log that delivers every block to a remote sink across link outages, 0 records lost through the official Observer v4.12.0 release on a firmware-exact Explorer simulator, sample-exact on Linux and Apple silicon`. *AnyShake Explorer (E-C111G) evaluation unit cleared Indian customs on 3 Dec 2026 and reached the station on 9 Dec 2026; Phase 1 station commissioning and the 10-day baseline evaluation agreed with the AnyShake Team are under way ([commissioning log](docs/station/commissioning-log.md)).*

`anyshake-spsc-bridge` is an optional, **downstream companion daemon** written in **Rust** for the [**AnyShake Project**](https://anyshake.org/) by SensePlex Limited. It attaches to **AnyShake Observer's TCP Forwarder Service** on `127.0.0.1` and **does not modify, replace or duplicate** any Observer service (SeedLink, Archiver, MiniSEED, QuakeSense, TCP Forwarder, Nexus). Observer remains the core station server. This crate adds four capabilities on top of it. Each is either built and verified today or on a dated build schedule with a stated acceptance test ([engineering schedule](#engineering-schedule)); nothing is reported as done before its test passes:

1. **Streaming site-quality certification:** McNamara & Buland PPSD against Peterson's NLNM/NHNM, and Nakamura HVSR, computed live instead of through offline MiniSEED export and ObsPy scripts. *PPSD: built, runs live in the daemon, bit-identical to ObsPy in the configurations tested (100 SPS and 250 SPS, 600 s windows). HVSR: built (milestone M1, done 2 Dec 2026), live in the daemon, equal to hvsrpy to about 1e-14 window by window with identical SESAME verdicts.*
2. **6-channel polarization gating** of STA/LTA candidates, to suppress urban and structural false triggers. *Milestone M3: built and validated on synthetic wavefields by 31 Jan 2027; field evaluation on the Phase 1 catalog.*
3. **WAN-outage resilience** through a crash-consistent circular write-ahead log (WAL) and an acknowledged uplink: every block is replayed after a link outage with the timestamps Observer gave it (GNSS time on the E-C111G), and nothing is released until a remote sink has fsynced it. *Milestone M2, released in v0.8.0 (6 Dec 2026, [DOI 10.5281/zenodo.24899034](https://doi.org/10.5281/zenodo.24899034)). Through the official Observer, a sink killed for 20 s mid-run ends up with exactly the stream the daemon logged, every sample exact, on Linux and Apple silicon; the log itself holds under a simulated power-cut model and 3 000 kills of a real writer. Loss is zero while the backlog fits the log; beyond that the oldest records are evicted and counted.*
4. **Low edge footprint**, so spectral and polarization analytics can run on a low-power ARM64 SBC alongside Observer. *Measured on an Apple M4; the station host is measured at commissioning (M4).*

## Contents

[Results at a glance](#-results-at-a-glance) · [Architecture](#%EF%B8%8F-non-intrusive-companion-architecture-05-27-hz-nominal-passband) · [Implementation status](#-implementation-status) · [Verification](#-verification) · [Methodology](#-signal-processing-methodology) · [Timing budget](#%EF%B8%8F-timing-budget) · [Roadmap and schedule](#%EF%B8%8F-phased-collaboration-roadmap-agreed-phase-1-gate) · [Station](#%EF%B8%8F-station-metadata--attribution) · [Citing](#-citing) · [References](#-references)

---

## 📈 Results at a glance

Every plotted figure below is drawn by [`tools/figures/make_figures.py`](tools/figures/make_figures.py) from this crate's own engine output ([`examples/figure_data.rs`](examples/figure_data.rs)), on the same inputs the reference tests use. Before drawing, the script recomputes the independent reference (ObsPy, run live on the same samples) or loads it (the committed hvsrpy outputs), and it refuses to draw if they disagree. The agreement it measured is recorded in [`docs/figures/agreement.txt`](docs/figures/agreement.txt). All inputs are synthetic, with known answers. No station data exists yet: the Explorer is awaiting commissioning.

**Horizontal-to-vertical spectral ratio against hvsrpy 2.1.0.**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/figures/hvsr_dark.png">
  <img alt="H/V curves of two synthetic sites: this crate's mean curve overlaid on hvsrpy's, with per-window curves, the lognormal standard-deviation band, the window f0 band and the analytic resonance; below, the relative difference between the two mean curves, at most 9.3e-16" src="docs/figures/hvsr_light.png">
</picture>

Site A (a 2 Hz resonator, Q = 4) and site C (a damped soil layer over a half-space: Vs 200 m/s, H 25 m, impedance ratio 0.25, damping 5%), on hvsrpy's own windows. Worst relative difference per window **1.7×10⁻¹⁵** (A) and **1.2×10⁻¹⁵** (C); the mean curves are exactly equal at 93 and 87 of 150 frequencies. SESAME verdicts are identical criterion by criterion: A reliable (3/3) and clear (6/6), C reliable (3/3) and clear (5/6). The site-C mean-curve peak, 1.969 Hz, sits within one grid step of the layer's analytic peak, 1.965 Hz. Site A's mean-curve peak, 1.879 Hz, lies within two standard deviations of the window peak frequencies (2σf) of its analytic resonance, 1.984 Hz, which the test asserts. The third reference case (no resonance, not drawn) agrees to 1.8×10⁻¹⁴.

**Probabilistic power spectral density against ObsPy 1.5.2.**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/figures/ppsd_dark.png">
  <img alt="PPSD probability density of 47 hourly windows of a synthetic 24-hour velocity channel with the mode and Peterson's NLNM and NHNM" src="docs/figures/ppsd_light.png">
</picture>

A synthetic day on the E-C111G velocity channel (EHZ), 100 SPS: 24 hourly noise segments following a daily cycle, plus three local events. One-hour windows at 50% overlap give 47 windows. All **5,687 of 5,687** smoothed PSD values are bit-identical to ObsPy's `PPSD` run on the same integer samples, and so is the histogram. The shape of the density reflects the synthetic noise, not a real site.

**STA/LTA triggering against ObsPy.**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/figures/stalta_dark.png">
  <img alt="A synthetic record with two events, its classic and recursive STA/LTA from this crate and ObsPy's classic STA/LTA, the on and off thresholds, and the trigger windows" src="docs/figures/stalta_light.png">
</picture>

STA 1 s, LTA 10 s, on 3.5 / off 1.5. The classic and recursive characteristic functions equal ObsPy's (`classic_sta_lta_py`, `recursive_sta_lta_py`) with zero difference on this record. The triggers open and close on the same samples as `trigger_onset`: 6003 to 6297 and 9015 to 9214.

**Per-packet cost on the development machine.**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/figures/latency_dark.png">
  <img alt="Measured per-stage cost of one 100 ms packet on an Apple M4, from 33 ns to 188 ns, and the derived 2.4 microsecond cost of a whole six-channel packet, against the 100 ms packet period" src="docs/figures/latency_light.png">
</picture>

Medians with p10 to p90 over 15 trials from [`benchmarks/2026-11-28-apple-m4.txt`](benchmarks/2026-11-28-apple-m4.txt) (Apple M4, release build). The hatched bar is derived, not measured: the sum for a six-channel packet with three channels triggered, 2.4 µs, about 0.0024% of the 100 ms packet period. The station host is measured separately at commissioning (milestone M4).

Reproduce (needs Python with NumPy, ObsPy and matplotlib):

```bash
cargo run --release --example figure_data -- /tmp/figdata
python3 tools/figures/make_figures.py /tmp/figdata
```

**Store and forward across a killed sink, as it ran on Apple silicon (4 Dec 2026, official Observer v4.12.0).** Every number in the diagram is from that run's output; the full log is reproduced by [`tools/observer_e2e/run.sh`](tools/observer_e2e/run.sh).

```mermaid
sequenceDiagram
    autonumber
    participant O as Observer v4.12.0<br/>(Forwarder)
    participant D as Daemon<br/>WAL + uplink
    participant S as wal_sink<br/>(remote store)
    O->>D: blocks, 6 channels, live
    D->>D: append to the log, fsync every 100 ms
    D->>S: only fsynced records: seq 1, 2, 3 ...
    S->>S: fsync its store
    S-->>D: cumulative ack (last heard: 864)
    Note over S: SIGKILL, store holds 1 to 870
    D->>D: keeps logging, 13 reconnect attempts refused
    Note over S: restarted 20 s later, recovers 870 records
    D->>S: hello: log id
    S-->>D: have 870
    D->>S: resend from 871: backlog to 2142, then live
    S-->>D: acks up to 5988
    Note over D,S: SIGTERM: daemon drains, logged 5988 = held 5988<br/>sequence unbroken, stream digest equal, 0 of 149 700 samples differ
```

Step 8 is why nothing was sent twice (`resent=0`): the sink had stored six records whose acknowledgement never reached the daemon, and on reconnect the daemon took the sink's count, not its own.

---

## 🏗️ Non-Intrusive Companion Architecture (0.5-27 Hz Nominal Passband)

```mermaid
flowchart LR
    A["AnyShake Explorer<br/>E-C111G<br/>3-ch geophone + 3-ch MEMS accel<br/>0.5-27 Hz nominal · GNSS time"] -->|"RS-232 / RS-485"| B["AnyShake Observer<br/>core station server<br/>(unmodified)"]
    B -->|"SeedLink · web dashboard"| P["Public live feed<br/>anyshake.org station listing"]
    B -->|"TCP Forwarder · :30000"| C["Reader thread<br/>line framing · XOR checksum"]
    C -->|"push (never blocks)"| D{{"SPSC ring, 256 blocks<br/>128 B padded cursors"}}
    D -->|"pop"| H["Continuity audit<br/>gaps · overlaps · completeness"]
    H --> F["Causal HP 0.5 Hz (order 4)<br/>+ 50/100 Hz notches"]
    F --> S["Classic STA/LTA<br/>+ on/off hysteresis"]
    S -->|"candidate onset"| Q["Polarization gate<br/>rectilinearity · Z-R coherence"]
    H --> E["Live PPSD, worker thread<br/>vs NLNM/NHNM"]
    H --> V["Live HVSR, worker thread<br/>SESAME criteria · anti-trigger"]
    D -->|"pop: every block, via a bounded queue<br/>that never makes the DSP thread wait"| W[("circular WAL, own thread<br/>crash-consistent, group commit")]
    W -->|"durable records only"| U["TCP uplink<br/>cumulative acks after the sink's fsync"]
    U -->|"replay on link restore"| R[("remote sink<br/>exactly once per log id + seq")]
    R -.->|"Phase 2"| K["Apache Kafka (KRaft)<br/>→ TimescaleDB / remote archive"]

    classDef done fill:#dafbe1,stroke:#1a7f37,stroke-width:2px,color:#0b3d17
    classDef planned fill:#f6f8fa,stroke:#8c959f,stroke-width:1.5px,stroke-dasharray:5 3,color:#24292f
    classDef external fill:#ddf4ff,stroke:#0969da,stroke-width:1.5px,color:#0a3069
    class C,D,H,F,S,E,V,W,U,R done
    class Q,K planned
    class A,B,P external
```

**Legend:** 🟩 solid green = implemented and tested in `src/` · ⬜ dashed grey = specified, scheduled for Phase 1 or 2 · 🟦 blue = AnyShake hardware and software (upstream, unmodified).

---

## 📋 Implementation Status

| Module | Status | Phase | Location |
|---|---|---|---|
| Observer TCP Forwarder protocol: zero-allocation parser, XOR checksum check, byte-exact encoder, segment-safe line framer | ✅ Implemented | 1 | `src/forwarder.rs` |
| Wait-free SPSC ring: split `Producer`/`Consumer` handles, compile-time power-of-two capacity, cached remote cursors, 128 B padding on x86-64/AArch64 | ✅ Implemented | 0 | `src/ring.rs` |
| Per-channel continuity audit in exact integer `ms × fs` units (gap / overlap / completeness) | ✅ Implemented | 1 | `src/continuity.rs` |
| Station service: systemd unit (unprivileged dynamic user, system-call allowlist, `systemd-analyze security` exposure 1.2), restart after a crash or kill, drain on stop, no restart loop on a bad configuration; [runbook](docs/runbook.md) | ✅ Implemented | 1 | `deploy/systemd/`, `docs/runbook.md` |
| Causal Butterworth (bilinear, prewarped SOS) and `iirnotch`-equivalent mains notches | ✅ Implemented | 1 | `src/filter.rs` |
| Classic STA/LTA (compensated O(1) sums, no start-up ratio), recursive STA/LTA (Withers et al. 1998), on/off hysteresis | ✅ Implemented | 1 | `src/trigger.rs` |
| Two-thread station pipeline with reconnect and capped backoff; GNSS timestamps preserved, never re-stamped; an onset is flagged `censored` when the ratio already exceeds the on threshold at the first sample where a ratio exists (after a connect, gap or rate change), because the event then certainly began earlier. Onsets shortly after warm-up are not flagged and can also be late | ✅ Implemented | 1 | `src/pipeline.rs`, `src/main.rs` |
| Realtime-mode verdict from packet sizes: confirmed on the first sub-second packet, reported unconfirmed (never "failed") after 3 one-second packets, because a 1000 ms device packet interval is indistinguishable from the normal bus | ✅ Implemented | 1 | `src/pipeline.rs` |
| Mock Observer: 1 s normal-bus events by default, device-sized packets only after the exact single-read `AT+REALTIME=1\r\n` that Observer `1b42816` (v4.12.0) accepts ([anyshake/observer#45](https://github.com/anyshake/observer/issues/45); fixed on Observer master by [anyshake/observer#47](https://github.com/anyshake/observer/pull/47), commit `6ac580c`, 14 Dec 2026, not yet in a release); deterministic synthetic seismograms | ✅ Implemented | 1 | `src/synth.rs`, `examples/mock_observer.rs` |
| Explorer serial protocol v3: encoder byte-identical to the firmware, decoder and frame reader equivalent to Observer's (one-interval delimiter delay, 17-byte minimum, XOR, exact length), firmware variable slots including measured packet delay and GNSS status | ✅ Implemented | 1 | `src/explorer.rs` |
| Software Explorer over TCP for an **unmodified** Observer: GNSS (system UTC) or NTP time, 3- or 6-channel, any v3 rate, drop and corruption injection; device id `SIM1` so simulated data is never mistaken for a station | ✅ Implemented | 1 | `examples/explorer_sim.rs` |
| Time-addressed test signal (pure function of seed, channel and absolute sample index; IEEE-exact on every platform) and checkers that verify Observer's Forwarder (TCP) and SeedLink 3 (miniSEED 2, INT16/INT32) output sample by sample | ✅ Implemented | 1 | `src/explorer.rs`, `examples/observer_check.rs`, `examples/seedlink_check.rs` |
| One-command end to end with the official Observer release: download, SHA-256 check against the published digest, simulator, Forwarder, SeedLink and daemon trigger timing | ✅ Implemented | 1 | `tools/observer_e2e/run.sh` |
| McNamara & Buland PPSD engine, equivalent to ObsPy `PPSD` (Welch, response correction, octave smoothing, 1 dB histogram); streaming windows that restart at gaps rather than zero-fill | ✅ Implemented | 1 | `src/spectral.rs`, `src/ppsd.rs` |
| Live PPSD in the daemon (`--ppsd EHZ,EHN,EHE`): computed on its own thread so a window never delays triggering; each window logged against NLNM/NHNM where they are defined (0.5 to 10 Hz of the passband) and appended to CSV (`--ppsd-out DIR`) | ✅ Implemented | 1 | `src/pipeline.rs`, `src/main.rs`, `examples/ppsd_check.rs` |
| E-C111G instrument response from Observer's own StationXML template; Peterson (1993) NLNM / NHNM | ✅ Implemented | 1 | `src/response.rs`, `src/noise_models.rs` |
| Nakamura HVSR: linear detrend, Tukey taper, Konno-Ohmachi smoothing, lognormal statistics, and all nine SESAME (2004) reliability and clarity criteria with the values behind each verdict | ✅ Implemented | 1 | `src/hvsr.rs` |
| Live HVSR in the daemon (`--hvsr EHN,EHE,EHZ`): windows cut on a sample count the three components share (Observer stamps packets off the sample grid, with read jitter, so samples are counted, not derived from the clock) so the components cut identical windows; a window is used only if all three are complete and gap-free, and rejected if any trigger was open during it (SESAME anti-triggering); a report with its SESAME verdict every N windows, appended to CSV (`--hvsr-out DIR`) | ✅ Implemented | 1 | `src/hvsr.rs`, `src/pipeline.rs`, `src/main.rs`, `examples/hvsr_check.rs` |
| Flinn (1965) polarization: unbiased covariance as `numpy.cov`, cyclic Jacobi 3 x 3 eigenstructure, rectilinearity (Montalbetti and Kanasewich 1970), planarity (Jurkevics 1988), azimuth folded to 0 to 180 deg and incidence to 0 to 90 deg, equivalent to ObsPy `flinn` | ✅ Implemented (library) | 2 | `src/polarization.rs`, `tests/polarization_reference.rs` |
| Polarization gate features (M3): spectral concentration (Hann periodogram share within the larger of 10 % of the peak and 2 bins) and six-channel triad agreement (velocity-triad derivative against the acceleration triad, both low-passed at 27 Hz); the gate itself is in Stage A and has not yet met its pre-registered target, see Verification | 🔬 Stage A in progress | 2 | `src/polarization.rs`, `examples/polarization_roc.rs` |
| Crash-consistent circular WAL (library): pre-allocated file, CRC-32C records, two alternating checkpoints, generation floor against stale bytes, eviction counted when full and done an eighth of the log at a time, so a log that stays full pays one synced checkpoint per eighth of its size, not two device flushes per record; durable sync is `F_FULLFSYNC` on macOS (the standard library's `sync_data`); a new log file's directory entry is synced too, so a power cut cannot make an accepted log vanish | ✅ Implemented (library) | 2 | `src/wal.rs`, `tests/wal_crash.rs`, `tests/wal_kill.rs` |
| WAL in the daemon + replay to a remote sink after a link outage (`--wal FILE --uplink HOST:PORT`): every block is logged before routing (a full queue is counted, never waited on), fsynced in groups (`--wal-sync-ms`, default 100); only durable records are sent; the sink (`examples/wal_sink.rs`) fsyncs before it acknowledges and drops duplicates by (log id, sequence number); only acknowledged records are released; a random 64-bit log id, fixed at creation, tells a recreated log from the old one; SIGTERM or Ctrl-C drains the backlog for up to `--drain-s` seconds, and anything left stays in the log for the next start. A log file that is not a complete log of any size (its creation cut short by a power cut, or a damaged header) is renamed `<file>.broken-<unix time>`, kept, and replaced, so an unattended station keeps recording; a complete log of a different size (the configured `--wal-mb` changed) is refused and left untouched. Kafka is Phase 2 | ✅ Implemented | 2 | `src/uplink.rs`, `src/main.rs`, `examples/wal_sink.rs`, `examples/uplink_check.rs`, `tests/uplink.rs`, `tests/uplink_kill.rs` |

### Quick start (no hardware needed)

```bash
cargo test --release                                   # unit, reference and end-to-end tests
cargo run --release --example mock_observer -- --speed 10 &   # protocol-exact stand-in for Observer on :30000
cargo run --release -- --once                          # attach, trigger on EHZ, print the continuity audit
cargo run --release --example bench                    # parse, DSP, ring and loopback measurements
```

Run the official AnyShake Observer release, unmodified, with no hardware. The script downloads it, checks the binary against the published SHA-256, points Observer's hardware endpoint at the software Explorer (`tcp://127.0.0.1:30100`, protocol `v3`, model `E-C111G`) and verifies everything Observer forwards and serves, plus the daemon's store and forward across a killed sink (about 2.5 minutes; ports 30100, 30000, 18000, 18100 and 8073 must be free):

```bash
tools/observer_e2e/run.sh v4.12.0 linux_amd64          # Apple silicon: darwin_arm64_v8a
```

On the station host, point it at Observer's Forwarder (enabled by default on `localhost:30000`):

```bash
# Trigger on EHZ; hourly PPSD windows with 50% overlap; H/V every 30 one-minute
# windows with the SESAME verdict; store and forward to a remote sink.
./target/release/anyshake-spsc-bridge --addr 127.0.0.1:30000 --channels EHZ --on 3.5 --off 1.5 \
    --ppsd EHZ,EHN,EHE --ppsd-out ./ppsd \
    --hvsr EHN,EHE,EHZ --hvsr-out ./hvsr \
    --wal ./spool.wal --uplink archive.example:18100
```

On the receiving host: `cargo run --release --example wal_sink -- --listen 0.0.0.0:18100 --store sink.bin`. The uplink is plain TCP with no authentication or encryption; across an untrusted network run it inside a VPN or an SSH tunnel.

On the station PC it runs as a systemd service: install, configuration, health lines, log sizing and removal are in the [station runbook](docs/runbook.md).

---

## 🧪 Verification

| Claim | Evidence | Result |
|---|---|---|
| Parser and encoder match Observer exactly | Nine lines produced by Observer's own formatter (`forwarder/start.go` @ `1b42816`): 6-channel packet, `i32::MIN/MAX`, empty location code, epoch 0 | All parse; all re-encode **byte for byte** |
| Framer survives TCP segmentation | Same stream fed in 1, 2, 3, 7, 64 and 1500-byte segments into buffers from exactly-one-line upward | Identical line sequence every time; overlong lines dropped once and resynchronised |
| Filters match SciPy | `butter(4, 0.5, 'hp')`, `butter(3, 20, 'lp')`, `iirnotch(50, 30)` at 250 SPS: response at 13 frequencies and 5000-sample output | Worst deviation **4×10⁻¹³ of full scale** |
| STA/LTA matches ObsPy | `classic_sta_lta`, `recursive_sta_lta`, `trigger_onset` on a 12 000-sample synthetic trace generated bit-identically in Rust and Python | Characteristic functions **identical**; picks identical |
| No start-up false trigger | Constant input for one LTA window | No ratio before the LTA window fills (v0.1 returned 10.0 on sample 1) |
| No long-run drift | 21.6 M samples (24 h at 250 SPS) alternating 10⁶ / 10⁻³ amplitude | Ratio exact to 10⁻⁹; with uncompensated sums it collapses to 0 |
| End-to-end over real TCP | Mock Observer, 6 ch × 250 SPS, 120 s, event at 60 s; then with one missing packet and one corrupted line | One trigger at 60.0-60.25 s; gaps counted to the exact sample; 1 checksum error; 0 ring overflows. With the gap at 50.1 s the re-warmed LTA first exists at 60.096 s, after the event began, so that detection is reported `censored` |
| Realtime switch is verified, not assumed | Mock that obeys the command, mock that ignores it, and no request; plus a 1 s event arriving before the switch | Confirmed (25 samples/packet), Unconfirmed, no verdict; the pre-switch 1 s event never yields a false verdict |
| Mock matches Observer's command handling | The four byte patterns from anyshake/observer#45 sent over real TCP | Switches only on a single CRLF write, exactly as Observer v4.12.0 (`1b42816`) does; Observer master since `6ac580c` (#47) accepts all four |
| HVSR matches hvsrpy | hvsrpy 2.1.0 on the same windows (its own split): a resonator site (2 Hz, Q 4), a site without resonance, and a damped soil layer over a half-space (Vs 200 m/s, H 25 m, impedance ratio 0.25, 5% damping); `tools/gen_hvsr_reference.py` | Per-window curves within 1.8×10⁻¹⁴ (relative), mean and spread within 2.1×10⁻¹⁵; window peaks on the same grid points; SESAME reliability and clarity verdicts **identical** criterion by criterion |
| HVSR recovers a known site | The damped-layer case | Mean-curve peak 1.969 Hz against the layer's analytic peak 1.965 Hz (within one 3.1% grid step); reliable, and clear (5 of 6). The resonator case peaks within two σ_f of its analytic 1.984 Hz |
| SESAME thresholds | Synthetic curves placed just inside and just outside every threshold, in all five f₀ bands of the ε/θ table | Each verdict flips exactly at its threshold; perturbing any threshold (θ, ε, 2/3, 200, A₀ > 2, 5%, A₀/2, factor 4), the horizontal combination, the detrend, the taper, the truncation, the plateau rule or the n−1 denominator fails the suite |
| Live HVSR equals the engine | Mock Observer, 120 s, 10 s windows, an event at 60 s, packets stamped as a real Explorer stamps them: 1 ms off the 4 ms sample grid and up to 2 ms late (the firmware's `PACKET_INTERVAL_TOLERANCE_MS`) | Windows every 2 500 samples from the first; no gap or overlap invented; windows overlapping the trigger rejected; every reported statistic **identical** to the engine run on the samples sent. Disabling the anti-trigger rejection fails the test |
| Live HVSR survives real device clocks | Unit tests on a clock 3 ms off the 10 ms grid with ±2 ms jitter, an NTP-style clock 100 ppm fast (Observer's slew bound) over 120 s, 12 ms of drift, a 100 ms packet lost on every component, and a dead vertical | Curves **identical** to the engine on the true samples in every case; the lost packet costs exactly the window it falls in; the dead-vertical window is counted as `degenerate` and kept out of the statistics. v0.7.0 required grid-aligned stamps and ended the session at the first off-grid one, and a real Explorer stamps off the grid within its first packets; it passed CI only because the simulator stamped on the grid. Found in the 3 Dec audit, fixed in v0.7.1 |
| Live HVSR through the official Observer | `tools/observer_e2e/run.sh`: daemon with `--hvsr EHN,EHE,EHZ --hvsr-window 10` on Observer v4.12.0; since v0.7.1 the simulator stamps frames 1 ms off the sample grid and up to 2 ms late, and every checker maps the stamps back to exact samples; `hvsr_check` recomputes each report from the test signal at the window starts it lists | Every report's 200 values print identically; the window holding each scripted event is rejected |
| Live PPSD equals the engine | Mock Observer, 120 s, 60 s windows on EHZ (velocity) and ENZ (acceleration); then with a missing packet and a corrupted line | Windows at 0, 30 and 60 s, **identical** to the engine run offline on the samples sent; with gaps, windows restart after each gap (30.1 s, and 50.1 s on EHZ) and never span one. Dropping the reset or freezing the window clock fails the tests |
| Live PPSD through the official Observer | `tools/observer_e2e/run.sh`: daemon with `--ppsd EHZ,ENZ --ppsd-length 60` on Observer v4.12.0; `ppsd_check` recomputes each logged window from the test signal at its start time | Every window's 81 bins print identically |
| PPSD matches ObsPy | ObsPy `PPSD` on two 900 s E-C111G channels (EHZ velocity, ENZ acceleration), each at 100 SPS and at 250 SPS (the Explorer's default rate), 600 s windows; traces generated bit-identically in Rust and Python | Smoothed PSD **bit-identical** (388 of 388 float32 values at 100 SPS, 452 of 452 at 250 SPS, 0 ulp); histograms identical; Welch PSD within 6.2×10⁻¹⁴ of `matplotlib.mlab.psd` |
| Polarization matches ObsPy | ObsPy 1.5.2 `obspy.signal.polarization.flinn` on 8 windows of 500 samples (2 s at 250 SPS): P waves at 20, 35 and 60 deg incidence and SNR 50 to 4, SH, a retrograde Rayleigh ellipse, a horizontal building sway, isotropic noise, and raw-count amplitudes with large offsets; the input samples are stored in the reference file, so both sides read identical data | Worst azimuth or incidence difference **1.8×10⁻¹² deg**, rectilinearity and planarity **1.3×10⁻¹⁵**, eigenvalues **1.5×10⁻¹⁵** of the largest. The test fails if the covariance is normalised by N instead of N - 1, or if the mean is not removed (both checked by mutation, 15 Dec 2026) |
| Polarization gate, M3 Stage A (synthetic, pre-registered) | `examples/polarization_roc.rs`: 1 000 windows each of P, S (half SH, half SV), whole-window building sway, duration-matched structural burst and one-sensor glitch, 2.048 s at 250 SPS; hypotheses and the threshold-selection rule written in the file before each run; thresholds chosen on a development seed, judged only on holdout seeds. Features re-computed for 25 raw holdout windows by an independent Python implementation (ObsPy `flinn`, NumPy, SciPy `butter` and `sosfilt`) and AUCs by SciPy's Mann-Whitney U | Independent re-computation agrees to 5×10⁻¹⁴ or better; AUCs identical. On three holdout seeds (local runs, 15 Dec 2026): rectilinearity does **not** separate SH from a duration-matched burst (AUC 0.72 to 0.73; against whole-window sway it reaches 0.92, a duration effect); spectral concentration separates SH from sway (0.998); triad agreement separates ground motion from a one-sensor glitch (0.988 to 0.992). The gate keeps 90 to 92 % of body waves and rejects 97 to 98 % of glitches but only **88.5 to 89.6 %** of structural windows, short of the pre-registered 90 %: thresholds picked on the boundary of the development constraint regress on new data. Body waves at SNR below 5 are kept only 33 to 42 % of the time. Run 1 (broadband agreement) kept 4.2 % of P waves and is recorded in commit `351befc` |
| E-C111G metadata is self-consistent | Observer's StationXML template: A0, poles, gains; ObsPy evalresp vs bare poles and zeros | \|H(4.5 Hz)\| = 1 within 1.4×10⁻⁸; poles give 0.500 Hz, h = 0.707 and 27.0 Hz; evalresp equals poles and zeros within 7.7×10⁻¹⁶ |
| Noise models match ObsPy | Peterson NLNM / NHNM tables vs ObsPy `get_nlnm` / `get_nhnm`, 101 points each | Within 4.1×10⁻⁴ dB (ObsPy stores rounded periods and values) |
| WAL recovery is an exact prefix | `tests/wal_crash.rs`: a simulated disk that, on a power cut, persists any subset of the unsynced 512-byte sectors in any order, and on a process kill persists every completed write; faults also injected inside operations (the Nth write or sync fails, that write torn in half). 300 000 random workloads of appends, syncs, acknowledgements and checkpoints on small logs that wrap and overflow: 72.0 M records, 5.38 M power cuts (1.35 M inside an operation), 4.03 M process kills, 3.10 M wraps | After every recovery: the records are exactly those appended, from the recovered head on, with none after a gap; every record synced before the cut is present; a process kill loses nothing; the head never passes unacknowledged records unless counted as dropped. **0 failures.** The run found three stale-data defects in earlier versions of the design (a stale record re-linked by a newer wrap marker, by an empty-log checkpoint, and by a wrap marker torn across two sectors into a valid older marker); the generation floor closes all three, and 5 000 cases run in CI |
| WAL survives a killed process | `tests/wal_kill.rs`: the test binary relaunches itself as a writer on a real 64 KiB log file, which appends, syncs, acknowledges and checkpoints at random and reports each completed operation; the parent kills it with SIGKILL 2 to 42 ms after it has opened the log, recovers the file in its own process and starts the next writer on it. Every record encodes its sequence number and its writer, and its content is derived from both. 3 000 kills on Linux: 2 480 086 reported appends, 61 records appended but killed before their report, about 7 790 laps of the log | After every kill the log opens; the records are contiguous from the head, each intact and written by the writer that last reported that sequence number; nothing reported as appended is lost; the head is at or past the last reported checkpoint. **0 failures.** Negative controls: a writer that reports one record more than it wrote, or writes another writer's content, is caught at once. 200 kills run in CI on Linux and macOS. What this cannot show: a power cut (the operating system keeps a killed process's writes), which is the simulated model's job above |
| WAL mutations | Eviction one record at a time (a unit test counts syncs: 39 040 for 20 000 appends to a full 64 KiB log, against 572 with the slab); floor not checked; acknowledged space reused before its checkpoint; eviction not checkpointed before reuse; record CRC or sequence number not checked; generation and floor not persisted at open; `create` not zeroing old content | Each fails the suite. One check survives by design: the wrap-marker CRC (a marker carries no data and the record after it is checked in full) |
| Failures stop, never stall | A setting invalid for the stream's rate (high-pass corner above Nyquist) on an endless real-time stream; a sample-rate change while a trigger is open | Session ends with the error and the daemon exits with status 2 (before the fix it ran silently forever); the open trigger is closed and continuity totals carry across the change. Both tests fail on the previous code |
| Explorer encoder matches the firmware | 42 frames from the firmware's own `send_data_packet()` (`packet.c` @ `dde90ce`) compiled for the host: 3 sensor modes, GNSS and NTP, 50/100/250 SPS, 100/200 ms, all 10 variable slots, negative delay, HDOP rounding and saturation; harness clean under AddressSanitizer and UBSan | All 42 re-encoded **byte for byte**; all decode back to their inputs |
| The official Observer release runs on the simulator | Observer v4.12.0 (`1b42816`) release binary, SHA-256 equal to the published digest, unmodified, reading `explorer_sim` over TCP | Forwarder realtime (120 s): 180 150 samples; 1 s mode (30 s): 45 000; SeedLink (90 s): 135 780; all **0 mismatches**, no gaps or overlaps (both checkers fail on either) |
| SeedLink decoder is independent of the checker | 60 records captured from Observer v4.12.0 and committed (`tests/data/seedlink_observer_v4.12.0.bin`), decoded by `seedlink_check` and by ObsPy 1.5.2 (`tools/seedlink_reference.py`) | Channel, start time, rate, count and FNV-1a of every record identical; every sample equals the signal. A one-off run of 1 086 records agreed the same way |
| The test signal is the same on every platform | 144 cases (3 seeds, 2 rates, 6 channels, 4 start indices including event starts and negative indices) from an independent Python implementation (`tools/test_signal.py`), recomputed in Rust on x86-64 Linux, AArch64 Linux and Apple silicon in CI | 589 824 samples identical; changing one sine-polynomial coefficient from 1/110 to 1/111 fails the test |
| Daemon trigger timing through Observer | Scripted 5 Hz events starting on each UTC minute (0.5 s rise); daemon on EHZ/EHE/EHN | Onsets 200 to 228 ms after every event start, identical minute to minute, no false triggers; an event under way at the end of warm-up is reported `censored=1` |
| Observer's own reader accepts the simulator | Observer's TCP `ReadUntil`, frame-delimiter callback and v3 decoding methods (`1b42816`), extracted unmodified, reading `explorer_sim` live: 300 frames GNSS; 300 frames with every 7th dropped and every 11th corrupted; 200 frames NTP geophone-only at 100 SPS | 44 850, 40 800 and 5 970 samples, **0 mismatches**; only the stream's first frame and the deliberately corrupted ones rejected; device id, GNSS status and packet delay decoded |
| Store and forward through the official Observer | `tools/observer_e2e/run.sh`: daemon with `--wal --uplink` on Observer v4.12.0; 15 s after the start the sink is killed with SIGKILL, stays down 20 s and is restarted on its store; the daemon is stopped with SIGTERM; `uplink_check` reads the sink's store | Local Linux run, 4 Dec 2026: 8 412 records logged, the backlog of 1 272 replayed after the restart, **0 undelivered, 0 evicted, 0 queue overflows**; Apple silicon (Observer `darwin_arm64_v8a`), same day: 5 988 records, 1 272 replayed, 0 undelivered, 149 700 samples with 0 mismatches. In that run the sink had stored 870 records when it was killed, but only the acknowledgement for 864 had reached the daemon; on reconnect the daemon took the sink's count and resumed at 871, so nothing was sent twice ("resent=0"); the sink holds sequence numbers 1 to 8 412 once each; its FNV-1a digest of the stream equals the daemon's; 210 300 samples, **0 mismatches**, no gaps or overlaps on any of 6 channels. The script fails on any of these |
| Observer behind a phone's USB-to-TCP bridge (simulated) | `tools/bridge_check/run.sh`: official Observer v4.12.0 on the simulator through `examples/bridge_relay`, which holds each arriving batch 0 to 40 ms, re-splits it into 1 to 64 B pieces and pauses 1.5 s every 20 s; then one 3 s pause; then the bridge killed for 10 s, with Observer under a restart loop equal to its systemd unit (v4.12.0 exits with status 1 when its link closes; upstream master since 44ff331b, 19 Dec 2026, instead retries for up to 30 s by default when watchcat runs) | Local Linux run, 12 Dec 2026: through the faulty bridge 89 700 samples, **0 mismatches, 0 gaps**. The single 3 s pause cost **50 samples per channel** (two 100 ms frames; Observer's v3 reader closes a frame only when the next frame's header arrives and gives up after 2 s, and the log shows one read timeout and one checksum error). After the kill Observer was back on the bridge 11 s after the cut and the next 45 150 samples were exact. The script fails on the first and last parts and reports the second. Separate local runs, 14 Dec 2026, clean relay and simulator timestamp jitter off: one 3 s pause **between** packets cost 50 samples per channel, one 3 s pause **inside** a 471-byte packet (`--once-stall-mid`) cost 25, each with one read timeout and one checksum error; reported upstream as [anyshake/observer#49](https://github.com/anyshake/observer/issues/49) |
| Real-station acceptance check (`examples/station_check`) | Unit tests of its arithmetic (Observer's E-C111G accelerometer scale gives 16 384.0 counts per g; gravity magnitude and angle; running statistics against two-pass values); then the official Observer v4.12.0 on the simulator: the tool reads the same stream as `observer_check` in `tools/bridge_check/run.sh` | Local Linux run, 13 Dec 2026: **PASS** on the clean stream through the faulty bridge; **FAIL**, as required, on the window holding the 3 s outage, flagging exactly one gap on each of the 6 channels and nothing else; with `--gravity` on the simulator, whose test signal has no gravity, **FAIL** at 0.0001 g, as required. Delivery timing (added 14 Dec 2026, fixed-memory 1 ms histograms, unit-tested against sorted nearest-rank percentiles): through the faulty bridge the packet interval was 97 ms at p50 and 1 510 ms at most (the 1.5 s pauses), with no interval of 2 s or more; the 3 s pause was reported as a 3 024 ms stall on each of the 6 channels. Pass on real hardware is the gate for the 10-day baseline and has not been run yet; on real serial the same counters measure how often a link pauses long enough to trip Observer's 2 s deadline ([anyshake/observer#49](https://github.com/anyshake/observer/issues/49)) |
| Store and forward under link cuts, stalls, restarts and lies | `tests/uplink.rs`, real sockets and files: a relay that cuts the link four times mid-stream or stalls it while the log overruns by more than the send window; a daemon restarted while the sink was down; a log too small for the backlog; a sink that claims records the log has not made durable; a sink store with a torn tail; a session superseded by a newer one | Every record delivered once, in order, payload exact; the count of records evicted before delivery bounds the loss from above, and what arrives ends with the newest record; a lying sink releases nothing; nothing is sent before it is durable; a torn sink tail is cut off at the next start |
| Store and forward survives a killed daemon | `tests/uplink_kill.rs`: the test binary relaunches itself as a spooling process that logs and delivers a deterministic block stream through a relay (cut at random for a third of the runs) to an in-process sink, reporting the last durable sequence number; SIGKILL 40 to 300 ms after it opened the log; the next process continues on the same file; finally one spool drains the backlog. 300 kills on Linux: 161 097 records; 300 kills on Apple silicon: 117 255 records | Recovery always resumes past the last durable report; the sink ends with sequence numbers 1 to 161 097 exactly once, each the block it names. **0 failures.** 30 kills run in CI on Linux and macOS. What this cannot show: a power cut (a killed process's writes survive), which is why "durable" means after `sync_data`, the operation the power-cut model above covers |
| A log that cannot be opened | `tests/uplink.rs`: an empty file, a partly zeroed file and a full-length file without a header (what a power cut during creation can leave); a log with both checkpoint slots destroyed; a complete 1 MiB log started with `--wal-mb 2`. Also run against the daemon binary | The first four are renamed aside with their bytes unchanged and replaced by a working log, and the daemon prints `wal_set_aside`; the resized log is refused with exit code 2 and a message naming the size to use, its SHA-256 unchanged. The checks fail when the set-aside or the size guard is removed |
| The README's commands work as printed | `tools/readme_check/run.sh`, in CI on Linux x86-64, Linux AArch64 and Apple silicon: takes the daemon command from the README block as printed, swaps only the placeholder sink host for a local `wal_sink` and adds `--once`, runs it against `mock_observer` | The command parses as bash, the daemon exits 0 with nothing on stderr, and every block it processed is logged and held by the sink, with no sequence break. On the README as it stood before 6 Dec 2026, the check fails: a `# comment` after each line-continuation backslash had split the command, so a reader pasting it got `--hvsr: command not found` |
| Hostile input to the sink | `tests/uplink.rs`: 200 000 random byte strings into the block, frame and greeting decoders; 2 000 sink stores cut at every length and followed by noise; 200 garbage connections, half after a valid greeting, to a live sink, then a real log | No panic anywhere; each damaged store opens with exactly its intact prefix of records; the sink keeps serving and the real log is delivered once, in order. The uplink has no authentication: anyone who can reach the port can store records, which is why it belongs inside a VPN or SSH tunnel |
| The station service under real systemd | `tools/service_check/run.sh`, in CI on Linux x86-64 and AArch64: installs the unit and starts it against a stand-in Observer and a sink; SIGKILLs it; stops it; starts it with an unknown flag | It runs as a non-root dynamic user with its log in the state directory and streams (realtime confirmed, records at the sink); after SIGKILL systemd restarts it once, the log reopens as generation 2 and it streams again; the stop drains (`undelivered=0`, exit 0) and the sink holds every record from 1 to the last acknowledged exactly once across the kill; the bad flag fails with exit 2 and no restart |
| Store-and-forward mutations | Sink not dropping duplicates; sink not cutting a torn tail; no supersession of an old session; uplink sending records not yet durable; durability claimed at append instead of after the sync; sink's claimed position trusted beyond what is durable; acknowledged position from the sink ignored on reconnect; uplink stopping before the last acknowledgement; no skip past evicted records; evicted records counted against the send window | Each fails the suite |
| A defect only a real disk flush exposes | On Apple silicon (4 Dec 2026) the stalled-link test timed out: a full log evicted one record per append and checkpointed each eviction, two `F_FULLFSYNC` flushes per record, so the writer could not append 20 000 records in 20 s. On Linux, where a sync here costs under 0.1 ms, it passed. Reproduced on Linux by a shim that makes every `fsync`/`fdatasync` take 5 ms: the old code fails the same way, the fixed code passes all 13 tests in 4.5 s, and the whole suite passes with 10 ms per sync | Fixed by evicting an eighth of the log at a time; a unit test now counts syncs, so the cost is checked on every platform. On Apple silicon the fixed code passes the stalled-link test in 2.97 s. Crash model (300 000 cases) and 3 000 real kills re-run on the fixed code: **0 failures** |
| Tests are not vacuous | Mutations: wrong Butterworth Q, warm-up gate removed, compensation removed, realtime grace shortened to 1 packet; one-sided doubling removed, 10% taper, inverted velocity-to-acceleration, no detrend, power instead of dB averaging; checksum over the header, big-endian samples, HDOP truncated, satellites unsaturated, GNSS status zeroed, negative delay wrapped; DSP failure no longer shutting the socket; rate change without closing the trigger; one sine coefficient perturbed; continuity tie at half a sample reverted, live H/V ignoring a time jump, degenerate-window screen removed | Each mutation fails the suite |

Reference data are regenerated with `python3 tools/gen_reference.py > tests/data/reference.txt` (NumPy, SciPy, ObsPy) and `python3 tools/gen_hvsr_reference.py` (hvsrpy 2.1.0, used as a black box through its public API; GPL-3.0, so none of its code is in this repository); CI needs no Python. Firmware frames are regenerated with `tools/fw_golden/gen.sh <explorer checkout>`, and `tools/observer_v3/run.sh <observer checkout>` repeats the live Observer-reader check; the CI `conformance` job runs both against pinned upstream commits. No upstream code is stored in this repository: both tools compile it from a checkout. The CI `observer-release` job runs `tools/observer_e2e/run.sh` with the official release on Linux x86-64 and Apple silicon.

Observed in Observer v4.12.0: a SeedLink `SELECT` with `?` wildcards (for example `00E??.D`) is answered `OK` but no data follows, because `internal/service/seedlink/start.go` matches channel codes by exact lookup. `seedlink_check` therefore selects each channel by its exact code.

---

## 🔬 Signal-Processing Methodology

### 1. Probabilistic Power Spectral Density (PPSD)
This follows McNamara & Buland (2004):
* **Segmentation:** 1-hour windows with 50% overlap. Each window is split into segments of `nfft = prev_pow_2(N / 4)` samples with 75% overlap, as ObsPy does. At 250 SPS that is 24 segments of 131 072 samples (8.7 min); McNamara & Buland's 13 segments of 15 min are not reproduced exactly because of the power-of-two truncation.
* **Per segment:** linear detrend, 10% cosine taper, FFT; segments averaged; then division by the instrument's power response re-expressed for acceleration input, giving dB re 1 (m/s²)²/Hz.
* **Smoothing and binning:** arithmetic mean of the **dB values** over full-octave period bins at ⅛-octave steps (ObsPy's convention), stored as float32, then 1 dB histogram bins from -200 to -50 dB.
* **Reference:** results are compared with Peterson's (1993) NLNM/NHNM where those are defined (periods from 0.1 s, so up to 10 Hz); day/night and calm/windy baselines are compared in the Phase 1 report.
* **No high-pass filter is applied before the PPSD.** A 0.5 Hz high-pass would bias power at the lower band edge, which is exactly the band being certified. Thermal drift below 0.05 Hz falls outside the reported band and is handled by detrending and tapering.

### 2. Horizontal-to-Vertical Spectral Ratio (HVSR)
This follows Nakamura (1989), with the conventions of SESAME (2004) and hvsrpy (Vantassel). Per window, each component is linearly detrended, Tukey-tapered (10%) and zero-padded to a power of two; the horizontal amplitude spectra are combined (geometric mean by default), each spectrum is smoothed with the Konno and Ohmachi (1998) window, and the ratio is taken after smoothing:

```math
\mathrm{H/V}(f_c) \;=\; \frac{\mathcal{K}_{b}\!\left[\sqrt{|N(f)|\,|E(f)|}\,\right](f_c)}{\mathcal{K}_{b}\!\left[|Z(f)|\right](f_c)},
\qquad
W_{b}(f, f_c) \;=\; \left[\frac{\sin\!\left(b \log_{10}(f/f_c)\right)}{b \log_{10}(f/f_c)}\right]^{4},\quad b = 40
```

where $\mathcal{K}_b$ is the weighted mean under $W_b$. The window is truncated at $|b\log_{10}(f/f_c)| \le 3$, as in hvsrpy; keeping it whole changes curves by about 2% at low frequencies, so the setting is reported with results. The three geophones nominally share one response (Observer's E-C111G metadata gives all three the same), so it cancels in the ratio and no instrument correction is applied; unit-to-unit gain differences between the geophones are not corrected and are a stated limitation until measured on the calibration bench. Across windows the curve is treated as lognormal: the mean curve is the geometric mean and $\sigma_A = \exp(\mathrm{std}\,\ln \mathrm{H/V})$.

* **SESAME (2004) criteria:** reliability (i) $f_0 > 10/l_w$, (ii) $n_c = l_w n_w f_0 > 200$, (iii) $\sigma_A < 2$ for $0.5f_0 < f < 2f_0$ (3 below 0.5 Hz); clarity (i)-(ii) the curve falls below $A_0/2$ within a factor of 4 on each side, (iii) $A_0 > 2$, (iv) the peaks of the curves $A \cdot \sigma_A^{\pm1}$ lie within 5% of $f_0$, (v) $\sigma_f < \varepsilon(f_0)$, (vi) $\sigma_A(f_0) < \theta(f_0)$, with the frequency-dependent thresholds of the SESAME table. A peak is reliable if all three hold and clear if at least five of six do.
* **Anti-triggering:** windows during which any STA/LTA trigger was open are rejected, as SESAME requires windows free of transients. The first fraction of a second before a declared onset can remain in the preceding window.
* **Isolating building sway:** calm nocturnal windows (01:00-04:00 IST) are compared against high-wind windows. Peaks that are horizontal-dominant and scale with wind speed are classed as structural sway modes of the RCC frame, not ground response. The expected range is about 2-5 Hz for a low-rise frame, and the actual values will be measured during commissioning, not assumed.

### 3. Three-Component Polarization
* **Covariance matrix:** a complex 3×3 cross-spectral covariance is built from the analytic signal, following Vidale (1986). It is computed separately for the velocity triad (EHZ/EHN/EHE) and the acceleration triad (ENZ/ENN/ENE).
* **Rectilinearity:** from the eigenvalues λ₁ ≥ λ₂ ≥ λ₃, following Jurkevics (1988), which separates rectilinear body-wave onsets from diffuse local vibration:

  ```math
  R \;=\; 1 - \frac{\lambda_{2} + \lambda_{3}}{2\,\lambda_{1}}
  ```

* **Vertical-radial coherence:** magnitude-squared coherence identifies retrograde Rayleigh-wave energy. The classification gate is γ² > 0.70 together with a stable phase lag of about 90°.

  ```math
  \gamma^{2}_{ZR}(f) \;=\; \frac{|G_{ZR}(f)|^{2}}{G_{ZZ}(f)\,G_{RR}(f)}
  ```

### 4. Filtering and Triggering
* **Real-time trigger path:** a **causal** 4th-order Butterworth high-pass at f<sub>c</sub> = 0.5 Hz, plus narrowband IIR notches at 50 Hz mains and identified mechanical harmonics. Zero-phase forward-backward filtering is non-causal, so it can't run sample by sample in real time. It is used only in windowed offline analyses.
* **STA/LTA:** each conditioned sample y<sub>n</sub> (or 3-component energy Z²+N²+E² via `update_energy`) updates two window sums in O(1):

```math
\mathrm{STA}_n = \mathrm{STA}_{n-1} + \frac{y_n^{2} - y_{n-N_s}^{2}}{N_s}, \qquad
\mathrm{LTA}_n = \mathrm{LTA}_{n-1} + \frac{y_n^{2} - y_{n-N_l}^{2}}{N_l}, \qquad
\eta_n = \frac{\mathrm{STA}_n}{\mathrm{LTA}_n}
```

The sums are Neumaier-compensated, so adding and removing tens of millions of terms does not accumulate rounding error, and no ratio is reported until the long window is full. Defaults: N<sub>s</sub> = 1 s, N<sub>l</sub> = 10 s, on/off thresholds 3.5 / 1.5 with ObsPy `trigger_onset` semantics. A data gap closes any open trigger at the last good sample and restarts filter state and warm-up rather than bridging the hole. The recursive (exponentially weighted) variant of Withers et al. (1998) is also provided. In Phase 2, candidates are passed to the polarization gate before any alert is raised.

---

## 🎯 Frequency-Band Scope (Aligned to the 0.5-27 Hz Nominal Response)

| Band | Target Signal | Primary Channels | Claim Level |
|---|---|---|---|
| 1.0-20 Hz | Local and regional P/S arrivals (Bengal Basin, Shillong Plateau, Himalayan arc, northern Andaman-Sumatra) | EHZ, EHN, EHE | Primary |
| ~2-12 Hz | RCC frame sway and torsional modes (HVSR, structural health monitoring) | All 6 channels | Primary |
| 0.5-2.5 Hz | Short-period coastal and shelf microseisms (Northern Bay of Bengal, site < 35 km inland) | EHZ | Primary |
| 0.2-0.5 Hz | Secondary-microseism roll-off during cyclonic swell | EHZ | Conditional on SNR: water-level-regularized response deconvolution, no primary claims |
| 0.05-0.15 Hz | Primary microseisms | not yet | Out of scope (requires a long-period broadband vault sensor) |

**External validation sources:**
* **Seismic arrivals:** NCS India, IRIS/EarthScope FDSN and GEOFON (GFZ), using iasp91 and ak135 travel times.
* **Microseism power:** INCOIS wave-rider buoys and ECMWF ERA5 wave hindcasts (H<sub>s</sub>, T<sub>p</sub>).
* **Wind control variable:** IMD surface observations from the stations nearest the site (to be identified and confirmed before analysis).

---

## ⏱️ Timing Budget

| Stage | Owner | Value | Basis |
|---|---|---|---|
| **4.1** Sample timestamp accuracy | Explorer GNSS / acquisition | Millisecond-level per the vendor; **not yet measured**. Timestamps are whole milliseconds and the firmware adds a fixed 10 ms (`DATA_TIMESTAMP_OFFSET_MS`) | Explorer README and firmware `settings.h`, `main.c` @ `dde90ce`; measured in the Phase 1 report |
| **4.2** Device protocol framing + transport | Explorer → Observer → network | ~100 ms framing + ~1 ms localhost / ~50 ms WAN | Upstream; **cannot be reduced by downstream software** |
| **4.3a** Parse one 100 ms packet line (25 samples) | This crate | 134 ns (p10 130, p90 140) | Measured, `examples/bench.rs` |
| **4.3b** SPSC handoff, reader → DSP thread, one-way | This crate | 175 ns for the 4 KiB packet block actually moved (33.5 ns for an 8 B value) | Measured, cross-thread ping-pong, threads not pinned |
| **4.3c** HP + 2 notches + STA/LTA + hysteresis | This crate | 7.5 ns per sample, ≈ 0.19 µs per 25-sample line | Measured |
| **4.3** Downstream path for one 6-channel event, 3 channels triggered | This crate | **≈ 2.4 µs**, about 0.0024% of the 100 ms packet period | Sum of the above (6 parses, 6 handoffs, 3 × 25 DSP samples) |
| **4.3d** WAL write + Kafka serialization | This crate | not yet built | Milestone M2 (target 31 Dec 2026); measured when built |

Measured on an Apple M4 (MacBook Air, 10 cores, macOS 27.2.1, rustc 1.92.0, release build of `49c59b4`), median of 15 trials after a warm-up; raw output with p10/p90 in [`benchmarks/2026-11-28-apple-m4.txt`](benchmarks/2026-11-28-apple-m4.txt). The station host is measured separately in Phase 1. The system-level benefit is **not** earlier wall-clock arrival, since 4.2 is more than four orders of magnitude larger. The benefit is **deterministic tail latency** and headroom on a small edge host:

| Metric | Result | Basis |
|---|---|---|
| Peak memory of the daemon (ingestion and trigger) | **3.11 MB** maximum resident set, 2.36 MB peak footprint | `/usr/bin/time -l` while processing a 6-channel 250 SPS realtime stream |
| CPU at 6 ch × 250 SPS, 3 channels triggered | ≈ 0.0024% of one core (≈ 24 µs per second) | Derived from the measured per-line, per-handoff and per-sample costs |
| PPSD, one 1 h window at 250 SPS | 61 ms (once per 30 min per channel), on its own thread | Measured. Each PPSD channel holds one window as `f64`: 900 000 × 8 B = 7.2 MB at 250 SPS. The daemon's peak memory with PPSD enabled is not yet measured; the 3.11 MB above is without it |
| Ring overflows when paced (achieved 77× and 739× real time) | **0** | Mock Observer, 6 ch × 250 SPS, 120 s and 300 s |
| Ring overflows under an unpaced flood | **0** at 16 124× real time on the M4; non-zero on a 2-vCPU cloud VM | Overflows are counted, never stalled on: Observer disconnects clients that stall |
| Urban false-trigger reduction | Target > 70% vs single-channel STA/LTA | Phase 2 (polarization gate); manually reviewed 10-day catalog |
| Frames dropped across a link outage | **0** of 8 412 (Linux) and 0 of 5 988 (Apple silicon) across a 20 s sink outage, Observer v4.12.0 | Sequence-gap audit, stream digest and sample-by-sample check after the forced outage; data that never reaches the daemon (Observer or daemon down) is outside this guarantee |

---

## 🗺️ Phased Collaboration Roadmap (Agreed Phase 1 Gate)

- [x] **Phase 0 (Completed):** SPSC ring buffer and O(1) STA/LTA prototype.
- [x] **Phase 1 software, ingestion and trigger path (v0.2):** Forwarder protocol, continuity audit, causal conditioning and STA/LTA, verified against Observer, SciPy and ObsPy, with a mock Observer for hardware-free testing.
- [ ] **Phase 1 Gate (Station Commissioning & 10-Day Baseline Report):**
  - [ ] Installation of the AnyShake Explorer on its three leveling feet at the Phase 1 site, levelled and aligned to true north, with a low-ripple 9-12 V DC supply ([commissioning log](docs/station/commissioning-log.md)).
  - [ ] A stable, 24/7 publicly accessible live AnyShake Observer webpage and real-time waveform feed for featuring on [anyshake.org](https://anyshake.org/).
  - [ ] At least 10 consecutive days of uninterrupted monitoring and data-quality evaluation.
  - [ ] An **Initial Technical Report** to the AnyShake Team covering:
    - station uptime, RS-232/RS-485 link stability and waveform continuity;
    - 0.5-27 Hz PPSD, compared with NLNM/NHNM where those are defined (periods from 0.1 s, so 0.5 to 10 Hz), for day/night and calm/windy periods;
    - an HVSR baseline of the Phase 1 site with its SESAME verdict, for the velocity triad and, separately, the acceleration triad;
    - GNSS timing accuracy and clock drift, measured rather than assumed.
### Engineering schedule

The software below is built and validated without hardware, ahead of need; deploying it on the station follows the phases agreed with the AnyShake Team. Each milestone is marked done only when its acceptance test passes in CI or in the Phase 1 report.

| Milestone | Deliverable | Acceptance test | Target | Status |
| :--- | :--- | :--- | :--- | :--- |
| **M1** | Nakamura HVSR (Konno-Ohmachi smoothing, window selection) with the SESAME (2004) reliability and clear-peak criteria, live in the daemon | Same windows as an independent reference implementation: H/V curve agreement to a stated numerical tolerance and identical criterion-by-criterion SESAME verdicts; synthetic layered-site cases with a known resonance | 15 Dec 2026 | **Done 2 Dec 2026**: hvsrpy 2.1.0 agreement to 1.8×10⁻¹⁴ with identical verdicts; damped-layer site recovered within 0.2% |
| **M2** | Crash-consistent circular write-ahead log with replay at the original timestamps (GNSS time on the E-C111G) | Crash fuzzing: process killed at random points, recovery yields an exact prefix of what was written; forced link-down replay through the official Observer end to end with **0** frames lost, checked sample by sample | 31 Dec 2026 | **Done, 6 Dec 2026: v0.8.0, [DOI 10.5281/zenodo.24899034](https://doi.org/10.5281/zenodo.24899034).** Log verified under a simulated power-cut and torn-write model (3 Dec) and 3 000 kills of a real writer (4 Dec); forced link-down replay through the official Observer, 0 records lost, every sample exact, on Linux and Apple silicon (4 Dec), and in CI on both |
| **M3** | 6-channel polarization gate on STA/LTA candidates | Stage A: ROC on synthetic body-wave and structural-resonance wavefields (31 Jan 2027). Stage B: false-trigger reduction against a manually reviewed Phase 1 catalog, target > 70% | 31 Jan 2027 (A) | **Stage A in progress.** Features verified; runs 1 and 2 (15 Dec 2026) recorded with their misses. Run 3 (24 Dec 2026, [pre-registered](docs/m3/run3-preregistration.md)): the pooled targets pass on three fresh seeds, on synthetic data from this generator only, but bursts alone are rejected 84 to 88 % and the concentration feature is shown to track peak frequency; [results and limits](docs/m3/run3-results.md). Next: a scale-invariant narrowness feature and a burst-only target, fixed before the run |
| **M4** | Station host footprint and timing | Peak memory with live PPSD and HVSR, CPU per second of data, and GNSS timestamp accuracy measured on the station host | At commissioning | Awaiting hardware |

- [ ] **Phase 2 (Scope Agreed Jointly after Phase 1 Evaluation):** The polarization gate, Kafka replay from the WAL, the `anyshake-hil-bench` replay suite, and open coastal Bengal Basin noise-floor and microseism datasets with a pre-print (`arXiv physics.geo-ph / cs.DC`).

---

## 🏛️ Station Metadata & Attribution

| Field | Value |
|---|---|
| **Station** | Bengal Basin Coastal Seismic Station |
| **General location** | Purba Medinipur, West Bengal, India (≈ 21.88° N, 87.59° E) |
| **Site** | Recorded at installation in the [commissioning log](docs/station/commissioning-log.md), with its floor level |
| **Instrument** | AnyShake Explorer E-C111G: 3-ch 4.5 Hz velocity geophone (EHZ/EHN/EHE) + 3-ch MEMS accelerometer (ENZ/ENN/ENE) |
| **Channel codes** | `EH?` / `EN?` (Observer's defaults). Strict SEED band codes for a short-period sensor: `E` for 80 to < 250 SPS, `D` for 250 to < 1000 SPS, so 250 SPS data are strictly `DH?` / `DN?` |
| **Timing** | GNSS-disciplined; accuracy to be measured in Phase 1 (vendor: millisecond-level) |
| **Power** | Low-ripple 9-12 V DC to the instrument with battery backup; the as-built configuration and its measured uptime are documented in the Phase 1 report |
| **Site network** | Recorded at installation |
| **Operator** | **Nayan Pandit**, UG Computer Science Researcher, Indian Institute of Technology (IIT) |

**Licensing and authorship:**
* **Software:** MIT License.
* **Waveform data and datasets:** CC-BY 4.0.
* **Authorship:** determined by actual research and engineering contribution. Contributing AnyShake Team members are welcome as co-authors.

**Acknowledgment:** This work is built on [**AnyShake Explorer & AnyShake Observer**](https://anyshake.org/) by the **AnyShake Project and SensePlex Limited** (*"Listen to the whispering earth."*). Every report, dataset, presentation and manuscript from this station cites the AnyShake Project.

---

## 📝 Citing

If this software contributes to your work, please cite it. All versions: [10.5281/zenodo.24899033](https://doi.org/10.5281/zenodo.24899033) (always resolves to the latest release; each release also has its own DOI, listed on that page, e.g. v0.8.0: [10.5281/zenodo.24899034](https://doi.org/10.5281/zenodo.24899034)). [`CITATION.cff`](CITATION.cff) has the details, and GitHub shows them under "Cite this repository":

> Pandit, N. (2026). *anyshake-spsc-bridge: a non-intrusive Rust companion for AnyShake Observer* [Computer software]. Zenodo. https://doi.org/10.5281/zenodo.24899033
 Please also cite the AnyShake Project, and the reference implementations this crate is verified against (ObsPy, hvsrpy), listed below.

---

## 📚 References

**Methods implemented**

1. Peterson, J. (1993). *Observations and modeling of seismic background noise.* U.S. Geological Survey Open-File Report 93-322. [doi:10.3133/ofr93322](https://doi.org/10.3133/ofr93322)
2. McNamara, D. E., & Buland, R. P. (2004). Ambient noise levels in the continental United States. *Bulletin of the Seismological Society of America*, 94(4), 1517-1527. [doi:10.1785/012003001](https://doi.org/10.1785/012003001)
3. Nakamura, Y. (1989). A method for dynamic characteristics estimation of subsurface using microtremor on the ground surface. *Quarterly Report of the Railway Technical Research Institute*, 30(1), 25-33.
4. Konno, K., & Ohmachi, T. (1998). Ground-motion characteristics estimated from spectral ratio between horizontal and vertical components of microtremor. *Bulletin of the Seismological Society of America*, 88(1), 228-241. [doi:10.1785/BSSA0880010228](https://doi.org/10.1785/BSSA0880010228)
5. SESAME Team (2004). *Guidelines for the implementation of the H/V spectral ratio technique on ambient vibrations: measurements, processing and interpretation.* SESAME European research project, WP12, Deliverable D23.12. [earth-prints.org/handle/2122/8423](https://www.earth-prints.org/handle/2122/8423)
6. Withers, M., Aster, R., Young, C., Beiriger, J., Harris, M., Moore, S., & Trujillo, J. (1998). A comparison of select trigger algorithms for automated global seismic phase and event detection. *Bulletin of the Seismological Society of America*, 88(1), 95-106.
7. Neumaier, A. (1974). Rundungsfehleranalyse einiger Verfahren zur Summation endlicher Summen. *ZAMM*, 54, 39-51.

**Methods scheduled (milestone M3)**

8. Vidale, J. E. (1986). Complex polarization analysis of particle motion. *Bulletin of the Seismological Society of America*, 76(5), 1393-1405.
9. Jurkevics, A. (1988). Polarization analysis of three-component array data. *Bulletin of the Seismological Society of America*, 78(5), 1725-1743.

**Reference implementations this crate is verified against**

10. Beyreuther, M., Barsch, R., Krischer, L., Megies, T., Behr, Y., & Wassermann, J. (2010). ObsPy: A Python toolbox for seismology. *Seismological Research Letters*, 81(3), 530. [doi:10.1785/gssrl.81.3.530](https://doi.org/10.1785/gssrl.81.3.530)
11. Vantassel, J. P. (2025). hvsrpy: An open-source Python package for microtremor and earthquake horizontal-to-vertical spectral ratio processing. *Seismological Research Letters*, 96(4), 2671-2682. [doi:10.1785/0220240395](https://doi.org/10.1785/0220240395); software: [doi:10.5281/zenodo.3666956](https://doi.org/10.5281/zenodo.3666956) (version 2.1.0 used here).
