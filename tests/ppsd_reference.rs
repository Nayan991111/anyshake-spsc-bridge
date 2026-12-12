//! Agreement with ObsPy's `PPSD` and matplotlib's `mlab.psd` on two
//! E-C111G channels, at 100 SPS and at 250 SPS (the Explorer's default rate).
//! Reference data: `tools/gen_reference.py`.

use anyshake_spsc_bridge::ppsd::{Ppsd, PpsdConfig, PpsdStream};
use anyshake_spsc_bridge::response::Response;
use anyshake_spsc_bridge::spectral::{cosine_taper, Welch};
use anyshake_spsc_bridge::synth::{Arrival, Synth};
use std::collections::HashMap;

const LEN_S: f64 = 600.0;
/// Seconds of synthetic signal per case, as in the generator.
const SECONDS: f64 = 900.0;

fn reference() -> HashMap<String, Vec<f64>> {
    let text = include_str!("data/reference.txt");
    let mut out = HashMap::new();
    let mut lines = text.lines().filter(|l| !l.starts_with('#'));
    while let Some(head) = lines.next() {
        let (name, count) = head.strip_prefix('[').unwrap().split_once("] ").unwrap();
        let count: usize = count.parse().unwrap();
        let v = (0..count)
            .map(|_| lines.next().unwrap().parse::<f64>().unwrap())
            .collect();
        out.insert(name.to_owned(), v);
    }
    out
}

/// Raw integer sections (hashes exceed f64 precision).
fn reference_u64(name: &str) -> Vec<u64> {
    let text = include_str!("data/reference.txt");
    let start = text.find(&format!("[{name}] ")).expect("section");
    let mut lines = text[start..].lines();
    let count: usize = lines
        .next()
        .unwrap()
        .rsplit(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    lines.take(count).map(|l| l.parse().unwrap()).collect()
}

fn fnv1a64(v: &[i32]) -> u64 {
    let mut h = 0xCBF2_9CE4_8422_2325u64;
    for x in v {
        for b in x.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    h
}

struct Case {
    name: &'static str,
    fs: f64,
    trace: Vec<i32>,
    response: Response,
}

fn cases() -> Vec<Case> {
    let make = |fs: f64, seed, noise, arrivals: Vec<(f64, f64, f64, f64)>| {
        let arrivals = arrivals
            .into_iter()
            .map(|(onset_s, amplitude, freq_hz, decay_s)| Arrival {
                onset_s,
                amplitude,
                freq_hz,
                decay_s,
            })
            .collect();
        let mut s = Synth::new(seed, fs, noise, arrivals);
        let mut v = vec![0i32; (SECONDS * fs) as usize];
        s.fill(&mut v);
        v
    };
    let mut out = Vec::new();
    for (fs, ehz, enz) in [(100.0, "ehz", "enz"), (250.0, "ehz250", "enz250")] {
        out.push(Case {
            name: ehz,
            fs,
            trace: make(
                fs,
                77,
                1000.0,
                vec![(200.0, 50000.0, 3.0, 20.0), (500.0, 20000.0, 0.8, 60.0)],
            ),
            response: Response::e_c111g_velocity(),
        });
        out.push(Case {
            name: enz,
            fs,
            trace: make(fs, 78, 2.0, vec![(200.0, 200.0, 3.0, 20.0)]),
            response: Response::e_c111g_acceleration(),
        });
    }
    out
}

fn cfg() -> PpsdConfig {
    PpsdConfig {
        ppsd_length_s: LEN_S,
        ..PpsdConfig::default()
    }
}

#[test]
fn traces_are_bit_identical_to_the_python_generator() {
    for c in cases() {
        let meta = reference_u64(&format!("ppsd_{}_meta", c.name));
        assert_eq!(fnv1a64(&c.trace), meta[0], "{}", c.name);
    }
}

#[test]
fn welch_matches_matplotlib_mlab_psd() {
    let r = reference();
    for c in cases() {
        let meta = reference_u64(&format!("ppsd_{}_meta", c.name));
        let (nfft, nlap) = (meta[1] as usize, meta[2] as usize);
        let mut w = Welch::new(nfft, nlap, cosine_taper(nfft, 0.2));
        let x: Vec<f64> = c.trace[..(c.fs * LEN_S) as usize]
            .iter()
            .map(|&v| f64::from(v))
            .collect();
        let mut out = vec![0.0; nfft / 2 + 1];
        w.psd(&x, c.fs, &mut out);
        let want = &r[&format!("ppsd_{}_mlab_psd_counts_every8", c.name)];
        let mut worst = 0.0f64;
        for (k, &want_k) in (0..out.len()).step_by(8).zip(want) {
            worst = worst.max((out[k] - want_k).abs() / want_k);
        }
        eprintln!(
            "{}: Welch PSD worst relative error vs mlab {worst:.2e}",
            c.name
        );
        assert!(worst < 1e-9, "{}: {worst:e}", c.name);
    }
}

#[test]
fn ppsd_matches_obspy_bins_windows_and_histogram() {
    let r = reference();
    for c in cases() {
        let meta = reference_u64(&format!("ppsd_{}_meta", c.name));
        let mut p = Ppsd::new(c.fs, &c.response, &cfg()).unwrap();
        assert_eq!((p.nfft() as u64, meta[1]), (meta[1], meta[1]), "nfft");

        let centers = &r[&format!("ppsd_{}_period_centers", c.name)];
        assert_eq!(
            p.period_centers().len(),
            centers.len(),
            "{}: bin count",
            c.name
        );
        for (a, b) in p.period_centers().iter().zip(centers) {
            assert!(
                (a - b).abs() <= 1e-12 * b,
                "{}: period centre {a} vs {b}",
                c.name
            );
        }

        let starts = reference_u64(&format!("ppsd_{}_starts", c.name));
        assert_eq!(starts.len() as u64, meta[3]);
        let mut exact = 0usize;
        let mut total = 0usize;
        let mut worst_ulps = 0u32;
        for (i, &s) in starts.iter().enumerate() {
            let s = s as usize;
            let win: Vec<f64> = c.trace[s..s + p.window_len()]
                .iter()
                .map(|&v| f64::from(v))
                .collect();
            let got = p.process_window(&win);
            let want = &r[&format!("ppsd_{}_binned_{i}", c.name)];
            assert_eq!(got.len(), want.len());
            for (g, &w) in got.iter().zip(want) {
                let w = w as f32;
                let ulps = (g.to_bits() as i64 - w.to_bits() as i64).unsigned_abs() as u32;
                worst_ulps = worst_ulps.max(ulps);
                exact += usize::from(ulps == 0);
                total += 1;
            }
        }
        eprintln!(
            "{}: smoothed PSD {exact}/{total} values bit-identical to ObsPy, worst {worst_ulps} f32 ulp",
            c.name
        );
        assert_eq!(
            worst_ulps, 0,
            "{}: smoothed PSD must be bit-identical to ObsPy",
            c.name
        );

        let nbins = p.db_edges().len() - 1;
        let mut got_nz = Vec::new();
        for (idx, &count) in p.histogram().iter().enumerate() {
            if count > 0 {
                got_nz.extend([(idx / nbins) as u64, (idx % nbins) as u64, count]);
            }
        }
        assert_eq!(
            got_nz,
            reference_u64(&format!("ppsd_{}_hist_nonzero", c.name)),
            "{}: histogram",
            c.name
        );
    }
}

#[test]
fn streaming_produces_the_same_windows_as_obspy() {
    for c in cases() {
        let meta = reference_u64(&format!("ppsd_{}_meta", c.name));
        let mut s = PpsdStream::new(c.fs, &c.response, &cfg()).unwrap();
        // Feed in uneven chunks, as packets would arrive.
        let mut produced = 0;
        for chunk in c.trace.chunks(2_437) {
            produced += s.push(chunk).len();
        }
        assert_eq!(produced as u64, meta[3], "{}: window count", c.name);
        let mut direct = Ppsd::new(c.fs, &c.response, &cfg()).unwrap();
        for st in reference_u64(&format!("ppsd_{}_starts", c.name)) {
            let st = st as usize;
            let win: Vec<f64> = c.trace[st..st + direct.window_len()]
                .iter()
                .map(|&v| f64::from(v))
                .collect();
            direct.process_window(&win);
        }
        assert_eq!(s.ppsd().histogram(), direct.histogram(), "{}", c.name);
    }
}

#[test]
fn noise_models_match_obspy_tables() {
    use anyshake_spsc_bridge::noise_models::{nhnm_db, nlnm_db};
    let r = reference();
    for (name, f) in [
        ("nlnm", nlnm_db as fn(f64) -> Option<f64>),
        ("nhnm", nhnm_db),
    ] {
        let mut worst = 0.0f64;
        for (&t, &db) in r[&format!("{name}_period")]
            .iter()
            .zip(&r[&format!("{name}_db")])
        {
            worst = worst.max((f(t).unwrap() - db).abs());
        }
        // ObsPy stores the curves with rounded periods and values; the
        // residual is far below the 1 dB histogram resolution.
        eprintln!("{name}: worst |difference| from ObsPy table {worst:.1e} dB");
        assert!(worst < 1e-3, "{name}: {worst} dB");
    }
}
