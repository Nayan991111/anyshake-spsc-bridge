//! Characterisation of `spectral_concentration` on one pulse shape.
//!
//! A noise-free Ricker pulse, horizontal only, 512 samples at 250 SPS,
//! centred in the window, swept from 2 to 12 Hz. A Ricker pulse has the same
//! relative bandwidth at every peak frequency, so a measure of spectral
//! narrowness would return one value across the sweep. This one does not:
//! below 9.77 Hz its window is a fixed two bins (plus or minus 0.977 Hz), so
//! the score mostly tracks the peak frequency. Recorded in
//! docs/m3/run3-results.md as the cause of the low-frequency SH loss.
//!
//!     cargo run --release --example concentration_sweep

use anyshake_spsc_bridge::polarization::spectral_concentration;

fn main() {
    let (fs, len) = (250.0f64, 512usize);
    let zero = vec![0.0; len];
    println!("f0_hz  peak_hz  concentration");
    for tenths in (20..=120).step_by(10) {
        let f0 = tenths as f64 / 10.0;
        let h: Vec<f64> = (0..len)
            .map(|k| {
                let t = k as f64 / fs - 1.0;
                let a = (std::f64::consts::PI * f0 * t).powi(2);
                (1.0 - 2.0 * a) * (-a).exp()
            })
            .collect();
        let (peak, c) =
            spectral_concentration(&zero, &h, &zero, fs, 0.5, 27.0).expect("power-of-two window");
        println!("{f0:5.1}  {peak:7.3}  {c:.3}");
    }
}
