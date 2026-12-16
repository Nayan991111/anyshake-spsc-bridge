//! M3 Stage A: how well do three polarization features, computed on one
//! STA/LTA candidate window of a six-channel E-C111G (velocity triad plus
//! acceleration triad), tell ground motion that is a seismic body wave from
//! the two false-trigger sources a home station meets: structural
//! resonance (building sway) and a disturbance in one sensor's electronics?
//!
//! ```text
//! cargo run --release --example polarization_roc -- [--n 1000]
//!     [--dev-seed 20261215] [--holdout-seed 20261216] [--csv FILE]
//!     [--min-struct-rej 90] [--min-glitch-rej 95]
//! ```
//!
//! Synthetic wavefields, 512 samples (2.048 s) at 250 SPS, deterministic for
//! a seed. Ground velocity is synthesised; the velocity triad records it and
//! the acceleration triad records its derivative, each with independent
//! white noise. Instrument responses are taken as flat in the band (stated
//! assumption: the gate is meant for 0.5 to 27 Hz, where the E-C111G
//! response is nominally flat).
//!
//! * `P`: Ricker pulse, 2 to 12 Hz, along the ray; azimuth 0 to 360 deg,
//!   incidence 5 to 60 deg.
//! * `S`: the same pulse perpendicular to the ray, half SH (horizontal), half
//!   SV (in the vertical plane of the ray).
//! * `sway`: horizontal tone 1 to 10 Hz with 20 % slow amplitude modulation
//!   lasting the whole window, vertical leakage 0 to 10 %.
//! * `burst`: the same horizontal tone under a Gaussian envelope of 0.08 to
//!   0.25 s standard deviation (a structure ringing after a door slam),
//!   duration-matched to the pulses.
//! * `glitch`: a decaying step (time constant 20 ms) on the velocity triad
//!   only; the acceleration triad records noise alone.
//!
//! Signal to noise ratio (peak signal over noise standard deviation) is 2 to
//! 30 on the velocity triad and a third of that on the acceleration triad,
//! a stated assumption that the MEMS accelerometer is the noisier sensor.
//!
//! Features (src/polarization.rs): Flinn rectilinearity and incidence on the
//! velocity triad; spectral concentration (0.5 to 27 Hz); triad agreement
//! (lags up to 10 samples, both triads low-passed at 27 Hz).
//!
//! Run 1 (commit 351befc, seed 20261215, its generator then seeded as
//! `seed | 1`) tested H1 to H3 and a gate with
//! thresholds fixed in advance. H1 was not supported (AUC 0.918) and the
//! gate kept only 4.2 % of P waves: the agreement was computed broadband,
//! where differentiating the velocity triad amplifies its noise. This run,
//! written before it was executed (15 Dec 2026), changes three things: the
//! agreement is low-passed at 27 Hz, the duration-matched `burst` class
//! tests H1 without the duration confound, and the gate's thresholds are
//! chosen on the development seed and judged only on a holdout seed.
//!
//! Hypotheses, judged on the holdout seed:
//! * H1b: rectilinearity does not separate SH from a duration-matched
//!   burst: AUC between 0.25 and 0.75.
//! * H2: spectral concentration separates SH from sway: AUC >= 0.90.
//! * H3: low-passed triad agreement separates ground motion (P, S, sway,
//!   burst) from a one-sensor glitch: AUC >= 0.95.
//! * H4: the gate chosen on the development seed keeps >= 80 % of body
//!   waves on the holdout while rejecting >= 90 % of structural windows
//!   (sway and burst together) and >= 95 % of glitches.
//!
//! Gate: keep a candidate as seismic if agreement >= a and not
//! (concentration >= c and incidence >= i). On the development seed, a, c
//! and i are taken from a fixed grid (a from 0.10 to 0.95 by 0.05, c from
//! 0.30 to 0.95 by 0.05, i in 50, 60, 70, 80 deg) as the combination that
//! keeps the most body waves while rejecting >= 90 % of structural windows
//! and >= 95 % of glitches; ties go to the first combination in that order.
//!
//! Run 3 is pre-registered in docs/m3/run3-preregistration.md: the same
//! grid with a selection margin (`--min-struct-rej 92 --min-glitch-rej 97`),
//! judged on fresh holdout seeds. The defaults reproduce run 2.
//!
//! AUC is the Mann-Whitney probability that a random window of the second
//! class scores higher than one of the first (ties count half), so 0.5 is
//! chance and 1.0 perfect separation in the stated direction.

use anyshake_spsc_bridge::polarization::{flinn, spectral_concentration, triad_agreement};
use std::f64::consts::PI;
use std::io::Write;

const FS: f64 = 250.0;
const N: usize = 512;

struct Rng(u64);
impl Rng {
    /// A distinct, non-zero xorshift state for every seed (SplitMix64 of
    /// the seed), so neighbouring seeds give unrelated streams.
    fn seeded(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        Rng(if z == 0 { 0x2545_F491_4F6C_DD1D } else { z })
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// Uniform in [0, 1), 53 bits.
    fn uni(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.uni()
    }
    /// Standard normal (Box-Muller, one value per call).
    fn normal(&mut self) -> f64 {
        let u1 = 1.0 - self.uni();
        let u2 = self.uni();
        (-2.0 * u1.ln()).sqrt() * (2.0 * PI * u2).cos()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Class {
    P,
    Sh,
    Sv,
    Sway,
    Burst,
    Glitch,
}

impl Class {
    fn name(self) -> &'static str {
        match self {
            Class::P => "P",
            Class::Sh => "SH",
            Class::Sv => "SV",
            Class::Sway => "sway",
            Class::Burst => "burst",
            Class::Glitch => "glitch",
        }
    }
}

/// A feature of a window, for the AUC table.
type Feature = fn(&Row) -> f64;

struct Row {
    class: Class,
    vel: [Vec<f64>; 3],
    acc: [Vec<f64>; 3],
    snr: f64,
    rect: f64,
    inc: f64,
    conc: f64,
    agree: f64,
}

/// Ground velocity (Z, N, E) for one window of a class.
fn ground(class: Class, rng: &mut Rng) -> [Vec<f64>; 3] {
    let t: Vec<f64> = (0..N).map(|k| k as f64 / FS).collect();
    let az = rng.range(0.0, 360.0).to_radians();
    let inc = rng.range(5.0, 60.0).to_radians();
    match class {
        Class::P | Class::Sh | Class::Sv => {
            let f0 = rng.range(2.0, 12.0);
            let t0 = rng.range(0.6, 1.4);
            let w: Vec<f64> = t
                .iter()
                .map(|&x| {
                    let a = (PI * f0 * (x - t0)).powi(2);
                    (1.0 - 2.0 * a) * (-a).exp()
                })
                .collect();
            let d = match class {
                Class::P => [inc.cos(), inc.sin() * az.cos(), inc.sin() * az.sin()],
                Class::Sh => [0.0, -az.sin(), az.cos()],
                _ => [inc.sin(), -inc.cos() * az.cos(), -inc.cos() * az.sin()],
            };
            d.map(|c| w.iter().map(|x| c * x).collect())
        }
        Class::Sway => {
            let f = rng.range(1.0, 10.0);
            let (ph, ph2) = (rng.range(0.0, 2.0 * PI), rng.range(0.0, 2.0 * PI));
            let leak = rng.range(0.0, 0.1);
            let s: Vec<f64> = t
                .iter()
                .map(|&x| {
                    (2.0 * PI * f * x + ph).sin() * (1.0 + 0.2 * (2.0 * PI * 0.3 * x + ph2).sin())
                        / 1.2
                })
                .collect();
            [leak, az.cos(), az.sin()].map(|c| s.iter().map(|x| c * x).collect())
        }
        Class::Burst => {
            let f = rng.range(1.0, 10.0);
            let ph = rng.range(0.0, 2.0 * PI);
            let (t0, sd) = (rng.range(0.6, 1.4), rng.range(0.08, 0.25));
            let leak = rng.range(0.0, 0.1);
            let s: Vec<f64> = t
                .iter()
                .map(|&x| (2.0 * PI * f * x + ph).sin() * (-0.5 * ((x - t0) / sd).powi(2)).exp())
                .collect();
            [leak, az.cos(), az.sin()].map(|c| s.iter().map(|x| c * x).collect())
        }
        Class::Glitch => {
            let at = rng.range(0.3, 1.7);
            let s: Vec<f64> = t
                .iter()
                .map(|&x| {
                    if x >= at {
                        (-(x - at) / 0.02).exp()
                    } else {
                        0.0
                    }
                })
                .collect();
            // Random direction on the sphere.
            let (u, v) = (rng.range(-1.0, 1.0), rng.range(0.0, 2.0 * PI));
            let r = (1.0 - u * u).sqrt();
            [u, r * v.cos(), r * v.sin()].map(|c| s.iter().map(|x| c * x).collect())
        }
    }
}

fn derivative(x: &[f64]) -> Vec<f64> {
    (0..x.len())
        .map(|k| {
            let (a, b) = (k.saturating_sub(1), (k + 1).min(x.len() - 1));
            (x[b] - x[a]) * FS / (b - a) as f64
        })
        .collect()
}

fn peak(c: &[Vec<f64>; 3]) -> f64 {
    c.iter().flatten().fold(0.0f64, |m, x| m.max(x.abs()))
}

fn window(class: Class, rng: &mut Rng) -> Row {
    let g = ground(class, rng);
    let snr = rng.range(2.0, 30.0);
    let gpk = peak(&g);
    let vel: [Vec<f64>; 3] =
        std::array::from_fn(|c| g[c].iter().map(|x| x + rng.normal() * gpk / snr).collect());
    let acc_clean: [Vec<f64>; 3] = if class == Class::Glitch {
        std::array::from_fn(|_| vec![0.0; N])
    } else {
        std::array::from_fn(|c| derivative(&g[c]))
    };
    // Noise level of the accelerometer: a third of the velocity SNR, scaled
    // to what this motion's acceleration would be (for a glitch, to the
    // acceleration of the velocity triad's own signal, so the noise level is
    // comparable).
    let apk = if class == Class::Glitch {
        peak(&std::array::from_fn(|c| derivative(&g[c])))
    } else {
        peak(&acc_clean)
    };
    let acc: [Vec<f64>; 3] = std::array::from_fn(|c| {
        acc_clean[c]
            .iter()
            .map(|x| x + rng.normal() * apk / (snr / 3.0))
            .collect()
    });
    let f = flinn(&vel[0], &vel[1], &vel[2], 0.0).expect("window has motion");
    let (_, conc) =
        spectral_concentration(&vel[0], &vel[1], &vel[2], FS, 0.5, 27.0).expect("power in band");
    let agree = triad_agreement(
        [&vel[0], &vel[1], &vel[2]],
        [&acc[0], &acc[1], &acc[2]],
        FS,
        10,
        Some(27.0),
    )
    .expect("motion on both triads");
    Row {
        class,
        vel,
        acc,
        snr,
        rect: f.rectilinearity,
        inc: f.incidence_deg,
        conc,
        agree,
    }
}

/// P(score of a `hi` window > score of a `lo` window), ties half.
fn auc(lo: &[f64], hi: &[f64]) -> f64 {
    let mut s = 0.0;
    for &a in lo {
        for &b in hi {
            s += if b > a {
                1.0
            } else if b == a {
                0.5
            } else {
                0.0
            };
        }
    }
    s / (lo.len() * hi.len()) as f64
}

const BODY: [Class; 3] = [Class::P, Class::Sh, Class::Sv];
const STRUCT: [Class; 2] = [Class::Sway, Class::Burst];
const MOTION: [Class; 5] = [Class::P, Class::Sh, Class::Sv, Class::Sway, Class::Burst];

fn population(seed: u64, n: usize) -> Vec<Row> {
    let mut rng = Rng::seeded(seed);
    let mut rows = Vec::new();
    for i in 0..n {
        rows.push(window(Class::P, &mut rng));
        rows.push(window(
            if i % 2 == 0 { Class::Sh } else { Class::Sv },
            &mut rng,
        ));
        rows.push(window(Class::Sway, &mut rng));
        rows.push(window(Class::Burst, &mut rng));
        rows.push(window(Class::Glitch, &mut rng));
    }
    rows
}

#[derive(Clone, Copy)]
struct Gate {
    a: f64,
    c: f64,
    i: f64,
}

impl Gate {
    fn keep(&self, r: &Row) -> bool {
        r.agree >= self.a && !(r.conc >= self.c && r.inc >= self.i)
    }
    fn kept(&self, rows: &[Row], cs: &[Class]) -> (usize, usize) {
        let all: Vec<&Row> = rows.iter().filter(|r| cs.contains(&r.class)).collect();
        (all.iter().filter(|r| self.keep(r)).count(), all.len())
    }
}

/// The grid search of the header, on the development rows. A combination
/// qualifies when it rejects at least `min_struct` percent of structural
/// windows and `min_glitch` percent of glitches (run 2: 90 and 95).
fn select(rows: &[Row], min_struct: usize, min_glitch: usize) -> Option<Gate> {
    let mut best: Option<(usize, Gate)> = None;
    for ai in 2..=19 {
        for ci in 6..=19 {
            for i in [50.0, 60.0, 70.0, 80.0] {
                let g = Gate {
                    a: ai as f64 * 0.05,
                    c: ci as f64 * 0.05,
                    i,
                };
                let (sk, sn) = g.kept(rows, &STRUCT);
                let (gk, gn) = g.kept(rows, &[Class::Glitch]);
                if (sn - sk) * 100 < sn * min_struct || (gn - gk) * 100 < gn * min_glitch {
                    continue;
                }
                let (bk, _) = g.kept(rows, &BODY);
                if best.as_ref().map_or(true, |(b, _)| bk > *b) {
                    best = Some((bk, g));
                }
            }
        }
    }
    best.map(|(_, g)| g)
}

fn main() {
    let mut n = 1000usize;
    let (mut dev_seed, mut holdout_seed) = (20_261_215u64, 20_261_216u64);
    let mut csv: Option<String> = None;
    let mut dump: Option<String> = None;
    let (mut min_struct, mut min_glitch) = (90usize, 95usize);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let v = args.next().unwrap_or_default();
        match a.as_str() {
            "--n" => n = v.parse().expect("--n"),
            "--dev-seed" => dev_seed = v.parse().expect("--dev-seed"),
            "--holdout-seed" => holdout_seed = v.parse().expect("--holdout-seed"),
            "--csv" => csv = Some(v),
            "--dump" => dump = Some(v),
            "--min-struct-rej" => min_struct = v.parse().expect("--min-struct-rej"),
            "--min-glitch-rej" => min_glitch = v.parse().expect("--min-glitch-rej"),
            _ => {
                eprintln!("usage: polarization_roc [--n N] [--dev-seed S] [--holdout-seed S] [--csv FILE] [--dump FILE] [--min-struct-rej PCT] [--min-glitch-rej PCT]");
                std::process::exit(2);
            }
        }
    }
    let dev = population(dev_seed, n);
    if min_struct > 100 || min_glitch > 100 {
        eprintln!("--min-struct-rej and --min-glitch-rej are percentages, 0 to 100");
        std::process::exit(2);
    }
    let gate = select(&dev, min_struct, min_glitch)
        .expect("no gate on the grid meets the rejection constraints on the development seed");
    let rows = population(holdout_seed, n);
    if let Some(path) = &csv {
        let mut f = std::fs::File::create(path).expect("csv");
        writeln!(
            f,
            "class,snr,rectilinearity,incidence_deg,concentration,agreement"
        )
        .unwrap();
        for r in &rows {
            writeln!(
                f,
                "{},{:?},{:?},{:?},{:?},{:?}",
                r.class.name(),
                r.snr,
                r.rect,
                r.inc,
                r.conc,
                r.agree
            )
            .unwrap();
        }
    }
    if let Some(path) = &dump {
        // The first 25 holdout windows, raw, with their features, for an
        // independent recomputation.
        let mut f = std::fs::File::create(path).expect("dump");
        for r in rows.iter().take(25) {
            writeln!(
                f,
                "[{}] {:?} {:?} {:?} {:?}",
                r.class.name(),
                r.rect,
                r.inc,
                r.conc,
                r.agree
            )
            .unwrap();
            for c in r.vel.iter().chain(r.acc.iter()) {
                let line: Vec<String> = c.iter().map(|x| format!("{x:?}")).collect();
                writeln!(f, "{}", line.join(" ")).unwrap();
            }
        }
    }
    let pick = |cs: &[Class], key: Feature| -> Vec<f64> {
        rows.iter()
            .filter(|r| cs.contains(&r.class))
            .map(key)
            .collect()
    };
    println!(
        "polarization_roc: holdout seed {holdout_seed}, {} windows ({n} each of P, S, sway, burst, glitch; S half SH, half SV)",
        rows.len()
    );
    println!("  AUC = P(second class scores higher than first)");
    let feats: [(&str, Feature); 4] = [
        ("rectilinearity", |r| r.rect),
        ("incidence", |r| r.inc),
        ("concentration", |r| r.conc),
        ("agreement", |r| r.agree),
    ];
    for (name, key) in feats {
        println!(
            "  {name:<15} body<sway {:.4}  SH<sway {:.4}  SH<burst {:.4}  glitch<motion {:.4}",
            auc(&pick(&BODY, key), &pick(&[Class::Sway], key)),
            auc(&pick(&[Class::Sh], key), &pick(&[Class::Sway], key)),
            auc(&pick(&[Class::Sh], key), &pick(&[Class::Burst], key)),
            auc(&pick(&[Class::Glitch], key), &pick(&MOTION, key)),
        );
    }
    let verdict = |ok: bool| if ok { "supported" } else { "NOT supported" };
    let h1 = auc(
        &pick(&[Class::Sh], |r| r.rect),
        &pick(&[Class::Burst], |r| r.rect),
    );
    let h2 = auc(
        &pick(&[Class::Sh], |r| r.conc),
        &pick(&[Class::Sway], |r| r.conc),
    );
    let h3 = auc(
        &pick(&[Class::Glitch], |r| r.agree),
        &pick(&MOTION, |r| r.agree),
    );
    println!(
        "  H1b rectilinearity does not separate SH from burst (0.25..0.75): {h1:.4} {}",
        verdict((0.25..=0.75).contains(&h1))
    );
    println!(
        "  H2  concentration separates SH from sway (>= 0.90):             {h2:.4} {}",
        verdict(h2 >= 0.90)
    );
    println!(
        "  H3  agreement separates motion from a glitch (>= 0.95):         {h3:.4} {}",
        verdict(h3 >= 0.95)
    );
    println!(
        "  gate chosen on dev seed {dev_seed}: agreement >= {:.2} and not (concentration >= {:.2} and incidence >= {:.0} deg)",
        gate.a, gate.c, gate.i
    );
    println!(
        "    selected for >= {min_struct} % structural and >= {min_glitch} % glitch rejection on the dev seed"
    );
    for (label, set) in [("dev", &dev), ("holdout", &rows)] {
        print!("    {label:<8}");
        for c in [
            Class::P,
            Class::Sh,
            Class::Sv,
            Class::Sway,
            Class::Burst,
            Class::Glitch,
        ] {
            let (k, t) = gate.kept(set, &[c]);
            print!(" {} {:.1}%", c.name(), 100.0 * k as f64 / t as f64);
        }
        println!();
    }
    let (bk, bn) = gate.kept(&rows, &BODY);
    let (sk, sn) = gate.kept(&rows, &STRUCT);
    let (gk, gn) = gate.kept(&rows, &[Class::Glitch]);
    let body_kept = bk as f64 / bn as f64;
    let struct_rej = 1.0 - sk as f64 / sn as f64;
    let glitch_rej = 1.0 - gk as f64 / gn as f64;
    println!(
        "  H4  holdout: body kept {:.1} % (>= 80), structural rejected {:.1} % (>= 90), glitch rejected {:.1} % (>= 95): {}",
        100.0 * body_kept,
        100.0 * struct_rej,
        100.0 * glitch_rej,
        verdict(body_kept >= 0.80 && struct_rej >= 0.90 && glitch_rej >= 0.95)
    );
    for (lo, hi) in [(2.0, 5.0), (5.0, 10.0), (10.0, 30.0)] {
        let sub: Vec<&Row> = rows
            .iter()
            .filter(|r| BODY.contains(&r.class) && r.snr >= lo && r.snr < hi)
            .collect();
        let k = sub.iter().filter(|r| gate.keep(r)).count();
        println!(
            "    body waves, SNR {lo:>4} to {hi:>4}: {k} of {} kept ({:.1} %)",
            sub.len(),
            100.0 * k as f64 / sub.len() as f64
        );
    }
}
