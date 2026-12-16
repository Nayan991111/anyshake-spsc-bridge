# M3 Stage A, run 3: pre-registration

Written 16 Dec 2026, before run 3 was executed. The git commit that adds
this file is its timestamp. No window from the run 3 holdout seeds below had
been generated when it was written.

## What run 2 left open

Run 2 (commit 98add43) failed H4 by a small margin: on holdout seeds
20261216, 20261217 and 20261218 the gate rejected 88.5 to 89.6 % of
structural windows against a target of 90 %. On the development seed
(20261215) the selected gate rejected 90.05 %, so the grid picked a gate on
the edge of the constraint and the holdout fell 0.4 to 1.5 points below it.

## Diagnosis, development seed only

Gate of run 2: agreement >= 0.15 and not (concentration >= 0.75 and
incidence >= 80 deg). On the development seed it keeps 196 of 1000 burst
windows. 195 of those 196 pass because their spectral concentration is below
0.75 (quartiles 0.633, 0.676, 0.723); their incidence is near horizontal
(quartiles 85.3, 86.9, 88.2 deg). Short, low-frequency bursts are
near-horizontal pulses, which is what an SH wave is too.

## What changes, and what is dropped

* **Dropped: a duration feature.** The `burst` class is duration-matched to
  the body-wave pulses by construction (Gaussian envelope of 0.08 to 0.25 s
  standard deviation). A duration feature could separate them only through
  an artifact of the generator, so it would prove nothing.
* **Changed: a selection margin.** On the development seed the grid now
  requires >= 92 % structural and >= 97 % glitch rejection (run 2: 90 and
  95). The 2-point margin was chosen from the 0.4 to 1.5-point shortfall that
  run 2 measured on its holdouts, so seeds 20261216 to 20261218 are spent and
  are not used to judge run 3.
* **Unchanged:** the generator, the features, the grid, the tie rule, the
  window count (1000 per class) and every target below.

Selection under the new margin, development seed (allowed: selection is
what that seed is for): agreement >= 0.15 and not (concentration >= 0.70 and
incidence >= 80 deg); body waves kept 89.9 %, bursts kept 12.9 %, sway 0.0 %,
glitches 1.7 %. An independent Python grid over the `--csv` export of the
development seed selects the same gate.

## Hypotheses, judged on fresh holdout seeds 20261219, 20261220, 20261221

* **H4':** the gate chosen on the development seed under the margin keeps
  >= 80 % of body waves (P, SH, SV), rejects >= 90 % of structural windows
  (sway and burst together) and >= 95 % of glitches, **on each of the three
  holdout seeds**.
* H1b, H2 and H3 are re-reported on the same seeds with their run 2
  thresholds (0.25 to 0.75; >= 0.90; >= 0.95).
* Reported, not tested: body waves kept by SNR band, and SH kept, since the
  margin is expected to cost SH windows.

## Decision rule

H4' is supported only if all three holdout seeds pass. Any failure is
published as measured. No threshold, margin or feature is changed after the
holdouts are run, and no further seeds are added to rescue a result.

## Commands

```text
for s in 20261219 20261220 20261221; do
  cargo run --release --example polarization_roc -- \
    --holdout-seed $s --min-struct-rej 92 --min-glitch-rej 97 --csv run3_$s.csv
done
```

Every number in the run 3 report is recomputed independently in Python from
the three CSV exports before it is committed.
