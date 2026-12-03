#!/usr/bin/env python3
"""README figures, drawn only after the numbers are checked.

Reads the data written by `cargo run --release --example figure_data -- DIR`
(this crate's engines), recomputes or loads the independent references, and
stops with an error if they disagree, before anything is drawn:

* H/V: the hvsrpy 2.1.0 outputs committed in tests/data/hvsr_reference.txt.
* PPSD: ObsPy `PPSD`, run here on the same integer samples.
* STA/LTA: ObsPy `classic_sta_lta_py`, `recursive_sta_lta_py` and
  `trigger_onset`, run here on the same samples.
* Latency: the measured file benchmarks/2026-11-28-apple-m4.txt.

Each figure is written in a light and a dark variant (docs/figures/*_light.png,
*_dark.png) for GitHub's colour-scheme switch. The agreement measured on this
run is printed and written to docs/figures/agreement.txt.

Usage: python3 tools/figures/make_figures.py DATA_DIR
"""
import os
import sys
import warnings

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt  # noqa: E402
import numpy as np  # noqa: E402
from matplotlib.colors import LinearSegmentedColormap  # noqa: E402

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")
OUT = os.path.join(ROOT, "docs", "figures")

# Validated with the dataviz palette checker on both surfaces (3 slots,
# all pairs): light on #ffffff, dark on GitHub's #0d1117.
THEMES = {
    "light": dict(surface="#ffffff", text="#191919", muted="#666666", grid="#e6e6e6",
                  s1="#257de0", s2="#f47230", s3="#00b894", window="#c8c8c8",
                  seq=["#ffffff", "#cce3fd", "#84b9f3", "#338ced", "#1b64be", "#0e3d7e"]),
    "dark": dict(surface="#0d1117", text="#efefef", muted="#9c9c9c", grid="#262c36",
                 s1="#338ced", s2="#e76624", s3="#00a888", window="#3a414c",
                 seq=["#0d1117", "#0e3d7e", "#1b64be", "#338ced", "#84b9f3", "#cce3fd"]),
}
AGREEMENT = []


def note(line):
    print(line)
    AGREEMENT.append(line)


def fail(msg):
    sys.exit(f"make_figures: REFUSING TO DRAW: {msg}")


def style(t):
    plt.rcParams.update({
        "figure.facecolor": t["surface"], "axes.facecolor": t["surface"],
        "savefig.facecolor": t["surface"], "text.color": t["text"],
        "axes.labelcolor": t["text"], "axes.edgecolor": t["muted"],
        "xtick.color": t["muted"], "ytick.color": t["muted"],
        "axes.titlecolor": t["text"], "axes.grid": True, "grid.color": t["grid"],
        "grid.linewidth": 0.8, "axes.spines.top": False, "axes.spines.right": False,
        "font.size": 10, "axes.titlesize": 11, "axes.titleweight": "bold",
        "legend.frameon": False, "lines.linewidth": 2.0,
    })


def save(fig, name, theme):
    os.makedirs(OUT, exist_ok=True)
    fig.savefig(os.path.join(OUT, f"{name}_{theme}.png"), dpi=200, bbox_inches="tight")
    plt.close(fig)


def read_sections(path):
    out, lines = {}, [l for l in open(path) if not l.startswith("#")]
    i = 0
    while i < len(lines):
        name, n = lines[i][1:].split("] ")
        n = int(n)
        out[name] = np.array([float(v) for v in lines[i + 1:i + 1 + n]])
        i += 1 + n
    return out


def read_summary(path):
    return {k: v for k, v in (l.split(" ", 1) for l in open(path).read().splitlines())}


# ---------------------------------------------------------------- H/V
def hvsr(data, draw):
    ref = read_sections(os.path.join(ROOT, "tests", "data", "hvsr_reference.txt"))
    cases = {}
    for case, f_true, label in [("a", None, "Site A: 2 Hz resonator (Q = 4)"),
                                ("c", None, "Site C: damped soil layer over half-space")]:
        m = np.genfromtxt(os.path.join(data, f"hvsr_{case}.csv"), delimiter=",", names=True)
        f, mean, std = m["frequency_hz"], m["mean"], m["std_ln"]
        win = np.array([m[n] for n in m.dtype.names if n.startswith("window_")])
        s = read_summary(os.path.join(data, f"hvsr_{case}_summary.txt"))
        ref_mean, ref_std = ref[f"{case}_mean"], ref[f"{case}_std_ln"]
        ref_curves = ref[f"{case}_curves"].reshape(len(win), len(f))
        if not np.array_equal(f, ref[f"{case}_frequency"]):
            fail(f"H/V {case}: frequency grids differ")
        d_mean = np.max(np.abs(mean - ref_mean) / ref_mean)
        d_win = np.max(np.abs(win - ref_curves) / ref_curves)
        d_std = np.max(np.abs(std - ref_std))
        rel = [int(x) for x in s["reliability"].split()]
        cla = [int(x) for x in s["clarity"].split()]
        if max(d_mean, d_win, d_std) > 1e-9:
            fail(f"H/V {case}: differs from hvsrpy ({d_mean:.1e}, {d_win:.1e}, {d_std:.1e})")
        if rel != [int(v) for v in ref[f"{case}_reliability"]] or cla != [int(v) for v in ref[f"{case}_clarity"]]:
            fail(f"H/V {case}: SESAME verdicts differ from hvsrpy")
        note(f"H/V site {case.upper()}: {len(win)} windows; vs hvsrpy 2.1.0 worst relative difference "
             f"{d_win:.1e} per window, {d_mean:.1e} mean curve; std(ln) {d_std:.1e} absolute; "
             f"SESAME reliability {sum(rel)}/3 and clarity {sum(cla)}/6, identical to hvsrpy")
        cases[case] = dict(f=f, mean=mean, std=std, win=win, ref_mean=ref_mean, label=label,
                           f0=float(s["f0"]), a0=float(s["a0"]), sigma_f=float(s["sigma_f"]),
                           f0_ln=float(s["f0_mean_lognormal"]), rel=rel, cla=cla,
                           rel_err=np.abs(mean - ref_mean) / ref_mean)
    # Analytic peaks, as derived in tests/hvsr_reference.rs.
    w0 = 2 * np.pi * 2.0 / 100.0
    rr = 1 - w0 / 8
    cases["a"]["truth"] = np.arccos((1 + rr * rr) * np.cos(w0) / (2 * rr)) * 100 / (2 * np.pi)
    fs = np.arange(0.5, 20.5, 1e-4)
    vs, h, a, xi = 200.0, 25.0, 0.25, 0.05
    kh = 2 * np.pi * fs * h / (vs * (1 + 1j * xi))
    amp = np.abs(1 / (np.cos(kh) + 1j * a * (1 + 1j * xi) * np.sin(kh)))
    cases["c"]["truth"] = fs[np.argmax(amp)]

    if not draw:
        return
    for theme, t in THEMES.items():
        style(t)
        fig, axes = plt.subplots(2, 2, figsize=(11, 6.6), height_ratios=[3, 1.15], sharex="col")
        for col, case in enumerate(["a", "c"]):
            c = cases[case]
            ax, axd = axes[0, col], axes[1, col]
            for k, w in enumerate(c["win"]):
                ax.plot(c["f"], w, color=t["window"], lw=0.8, zorder=1,
                        label="single windows" if k == 0 else None)
            lo, hi = c["mean"] * np.exp(-c["std"]), c["mean"] * np.exp(c["std"])
            ax.fill_between(c["f"], lo, hi, color=t["s1"], alpha=0.16, lw=0, zorder=2,
                            label="mean ± 1σ (lognormal)")
            ax.plot(c["f"], c["mean"], color=t["s1"], lw=2.2, zorder=4, label="this crate: mean")
            ax.plot(c["f"], c["ref_mean"], color=t["s2"], lw=1.6, ls=(0, (4, 3)), zorder=5,
                    label="hvsrpy 2.1.0: mean")
            sf = c["sigma_f"]
            ax.axvspan(c["f0_ln"] - sf, c["f0_ln"] + sf, color=t["muted"], alpha=0.12, lw=0, zorder=0,
                       label="window f0 ± σf")
            ax.axvline(c["truth"], color=t["s3"], lw=1.6, ls=(0, (1, 2)), zorder=3,
                       label=f"analytic resonance {c['truth']:.3f} Hz")
            ax.set_xscale("log")
            ax.set_ylabel("H/V amplitude")
            ax.set_title(c["label"], loc="left")
            verdict = ("reliable" if all(c["rel"]) else "not reliable") + ", " + \
                      ("clear" if sum(c["cla"]) >= 5 else "not clear")
            ax.text(0.98, 0.95, f"f0 = {c['f0']:.3f} Hz, A0 = {c['a0']:.2f}\n"
                                f"SESAME: {verdict}\n({sum(c['rel'])}/3 reliability, {sum(c['cla'])}/6 clarity)",
                    transform=ax.transAxes, ha="right", va="top", fontsize=9, color=t["text"])
            if col == 0:
                ax.legend(loc="upper left", fontsize=8.2)
            err = c["rel_err"]
            nz = err > 0
            axd.plot(c["f"][nz], err[nz], "o", color=t["s1"], ms=3.2, mew=0)
            axd.set_yscale("log")
            axd.set_ylim(1e-17, 1e-12)
            axd.set_ylabel("|Δ| / hvsrpy")
            axd.set_xlabel("Frequency (Hz)")
            axd.text(0.98, 0.9, f"mean curve: exactly equal at {int(np.sum(~nz))} of {len(err)} frequencies; "
                                f"worst {np.max(err):.1e} elsewhere",
                     transform=axd.transAxes, ha="right", va="top", fontsize=8.5, color=t["text"])
        fig.suptitle("H/V: identical to hvsrpy 2.1.0 window by window, and the known resonance recovered",
                     x=0.01, ha="left", fontsize=12.5, fontweight="bold")
        fig.tight_layout()
        save(fig, "hvsr", theme)


# ---------------------------------------------------------------- PPSD
VEL_PAZ = {
    "zeros": [0j, 0j],
    "poles": [-2.2211060060879837 + 2.221776881419294j,
              -2.2211060060879837 - 2.221776881419294j,
              -169.64600329384882 + 0j],
    "gain": 171.99852139050935,
    "sensitivity": 85899345880.0,
}


def ppsd(data, draw):
    from obspy import Stream, Trace, UTCDateTime
    from obspy.signal import PPSD
    from obspy.signal.spectral_estimation import get_nhnm, get_nlnm

    h = read_summary(os.path.join(data, "ppsd_day_histogram.txt"))
    # The instrument given to ObsPy must be the one this crate used.
    fr = np.array([float(v) for v in h["response_freqs"].split()])
    ours_gain = np.array([float(v) for v in h["response_power_gain"].split()])
    s = 2j * np.pi * fr
    hz = VEL_PAZ["gain"] * VEL_PAZ["sensitivity"] * np.prod([s - z for z in VEL_PAZ["zeros"]], axis=0) \
        / np.prod([s - p for p in VEL_PAZ["poles"]], axis=0)
    d_resp = np.max(np.abs(np.abs(hz) ** 2 - ours_gain) / ours_gain)
    if d_resp > 1e-12:
        fail(f"PPSD: instrument response differs from the ObsPy metadata ({d_resp:.1e})")
    x = np.fromfile(os.path.join(data, "ppsd_day.i32"), dtype="<i4")
    tr = Trace(x.astype(np.int32))
    tr.stats.network, tr.stats.station, tr.stats.location, tr.stats.channel = "AS", "SHAKE", "00", "EHZ"
    tr.stats.sampling_rate = 100.0
    tr.stats.starttime = UTCDateTime(2026, 11, 28)
    p = PPSD(tr.stats, metadata=VEL_PAZ, ppsd_length=3600.0, overlap=0.5)
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        p.add(Stream([tr]))
    p.calculate_histogram()
    ours = np.genfromtxt(os.path.join(data, "ppsd_day_binned.csv"), delimiter=",", skip_header=1,
                         dtype=np.int64)
    starts = [int(round((t - tr.stats.starttime.ns) / 1e9 * 100.0)) for t in p._times_processed]
    if list(ours[:, 0]) != starts:
        fail(f"PPSD: windows differ ({len(ours)} vs ObsPy {len(starts)})")
    ours_bits = ours[:, 1:].astype(np.uint32)
    ref_bits = np.array(p._binned_psds, dtype=np.float32).view(np.uint32)
    if ours_bits.shape != ref_bits.shape:
        fail("PPSD: bin count differs")
    same = int(np.sum(ours_bits == ref_bits))
    if same != ref_bits.size:
        fail(f"PPSD: {ref_bits.size - same} smoothed PSD values differ from ObsPy")
    edges = np.array([float(v) for v in h["db_edges"].split()])
    hist = np.array([int(v) for v in h["histogram"].split()]).reshape(len(p.period_bin_centers), len(edges) - 1)
    if not np.array_equal(hist, p.current_histogram):
        fail("PPSD: histogram differs from ObsPy")
    note(f"PPSD: {len(starts)} one-hour windows (50% overlap) of a synthetic 24 h E-C111G velocity channel; "
         f"{same}/{ref_bits.size} smoothed PSD values bit-identical to ObsPy {__import__('obspy').__version__}; "
         f"histogram identical; instrument response |H|^2 equal to the ObsPy metadata within {d_resp:.1e}")
    per = p.period_bin_centers
    dens = hist / hist.sum(axis=1, keepdims=True).clip(min=1) * 100
    mode = edges[:-1][np.argmax(hist, axis=1)] + 0.5
    nl_p, nl_db = get_nlnm()
    nh_p, nh_db = get_nhnm()

    if not draw:
        return
    for theme, t in THEMES.items():
        style(t)
        cmap = LinearSegmentedColormap.from_list("seq", t["seq"])
        fig, ax = plt.subplots(figsize=(11, 5.2))
        pe = np.sqrt(per[:-1] * per[1:])
        pe = np.concatenate([[per[0] ** 2 / pe[0]], pe, [per[-1] ** 2 / pe[-1]]])
        m = ax.pcolormesh(pe, edges, np.ma.masked_equal(dens.T, 0), cmap=cmap, shading="flat",
                          vmin=0, vmax=np.percentile(dens[dens > 0], 99), rasterized=True)
        cb = fig.colorbar(m, ax=ax, pad=0.01)
        cb.set_label("Probability (%)")
        cb.outline.set_visible(False)
        ax.plot(per, mode, color=t["s2"], lw=1.6, ls=(0, (4, 3)), label="mode")
        ax.plot(nl_p, nl_db, color=t["muted"], lw=1.6, label="NLNM / NHNM (Peterson 1993)")
        ax.plot(nh_p, nh_db, color=t["muted"], lw=1.6)
        ax.set_xscale("log")
        ax.set_xlim(per[0], 100)
        ax.set_ylim(-200, -50)
        ax.set_xlabel("Period (s)")
        ax.set_ylabel("Power (dB rel. 1 (m/s²)²/Hz)")
        ax.grid(True, which="both", alpha=0.6)
        ax.legend(loc="upper left", fontsize=9)
        ax.set_title(f"PPSD, {len(starts)} hourly windows: every smoothed PSD value bit-identical to ObsPy "
                     f"({same:,} of {ref_bits.size:,})", loc="left")
        fig.tight_layout()
        save(fig, "ppsd", theme)


# ---------------------------------------------------------------- STA/LTA
def stalta(data, draw):
    from obspy.signal.trigger import classic_sta_lta_py, recursive_sta_lta_py, trigger_onset

    m = np.genfromtxt(os.path.join(data, "stalta.csv"), delimiter=",", names=True)
    x = m["counts"]
    c_ref = classic_sta_lta_py(x, 100, 1000)
    r_ref = recursive_sta_lta_py(x, 100, 1000)
    d_c = np.max(np.abs(m["classic"] - c_ref)) / np.max(np.abs(c_ref))
    d_r = np.max(np.abs(m["recursive"] - r_ref)) / np.max(np.abs(r_ref))
    picks = np.loadtxt(os.path.join(data, "stalta_picks.txt"), dtype=np.int64, ndmin=2)
    ref_picks = trigger_onset(c_ref, 3.5, 1.5)
    if d_c > 1e-10 or d_r > 1e-12:
        fail(f"STA/LTA: differs from ObsPy ({d_c:.1e}, {d_r:.1e})")
    if not np.array_equal(picks, np.asarray(ref_picks)):
        fail(f"STA/LTA: picks {picks.tolist()} differ from ObsPy {np.asarray(ref_picks).tolist()}")
    note(f"STA/LTA: classic {d_c:.1e} and recursive {d_r:.1e} of full scale from ObsPy; "
         f"trigger on/off samples identical: {picks.tolist()}")
    time = m["sample"] / 100.0
    if not draw:
        return
    for theme, t in THEMES.items():
        style(t)
        fig, (a0, a1) = plt.subplots(2, 1, figsize=(11, 5.4), sharex=True, height_ratios=[1, 1.3])
        a0.plot(time, x, color=t["s1"], lw=0.7)
        a0.set_ylabel("Counts")
        a0.set_title("Synthetic record: noise plus a 5 Hz event at 60 s and an 8 Hz event at 90 s", loc="left")
        a1.plot(time, m["classic"], color=t["s1"], lw=2.0, label="classic, this crate")
        a1.plot(time, c_ref, color=t["s2"], lw=1.5, ls=(0, (4, 3)), label="classic, ObsPy")
        a1.plot(time, m["recursive"], color=t["s3"], lw=1.6, ls=(0, (1, 1.5)), label="recursive, this crate")
        for y, lab in [(3.5, "trigger on, 3.5"), (1.5, "trigger off, 1.5")]:
            a1.axhline(y, color=t["muted"], lw=1.0, ls=(0, (6, 3)))
            a1.text(1.0, y + 0.18, lab, va="bottom", ha="left", fontsize=8.5, color=t["muted"])
        for on, off in picks:
            for ax in (a0, a1):
                ax.axvspan(on / 100.0, off / 100.0, color=t["s1"], alpha=0.08, lw=0)
        a1.set_ylabel("STA / LTA")
        a1.set_xlabel("Time (s)")
        a1.legend(loc="upper left", fontsize=9)
        a1.set_title("STA 1 s / LTA 10 s: equal to ObsPy, and triggers on the same samples (shaded)", loc="left")
        fig.tight_layout()
        save(fig, "stalta", theme)


# ---------------------------------------------------------------- latency
def latency(draw):
    path = os.path.join(ROOT, "benchmarks", "2026-11-28-apple-m4.txt")
    rows = {}
    for line in open(path):
        if line.startswith("csv,"):
            _, key, unit, med, p10, p90, n = line.strip().split(",")
            scale = {"ns/line": 1, "ns/sample": 1, "ns": 1, "ms": 1e6}[unit]
            rows[key] = (float(med) * scale, float(p10) * scale, float(p90) * scale, unit)
    stages = [
        ("Parse one 25-sample line (100 ms packet)", "parse_25", 1),
        ("Condition + STA/LTA, 25 samples", "dsp", 25),
        ("SPSC hand-off, 8 B", "spsc_8b", 1),
        ("SPSC hand-off, 4 KiB block", "spsc_4kib", 1),
    ]
    total = 6 * rows["parse_25"][0] + 6 * rows["spsc_4kib"][0] + 3 * 25 * rows["dsp"][0]
    note("Latency figure: medians and p10/p90 from benchmarks/2026-11-28-apple-m4.txt "
         f"(Apple M4, 15 trials); DSP scaled from ns/sample to a 25-sample packet; "
         f"derived whole-packet sum {total:.0f} ns")
    if not draw:
        return
    for theme, t in THEMES.items():
        style(t)
        fig, ax = plt.subplots(figsize=(11, 3.6))
        labels = [s[0] for s in stages] + ["Whole 6-channel packet, 3 channels triggered\n(derived: 6 parses + 6 block hand-offs + 3 × 25 samples)"]
        y = np.arange(len(labels))[::-1]
        for yi, (label, key, k) in zip(y, stages):
            med, p10, p90, _ = rows[key]
            med, p10, p90 = med * k, p10 * k, p90 * k
            ax.barh(yi, med - 1, height=0.5, color=t["s1"], left=1)
            ax.errorbar(med, yi, xerr=[[med - p10], [p90 - med]], color=t["text"], lw=1, capsize=3)
            ax.text(p90 * 1.25, yi, f"{med:,.0f} ns", va="center", fontsize=9, color=t["text"])
        total = 6 * rows["parse_25"][0] + 6 * rows["spsc_4kib"][0] + 3 * 25 * rows["dsp"][0]
        ax.barh(y[-1], total - 1, height=0.5, left=1, facecolor="none", edgecolor=t["s1"], lw=1.6,
                hatch="////")
        ax.text(total * 1.25, y[-1], f"≈ {total / 1000:.1f} µs", va="center", fontsize=9, color=t["text"])
        ax.axvline(1e8, color=t["s2"], lw=1.8, ls=(0, (4, 3)))
        ax.text(1e8 / 1.15, y[0], "100 ms\npacket period", ha="right", va="center", fontsize=9, color=t["text"])
        ax.set_yticks(y, labels)
        ax.set_xscale("log")
        ax.set_xlim(1, 3e8)
        ax.set_xlabel("Time per operation (ns, log scale), median with p10 to p90")
        ax.grid(True, axis="x", which="major")
        ax.grid(False, axis="y")
        ax.set_title(f"Per-packet cost on an Apple M4: the whole packet takes {total / 1e8 * 100:.4f}% of its 100 ms period",
                     loc="left")
        fig.tight_layout()
        save(fig, "latency", theme)


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    data = sys.argv[1]
    # Every check passes before any figure is touched.
    hvsr(data, False)
    ppsd(data, False)
    stalta(data, False)
    latency(False)
    AGREEMENT.clear()
    hvsr(data, True)
    ppsd(data, True)
    stalta(data, True)
    latency(True)
    with open(os.path.join(OUT, "agreement.txt"), "w") as f:
        import matplotlib as mpl
        import obspy
        f.write("# Written by tools/figures/make_figures.py; agreement measured before drawing.\n")
        f.write(f"# numpy {np.__version__}, obspy {obspy.__version__}, matplotlib {mpl.__version__}\n")
        f.write("\n".join(AGREEMENT) + "\n")


if __name__ == "__main__":
    main()
