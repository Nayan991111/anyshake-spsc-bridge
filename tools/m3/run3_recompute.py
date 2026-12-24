"""Independent recomputation of M3 Stage A run 3 from the CSV exports.

Pure Python, no third-party packages. It shares no code with
examples/polarization_roc.rs: it re-selects the gate on the development
seed, re-applies it to each holdout seed, and recomputes the AUCs, the
per-class counts with Wilson 95 % intervals, the SNR bands and the prior
sensitivity reported in docs/m3/run3-results.md.

Usage, from the repository root:
    mkdir -p /tmp/run3
    cargo run --release --example polarization_roc -- --holdout-seed 20261215 --csv /tmp/run3/dev_20261215.csv
    for s in 20261219 20261220 20261221; do
      cargo run --release --example polarization_roc -- --holdout-seed $s \\
        --min-struct-rej 92 --min-glitch-rej 97 --csv /tmp/run3/run3_$s.csv
    done
    python3 -I tools/m3/run3_recompute.py /tmp/run3
"""
import csv
import math
import sys

BODY = {"P", "SH", "SV"}
STRUCT = {"sway", "burst"}
MOTION = BODY | STRUCT
KEYS = ["snr", "rectilinearity", "incidence_deg", "concentration", "agreement"]


def load(path):
    rows = list(csv.DictReader(open(path)))
    for r in rows:
        for k in KEYS:
            r[k] = float(r[k])
    return rows


def col(rows, classes, key):
    return [r[key] for r in rows if r["class"] in classes]


def auc(lo, hi):
    """P(hi > lo) + 0.5 P(tie), by sorting (Mann-Whitney U / (n m))."""
    merged = sorted([(v, 0) for v in lo] + [(v, 1) for v in hi])
    rank_sum, i = 0.0, 0
    while i < len(merged):
        j = i
        while j < len(merged) and merged[j][0] == merged[i][0]:
            j += 1
        avg = (i + j + 1) / 2.0
        rank_sum += avg * sum(1 for k in range(i, j) if merged[k][1] == 1)
        i = j
    m = len(hi)
    return (rank_sum - m * (m + 1) / 2.0) / (len(lo) * m)


def keep(gate, r):
    a, c, i = gate
    return r["agreement"] >= a and not (r["concentration"] >= c and r["incidence_deg"] >= i)


def select(rows, min_struct, min_glitch):
    best = None
    for ai in range(2, 20):
        for ci in range(6, 20):
            for inc in (50.0, 60.0, 70.0, 80.0):
                g = (ai * 0.05, ci * 0.05, inc)
                s = [keep(g, r) for r in rows if r["class"] in STRUCT]
                q = [keep(g, r) for r in rows if r["class"] == "glitch"]
                if (len(s) - sum(s)) * 100 < len(s) * min_struct:
                    continue
                if (len(q) - sum(q)) * 100 < len(q) * min_glitch:
                    continue
                b = sum(keep(g, r) for r in rows if r["class"] in BODY)
                if best is None or b > best[0]:
                    best = (b, g)
    return best[1]


def wilson(k, n, z=1.959963984540054):
    p = k / n
    d = 1 + z * z / n
    c = (p + z * z / (2 * n)) / d
    h = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n)) / d
    return 100 * (c - h), 100 * (c + h)


def pearson(x, y):
    mx, my = sum(x) / len(x), sum(y) / len(y)
    sxy = sum((a - mx) * (b - my) for a, b in zip(x, y))
    sxx = sum((a - mx) ** 2 for a in x)
    syy = sum((b - my) ** 2 for b in y)
    return sxy / math.sqrt(sxx * syy)


def frac(k, n):
    lo, hi = wilson(k, n)
    return f"{k}/{n} = {100 * k / n:.1f} % [{lo:.1f}, {hi:.1f}]"


def main(d):
    dev = load(f"{d}/dev_20261215.csv")
    gate = select(dev, 92, 97)
    print(f"gate on dev seed 20261215: agreement >= {gate[0]!r}, concentration >= {gate[1]!r}, incidence >= {gate[2]}")
    for s in (20261219, 20261220, 20261221):
        rows = load(f"{d}/run3_{s}.csv")
        h1 = auc(col(rows, {"SH"}, "rectilinearity"), col(rows, {"burst"}, "rectilinearity"))
        h2 = auc(col(rows, {"SH"}, "concentration"), col(rows, {"sway"}, "concentration"))
        h3 = auc(col(rows, {"glitch"}, "agreement"), col(rows, MOTION, "agreement"))
        print(f"\nholdout {s}: H1b {h1:.4f}  H2 {h2:.4f}  H3 {h3:.4f}")

        def kept(classes):
            sel = [keep(gate, r) for r in rows if r["class"] in classes]
            return sum(sel), len(sel)

        def rejected(classes):
            k, n = kept(classes)
            return n - k, n

        print(f"  body kept          {frac(*kept(BODY))}")
        print(f"  structural rejected {frac(*rejected(STRUCT))}")
        print(f"  glitch rejected    {frac(*rejected({'glitch'}))}")
        for c in ("P", "SH", "SV"):
            print(f"    {c:5s} kept        {frac(*kept({c}))}")
        for c in ("sway", "burst"):
            print(f"    {c:5s} rejected    {frac(*rejected({c}))}")
        body = [r for r in rows if r["class"] in BODY]
        for lo, hi in ((2, 5), (5, 10), (10, 30)):
            band = [keep(gate, r) for r in body if lo <= r["snr"] < hi]
            print(f"    body SNR {lo:2d} to {hi:2d} kept {frac(sum(band), len(band))}")
        low = [r for r in body if r["snr"] < 5 and not keep(gate, r)]
        print(f"    low-SNR body rejected: {len(low)}, failing agreement {sum(r['agreement'] < gate[0] for r in low)}")
        for c in ("burst", "SH"):
            x = col(rows, {c}, "snr")
            y = col(rows, {c}, "rectilinearity")
            print(f"    Pearson r(SNR, rectilinearity), {c}: {pearson(x, y):.2f}")
        for p in (1, 2):
            w = sum(keep(gate, r) / r["snr"] ** p for r in body) / sum(1 / r["snr"] ** p for r in body)
            print(f"    sensitivity, body SNR density proportional to 1/SNR^{p}: {100 * w:.1f} % kept")


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "/tmp/run3")
