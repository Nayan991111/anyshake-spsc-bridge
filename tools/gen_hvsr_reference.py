#!/usr/bin/env python3
"""Reference H/V results from hvsrpy for tests/hvsr_reference.rs.

Writes tests/data/hvsr_site_a.i16 (the input of case A) and
tests/data/hvsr_reference.txt. hvsrpy is used as a black box through its
public API; no code of it is copied into this repository.

Case A, a site with a known resonance: the vertical is white noise; each
horizontal is independent white noise plus white noise passed through a
second-order resonator at 2.0 Hz (Q = 4), so H/V peaks near 2 Hz.
Case C, a layered site: one damped soil layer over an elastic half-space
(Kramer 1996, eq. 7.25): shear velocity 200 m/s, thickness 25 m, impedance
ratio 0.25, damping ratio 5%. Each horizontal is white noise shaped by the
vertically incident SH transfer function
T(f) = 1 / (cos(k* H) + i a* sin(k* H)), Vs* = Vs (1 + i xi), k* = w / Vs*,
a* = a (1 + i xi), plus white noise; the vertical is white noise. The
fundamental is Vs / (4 H) = 2.0 Hz; damping lowers each higher mode.
Case B, no resonance: the three components are the explorer_sim test
signal (channels 1 to 3, seed 5) from tools/test_signal.py.

Cases A and B: 100 SPS, 240 s plus one sample, so hvsrpy's own 20 s split
(each window 2001 samples, consecutive windows sharing one) yields 12
windows of equal length, 150 frequencies log-spaced from 0.2 to 40 Hz.
Case C: 50 SPS, 600 s plus one sample, 15 windows of 40 s, 150 frequencies
from 0.2 to 20 Hz. All: linear detrend, Tukey 0.1, Konno-Ohmachi b = 40,
geometric mean.

Usage: python3 tools/gen_hvsr_reference.py
"""
import os
import sys

import numpy as np
import scipy
import scipy.signal as sig

import hvsrpy
from hvsrpy import sesame

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import test_signal  # noqa: E402

CASES = {
    "a": dict(fs=100.0, seconds=240, window_s=20.0, freqs=np.geomspace(0.2, 40.0, 150)),
    "b": dict(fs=100.0, seconds=240, window_s=20.0, freqs=np.geomspace(0.2, 40.0, 150)),
    "c": dict(fs=50.0, seconds=600, window_s=40.0, freqs=np.geomspace(0.2, 20.0, 150)),
}
ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "tests", "data")


def site_a(fs, seconds):
    rng = np.random.default_rng(20261202)
    n = int(fs * seconds) + 1
    f0, q = 2.0, 4.0
    w0 = 2 * np.pi * f0 / fs
    r = 1 - w0 / (2 * q)
    b, a = [1 - r], [1, -2 * r * np.cos(w0), r * r]
    comps = []
    for _ in range(2):
        resonant = sig.lfilter(b, a, rng.standard_normal(n)) * 8.0
        comps.append(resonant + rng.standard_normal(n))
    comps.append(rng.standard_normal(n))
    scale = 3000.0 / max(np.abs(c).max() for c in comps)
    return [np.round(c * scale).astype(np.int16) for c in comps]


def site_c(fs, seconds):
    rng = np.random.default_rng(20261203)
    n = int(fs * seconds) + 1
    f = np.fft.rfftfreq(n, 1.0 / fs)
    vs, h, a, xi = 200.0, 25.0, 0.25, 0.05
    vs_c = vs * (1 + 1j * xi)
    kh = 2 * np.pi * f / vs_c * h
    t = np.abs(1.0 / (np.cos(kh) + 1j * a * (1 + 1j * xi) * np.sin(kh)))
    comps = []
    for _ in range(2):
        shaped = np.fft.irfft(np.fft.rfft(rng.standard_normal(n)) * t, n)
        comps.append(shaped + 0.25 * rng.standard_normal(n))
    comps.append(rng.standard_normal(n))
    scale = 3000.0 / max(np.abs(c).max() for c in comps)
    return [np.round(c * scale).astype(np.int16) for c in comps]


def site_b(fs, seconds):
    n = int(fs * seconds) + 1
    return [np.array([test_signal.value(5, 100, ch, "int32", i) for i in range(n)], dtype=np.int64)
            for ch in (1, 2, 3)]


def analyse(ns, ew, vt, fs, window_s, freqs, **_):
    dt = 1.0 / fs
    rec = hvsrpy.SeismicRecording3C(hvsrpy.TimeSeries(ns.astype(float), dt),
                                    hvsrpy.TimeSeries(ew.astype(float), dt),
                                    hvsrpy.TimeSeries(vt.astype(float), dt))
    pre = hvsrpy.HvsrPreProcessingSettings(window_length_in_seconds=window_s, detrend="linear")
    windows = hvsrpy.preprocess(rec, pre)
    ps = hvsrpy.HvsrTraditionalProcessingSettings(
        window_type_and_width=["tukey", 0.1],
        smoothing=dict(operator="konno_and_ohmachi", bandwidth=40, center_frequencies_in_hz=freqs),
        method_to_combine_horizontals="geometric_mean")
    hv = hvsrpy.process(windows, ps)
    mean = hv.mean_curve(distribution="lognormal")
    std = hv.std_curve(distribution="lognormal")
    fn_std = hv.std_fn_frequency(distribution="normal")
    rel = sesame.reliability(window_s, len(windows), hv.frequency, mean, std, verbose=0)
    cla = sesame.clarity(hv.frequency, mean, std, fn_std, verbose=0)
    return dict(
        fs=[fs],
        window_s=[window_s],
        window_len=[windows[0].vt.n_samples],
        nfft=[ps.fft_settings["n"]],
        frequency=hv.frequency,
        curves=hv.amplitude,
        mean=mean,
        std_ln=std,
        window_f0=hv.peak_frequencies,
        f0_mean_lognormal=[hv.mean_fn_frequency(distribution="lognormal")],
        f0_std_normal=[fn_std],
        reliability=rel,
        clarity=cla,
    )


def section(out, name, values):
    values = np.atleast_1d(np.asarray(values, dtype=float)).ravel()
    out.append(f"[{name}] {len(values)}")
    out.extend(repr(float(v)) for v in values)


def main():
    a = site_a(CASES["a"]["fs"], CASES["a"]["seconds"])
    c = site_c(CASES["c"]["fs"], CASES["c"]["seconds"])
    for name, comps in (("a", a), ("c", c)):
        with open(os.path.join(ROOT, f"hvsr_site_{name}.i16"), "wb") as f:
            for x in comps:
                f.write(x.astype("<i2").tobytes())
    out = [f"# hvsrpy {hvsrpy.__version__}, numpy {np.__version__}, scipy {scipy.__version__}",
           "# Generator: tools/gen_hvsr_reference.py"]
    b = site_b(CASES["b"]["fs"], CASES["b"]["seconds"])
    for name, comps in (("a", a), ("b", b), ("c", c)):
        r = analyse(*comps, **CASES[name])
        for k, v in r.items():
            section(out, f"{name}_{k}", v)
    with open(os.path.join(ROOT, "hvsr_reference.txt"), "w") as f:
        f.write("\n".join(out) + "\n")


if __name__ == "__main__":
    main()
