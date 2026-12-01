#!/usr/bin/env python3
"""Decodes SeedLink packets with ObsPy, as an independent reference for
examples/seedlink_check.rs.

Usage: python3 tools/seedlink_reference.py tests/data/seedlink_observer_v4.12.0.bin \
           > tests/data/seedlink_observer_v4.12.0.obspy.txt
Each line: channel, start time in units of 100 us since the epoch, sample
rate, sample count, FNV-1a of the samples (little-endian int32), first and
last sample.
"""
import io
import sys

import obspy
from obspy import read

M64 = (1 << 64) - 1


def fnv1a(values):
    h = 0xCBF29CE484222325
    for v in values:
        for b in (int(v) & 0xFFFFFFFF).to_bytes(4, "little"):
            h = ((h ^ b) * 0x100000001B3) & M64
    return h


raw = open(sys.argv[1], "rb").read()
assert len(raw) % 520 == 0
print(f"# ObsPy {obspy.__version__} decoding of {sys.argv[1].split('/')[-1]} (tools/seedlink_reference.py)")
for i in range(0, len(raw), 520):
    assert raw[i:i + 2] == b"SL"
    tr = read(io.BytesIO(raw[i + 8:i + 520]), format="MSEED")[0]
    ns = tr.stats.starttime.ns
    assert ns % 100_000 == 0
    d = tr.data
    print(tr.stats.channel, ns // 100_000, repr(float(tr.stats.sampling_rate)), len(d), fnv1a(d), int(d[0]), int(d[-1]))
