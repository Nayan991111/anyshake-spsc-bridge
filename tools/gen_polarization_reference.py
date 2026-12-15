#!/usr/bin/env python3
"""Reference values for src/polarization.rs from ObsPy's
obspy.signal.polarization.flinn (Flinn 1965 eigenstructure; rectilinearity
after Montalbetti and Kanasewich 1970, planarity after Jurkevics 1988).

The input windows are written into the file with full precision (repr), so
the Rust test reads exactly the samples ObsPy saw; nothing has to be
regenerated bit-identically on the other side.

Usage: python3 tools/gen_polarization_reference.py > tests/data/polarization_reference.txt
"""
import math
import sys

import numpy as np
import obspy
from obspy.signal.polarization import flinn

FS = 250.0
N = 500  # 2 s windows at the Explorer's rate


def t():
    return np.arange(N) / FS


def ricker(f0, t0):
    a = (math.pi * f0 * (t() - t0)) ** 2
    return (1.0 - 2.0 * a) * np.exp(-a)


def dirvec(az_deg, inc_deg):
    """Unit vector (Z, N, E) for a ray of this azimuth (from north, towards
    east) and incidence (from vertical)."""
    az, inc = math.radians(az_deg), math.radians(inc_deg)
    return (math.cos(inc), math.sin(inc) * math.cos(az), math.sin(inc) * math.sin(az))


def cases():
    rng = np.random.default_rng(20261215)
    out = []
    # P wave: rectilinear along the ray, plus weak isotropic noise.
    for az, inc, snr in [(60.0, 20.0, 50.0), (200.0, 35.0, 10.0), (330.0, 60.0, 4.0)]:
        w = ricker(8.0, 1.0)
        z, n, e = (c * w for c in dirvec(az, inc))
        noise = rng.normal(0.0, 1.0 / snr, (3, N))
        out.append((f"p_az{az:.0f}_inc{inc:.0f}_snr{snr:.0f}", z + noise[0], n + noise[1], e + noise[2]))
    # S wave: rectilinear, motion perpendicular to the ray (horizontal for SH).
    w = ricker(5.0, 1.0)
    az = 110.0
    sh = (0.0, -math.sin(math.radians(az)), math.cos(math.radians(az)))
    noise = rng.normal(0.0, 0.05, (3, N))
    out.append(("sh_az110", sh[0] * w + noise[0], sh[1] * w + noise[1], sh[2] * w + noise[2]))
    # Rayleigh: retrograde ellipse in the vertical plane of propagation.
    f, az = 2.0, 75.0
    ph = 2.0 * math.pi * f * t()
    env = np.exp(-(((t() - 1.0) / 0.4) ** 2))
    radial = 0.68 * np.sin(ph) * env
    vert = np.cos(ph) * env
    noise = rng.normal(0.0, 0.02, (3, N))
    out.append(("rayleigh_az75", vert + noise[0],
                radial * math.cos(math.radians(az)) + noise[1],
                radial * math.sin(math.radians(az)) + noise[2]))
    # Building sway: narrow-band, almost purely horizontal, along one axis.
    f, az = 3.2, 15.0
    sway = np.sin(2.0 * math.pi * f * t()) * (1.0 + 0.2 * np.sin(2.0 * math.pi * 0.3 * t()))
    noise = rng.normal(0.0, 0.03, (3, N))
    out.append(("sway_az15", 0.02 * sway + noise[0],
                sway * math.cos(math.radians(az)) + noise[1],
                sway * math.sin(math.radians(az)) + noise[2]))
    # Isotropic noise: no preferred direction.
    x = rng.normal(0.0, 1.0, (3, N))
    out.append(("isotropic", x[0], x[1], x[2]))
    # Large offsets and counts-scale amplitudes (raw E-C111G counts).
    w = ricker(6.0, 1.0) * 2.0e5
    z, n, e = (c * w for c in dirvec(140.0, 25.0))
    noise = rng.normal(0.0, 3.0e3, (3, N))
    out.append(("p_counts_offset", z + noise[0] + 1.2e6, n + noise[1] - 4.0e5, e + noise[2] + 7.7e4))
    return out


def main():
    w = sys.stdout.write
    w(f"# polarization reference: ObsPy {obspy.__version__} obspy.signal.polarization.flinn, numpy {np.__version__}\n")
    w(f"# {N} samples per component, fs {FS}; per case: name, then Z, N, E samples, then azimuth incidence rect plan, then eigenvalues of np.cov\n")
    for name, z, n, e in cases():
        az, inc, rect, plan = flinn([z, n, e])
        ev = np.linalg.svd(np.cov(np.vstack([e, n, z])))[1]
        w(f"[{name}]\n")
        for comp in (z, n, e):
            w(" ".join(repr(float(v)) for v in comp) + "\n")
        w(" ".join(repr(float(v)) for v in (az, inc, rect, plan)) + "\n")
        w(" ".join(repr(float(v)) for v in ev) + "\n")


if __name__ == "__main__":
    main()
