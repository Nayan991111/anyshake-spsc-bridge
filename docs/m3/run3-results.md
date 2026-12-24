# M3 Stage A, run 3: results

Executed 24 Dec 2026 exactly as pre-registered in
[run3-preregistration.md](run3-preregistration.md) (commit 605414f, 16 Dec
2026). No threshold, margin, feature or seed was changed after the holdouts
ran. **Every result below is on synthetic data from this generator** and says
nothing yet about real ground motion.

## Pre-registered verdict

Gate selected on development seed 20261215 under the margin: agreement >=
0.15 and not (concentration >= 0.70 and incidence >= 80 deg). Five further
development seeds (20261301 to 20261305; exploratory, chosen and run after
the holdouts, not pre-registered) select the same gate:

```text
for d in 20261301 20261302 20261303 20261304 20261305; do
  cargo run --release -q --example polarization_roc -- --dev-seed $d \
    --holdout-seed $d --min-struct-rej 92 --min-glitch-rej 97 | grep "gate chosen"
done
```

| Holdout seed | Body kept | Structural rejected | Glitch rejected | H4' | H1b | H2 | H3 |
|---|---|---|---|---|---|---|---|
| 20261219 | 1802/2000 = 90.1 % | 1839/2000 = 92.0 % | 977/1000 = 97.7 % | supported | 0.7250 | 0.9984 | 0.9885 |
| 20261220 | 1800/2000 = 90.0 % | 1862/2000 = 93.1 % | 982/1000 = 98.2 % | supported | 0.7206 | 0.9982 | 0.9880 |
| 20261221 | 1799/2000 = 90.0 % | 1883/2000 = 94.2 % | 980/1000 = 98.0 % | supported | 0.7395 | 0.9981 | 0.9893 |

H4' is supported on all three seeds, on this generator. That is the whole of
what the pre-registered test shows.

## What the pooled figures hide (per class, Wilson 95 % intervals)

| Holdout seed | Bursts rejected | Sway rejected | SH kept | Body kept, SNR 2 to 5 |
|---|---|---|---|---|
| 20261219 | 841/1000 = 84.1 % [81.7, 86.2] | 998/1000 = 99.8 % [99.3, 99.9] | 409/500 = 81.8 % [78.2, 84.9] | 78/217 = 35.9 % [29.9, 42.5] |
| 20261220 | 864/1000 = 86.4 % [84.1, 88.4] | 998/1000 = 99.8 % [99.3, 99.9] | 415/500 = 83.0 % [79.5, 86.0] | 85/224 = 37.9 % [31.8, 44.5] |
| 20261221 | 883/1000 = 88.3 % [86.2, 90.1] | 1000/1000 = 100.0 % [99.6, 100.0] | 413/500 = 82.6 % [79.0, 85.7] | 74/210 = 35.2 % [29.1, 41.9] |

* **Bursts alone fall short of 90 %** on every seed; two of the three
  intervals lie wholly below 90. The pooled structural target passes only
  because sway is rejected almost completely.
* **Low-SNR body waves are mostly lost**, almost entirely through the
  agreement term: of the body windows below SNR 5 that were rejected, 139 of
  139, 138 of 139 and 136 of 136 fail agreement (the one exception fails the
  concentration and incidence term). The generator sets accelerometer noise
  relative to each window's own signal, so this loss is set by the
  generator's noise model and is not a measured property of the station.
* **The 90 % body figure depends on the SNR prior** (uniform on 2 to 30).
  Reweighting the same holdout rows to an SNR density proportional to 1/SNR
  gives 73.7, 73.8, 73.3 % kept; proportional to 1/SNR^2 gives 49.6, 50.2,
  48.2 %.
* **H1b's AUC of 0.72 to 0.74** is moderate separation near the 0.75 bound,
  not evidence that rectilinearity cannot separate SH from bursts. Within
  each class, rectilinearity rises with SNR (Pearson r 0.86 to 0.87 for
  bursts, 0.88 to 0.90 for SH). SNR is defined on peak amplitude, and SH
  pulses and bursts carry different energy at equal peak amplitude, so part
  of this AUC may reflect energy rather than polarization. Not yet tested.

## A defect in the concentration feature

`spectral_concentration` (src/polarization.rs) sums the power
within max(10 % of the peak frequency, 2 bins) of the peak frequency, over
0.5 to 27 Hz as the gate uses it. At 512 samples and 250 SPS a bin
is 0.488 Hz, so below 9.77 Hz the window is a fixed plus or minus 0.977 Hz.
`cargo run --release --example concentration_sweep` puts one noise-free
Ricker pulse through it from 2 to 12 Hz:

| f0 (Hz) | 2 | 3 | 4 | 5 | 6 | 8 | 10 | 12 |
|---|---|---|---|---|---|---|---|---|
| concentration | 0.917 | 0.753 | 0.617 | 0.516 | 0.441 | 0.339 | 0.275 | 0.231 |

The same pulse shape scores 0.917 at 2 Hz and 0.231 at 12 Hz, so the
feature mostly measures peak frequency. A noise-free horizontal S pulse at
2 or 3 Hz scores above the 0.70 threshold and, at an incidence of 80 deg or
more, is rejected as structural. The score still falls between the 11 and
12 Hz points, where the 10 % rule applies, so the 2-bin floor is not the
only cause. Run 4 replaces it; its acceptance
test is this sweep returning one value within plus or minus 0.02 from 2 to
12 Hz.

## Reproduction

* Every holdout figure above (counts, intervals, AUCs, SNR bands, prior
  sensitivity, correlations, rejection causes) is recomputed by
  `tools/m3/run3_recompute.py` (pure Python, no shared code with the Rust
  program), which also reselects the gate on the development seed; every
  value matches the Rust output. The exploratory seeds and the sweep are
  reproduced by the commands given with them.
* Linux x86-64 (rustc 1.97.0) and Apple M4 (macOS; toolchain not recorded
  in this run) print identical verdict lines on all three seeds. The CSV
  exports are **not** byte-identical across the two machines (SHA-256
  below). The likely cause is that the generator and features call the
  platform maths library (sin, cos, exp), which is not correctly rounded and
  differs between glibc and macOS; this is not yet confirmed. Where the
  first difference lies, and how large it is, is not yet measured.

| CSV | Linux x86-64 SHA-256 | Apple M4 SHA-256 |
|---|---|---|
| run3_20261219.csv | `3fec3e96bee819342b999ffa147db0c01d350ad1b5101399eb7024ba876dfdb5` | `cb908ec3e5b93214d4789d52c8f568ec55f82121b1d7a6e0dbdb73d731b44308` |
| run3_20261220.csv | `983da3bbfd10b1f1453e2df081956d03dd1f0ff33b7c74fd706cbe724e684343` | `41244311c406d57dbf342a231f2e41d122e55ccc02317ea17e98787b021e01dd` |
| run3_20261221.csv | `5173f674ed78ac5223099f6ac5259564896a2a9010c41c9c22b3ed727f8fdb2c` | `231c6ca57b36769ec58574c83acbc244438a913cf6040ce2a8468ed4e5435ff6` |

## What run 3 does not show, and what comes next

Holdout seeds are fresh draws from the same generator, so they test
sampling noise, not generalisation. Before any real-world sentence:

1. A scale-invariant narrowness feature that passes the sweep above.
2. Generator parameters (f0, duration, vertical leak) in the CSV export, one
   random stream per class, so results can be stratified and checked.
3. A burst-only rejection target as a primary hypothesis.
4. A fixed accelerometer noise floor in m/s^2, measured on the station's
   accelerometer channels in a quiet hour, replacing the signal-relative one.
5. A damped-sinusoid structural model and a second, independently written
   body-wave generator, written before the run, to test the gate outside the
   family it was tuned on.
6. Stage B on the real station: the gate frozen and committed before any
   real window is labelled, every trigger labelled blind to the gate, counts
   and intervals per class.
