//! M3 Stage A: how well do three polarization features, computed on one
//! STA/LTA candidate window of a six-channel E-C111G (velocity triad plus
//! acceleration triad), tell ground motion that is a seismic body wave from
//! the two false-trigger sources a home station meets: structural
//! resonance (building sway) and a disturbance in one sensor's electronics?
//!
//! ```text
//! cargo run --release --example polarization_roc -- [--n 1000] [--seed 20261215] [--csv FILE]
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
//! * `glitch`: a decaying step (time constant 20 ms) on the velocity triad
//!   only; the acceleration triad records noise alone.
//!
//! Signal to noise ratio (peak signal over noise standard deviation) is 2 to
//! 30 on the velocity triad and a third of that on the acceleration triad,
//! a stated assumption that the MEMS accelerometer is the noisier sensor.
//!
//! Features (src/polarization.rs): Flinn rectilinearity and incidence on the
//! velocity triad; spectral concentration (0.5 to 27 Hz); triad agreement
//! (lags up to 10 samples).
//!
//! Hypotheses, written before the first run (15 Dec 2026):
//! * H1: rectilinearity alone does not separate SH from sway: AUC between
//!   0.25 and 0.75.
//! * H2: spectral concentration separates SH from sway: AUC at least 0.90.
//! * H3: triad agreement separates ground motion (P, S and sway) from a
//!   one-sensor glitch: AUC at least 0.95.
//!
//! Gate, thresholds fixed before the first run: keep a candidate as seismic
//! if triad agreement >= 0.5 and not (spectral concentration >= 0.6 and
//! incidence >= 70 deg).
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
    Glitch,
}

impl Class {
    fn name(self) -> &'static str {
        match self {
            Class::P => "P",
            Class::Sh => "SH",
            Class::Sv => "SV",
            Class::Sway => "sway",
            Class::Glitch => "glitch",
        }
    }
}

/// A feature of a window, for the AUC table.
type Feature = fn(&Row) -> f64;

struct Row {
    class: Class,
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
    )
    .expect("motion on both triads");
    Row {
        class,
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

fn main() {
    let mut n = 1000usize;
    let mut seed = 20_261_215u64;
    let mut csv: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let v = args.next().unwrap_or_default();
        match a.as_str() {
            "--n" => n = v.parse().expect("--n"),
            "--seed" => seed = v.parse().expect("--seed"),
            "--csv" => csv = Some(v),
            _ => {
                eprintln!("usage: polarization_roc [--n N] [--seed S] [--csv FILE]");
                std::process::exit(2);
            }
        }
    }
    let mut rng = Rng(seed | 1);
    // n of each: P, S (half SH, half SV), sway, glitch.
    let mut rows = Vec::new();
    for i in 0..n {
        rows.push(window(Class::P, &mut rng));
        rows.push(window(
            if i % 2 == 0 { Class::Sh } else { Class::Sv },
            &mut rng,
        ));
        rows.push(window(Class::Sway, &mut rng));
        rows.push(window(Class::Glitch, &mut rng));
    }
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
    let pick = |cs: &[Class], key: Feature| -> Vec<f64> {
        rows.iter()
            .filter(|r| cs.contains(&r.class))
            .map(key)
            .collect()
    };
    let body = [Class::P, Class::Sh, Class::Sv];
    let motion = [Class::P, Class::Sh, Class::Sv, Class::Sway];
    println!("polarization_roc: seed {seed}, {} windows ({n} each of P, S, sway, glitch; S half SH, half SV)", rows.len());
    println!("  AUC = P(second class scores higher than first)");
    let feats: [(&str, Feature); 4] = [
        ("rectilinearity", |r| r.rect),
        ("incidence", |r| r.inc),
        ("concentration", |r| r.conc),
        ("agreement", |r| r.agree),
    ];
    for (name, key) in feats {
        println!(
            "  {name:<15} body<sway {:.4}   SH<sway {:.4}   glitch<motion {:.4}",
            auc(&pick(&body, key), &pick(&[Class::Sway], key)),
            auc(&pick(&[Class::Sh], key), &pick(&[Class::Sway], key)),
            auc(&pick(&[Class::Glitch], key), &pick(&motion, key)),
        );
    }
    let h1 = auc(
        &pick(&[Class::Sh], |r| r.rect),
        &pick(&[Class::Sway], |r| r.rect),
    );
    let h2 = auc(
        &pick(&[Class::Sh], |r| r.conc),
        &pick(&[Class::Sway], |r| r.conc),
    );
    let h3 = auc(
        &pick(&[Class::Glitch], |r| r.agree),
        &pick(&motion, |r| r.agree),
    );
    let verdict = |ok: bool| if ok { "supported" } else { "NOT supported" };
    println!(
        "  H1 rectilinearity does not separate SH from sway (0.25..0.75): {h1:.4} {}",
        verdict((0.25..=0.75).contains(&h1))
    );
    println!(
        "  H2 concentration separates SH from sway (>= 0.90):            {h2:.4} {}",
        verdict(h2 >= 0.90)
    );
    println!(
        "  H3 agreement separates motion from a glitch (>= 0.95):        {h3:.4} {}",
        verdict(h3 >= 0.95)
    );
    let keep = |r: &Row| r.agree >= 0.5 && !(r.conc >= 0.6 && r.inc >= 70.0);
    println!(
        "  gate (agreement >= 0.5 and not (concentration >= 0.6 and incidence >= 70 deg)): kept"
    );
    for c in [Class::P, Class::Sh, Class::Sv, Class::Sway, Class::Glitch] {
        let all: Vec<&Row> = rows.iter().filter(|r| r.class == c).collect();
        let kept = all.iter().filter(|r| keep(r)).count();
        println!(
            "    {:<7} {kept:>5} of {:>5} ({:.1} %)",
            c.name(),
            all.len(),
            100.0 * kept as f64 / all.len() as f64
        );
    }
    let lowsnr: Vec<&Row> = rows
        .iter()
        .filter(|r| body.contains(&r.class) && r.snr < 5.0)
        .collect();
    let kept = lowsnr.iter().filter(|r| keep(r)).count();
    println!(
        "    body waves with SNR < 5: {kept} of {} kept",
        lowsnr.len()
    );
}
