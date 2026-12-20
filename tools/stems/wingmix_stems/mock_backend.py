"""Stdlib-only stand-in for a separation model, used by tests (WINGMIX_STEMS_BACKEND=mock).

"Separates" by band splitting with one-pole filters (no numpy, no torch, no downloads):
bass = < 200 Hz, other = 200-800 Hz, vocals = 800 Hz-4 kHz, drums = > 4 kHz. The four stems sum to the input.

Failure injection for client tests, via WINGMIX_STEMS_MOCK_MODE: `error` (error reply), `crash` (exit(3) after a
progress message), `hang` (start a child `sleep` whose pid is written to <out_dir>/child.pid, then block forever).
"""

import math
import os
import subprocess
import time

from .wavio import read_wav, write_wav_f32

VERSION = "mock-1"
CUTS_HZ = (200.0, 800.0, 4000.0)


def fetch_weights(model):
    pass


def _lowpass(x, sr, fc):
    a = 1.0 - math.exp(-2.0 * math.pi * fc / sr)
    y, s = [0.0] * len(x), 0.0
    for i, v in enumerate(x):
        s += a * (v - s)
        y[i] = s
    return y


def separate(input_wav, out_dir, model, device, progress):
    mode = os.environ.get("WINGMIX_STEMS_MOCK_MODE", "")
    os.makedirs(out_dir, exist_ok=True)
    if mode == "error":
        raise RuntimeError("mock failure")
    sr, _, chans = read_wav(input_wav)
    progress(0.0)
    if mode == "crash":
        os._exit(3)
    if mode == "hang":
        child = subprocess.Popen(["sleep", "300"])
        with open(os.path.join(out_dir, "child.pid"), "w") as f:
            f.write(str(child.pid))
        while True:
            time.sleep(1)
    names = ("bass", "other", "vocals", "drums")
    out = {n: [] for n in names}
    for ci, x in enumerate(chans):
        l1, l2, l3 = (_lowpass(x, sr, fc) for fc in CUTS_HZ)
        out["bass"].append(l1)
        out["other"].append([b - a for a, b in zip(l1, l2)])
        out["vocals"].append([b - a for a, b in zip(l2, l3)])
        out["drums"].append([v - b for v, b in zip(x, l3)])
        progress((ci + 1) / len(chans) * 0.9)
    paths = {}
    for n in names:
        p = os.path.join(out_dir, n + ".wav")
        write_wav_f32(p, sr, out[n])
        paths[n] = p
    progress(1.0)
    return paths, VERSION, "cpu"


# --- fine cascade (M072) ---------------------------------------------------------------------------------------
# Each pass band-splits its input among the model's stem names, ordered by a nominal frequency per name (cut-offs at
# the geometric mean of neighbours), so the outputs sum exactly to the pass input and every stem is deterministic.
# WINGMIX_STEMS_MOCK_FAIL_PASS=<id>[,<id>...] makes those passes raise (partial-failure tests).
NOMINAL_HZ = {
    "kick": 55.0, "bass": 80.0, "toms": 150.0, "snare": 250.0, "other": 330.0, "piano": 450.0,
    "guitar": 700.0, "vocals": 1500.0, "instrumental": 2500.0, "drums": 6000.0, "hh": 8000.0,
    "ride": 10000.0, "crash": 12000.0,
}


def run_pass(p, input_wav, pass_dir, device, progress):
    fail = [x for x in os.environ.get("WINGMIX_STEMS_MOCK_FAIL_PASS", "").split(",") if x]
    if p["id"] in fail:
        raise RuntimeError("mock pass failure (%s)" % p["id"])
    mode = os.environ.get("WINGMIX_STEMS_MOCK_MODE", "")
    if p["input"] == "mix" and mode:
        if mode == "error":
            raise RuntimeError("mock failure")
        progress(0.0)
        if mode == "crash":
            os._exit(3)
        if mode == "hang":
            child = subprocess.Popen(["sleep", "300"])
            with open(os.path.join(os.path.dirname(pass_dir), "child.pid"), "w") as f:
                f.write(str(child.pid))
            while True:
                time.sleep(1)
    names = sorted(dict.fromkeys(p["outputs"]), key=lambda n: (NOMINAL_HZ.get(n.lower(), 1000.0), n))
    cuts = [math.sqrt(NOMINAL_HZ.get(a.lower(), 1000.0) * NOMINAL_HZ.get(b.lower(), 1000.0))
            for a, b in zip(names, names[1:])]
    sr, _, chans = read_wav(input_wav)
    out = {n: [] for n in names}
    for x in chans:
        lows = [_lowpass(x, sr, fc) for fc in cuts] + [x]
        prev = [0.0] * len(x)
        for n, lo in zip(names, lows):
            out[n].append([b - a for a, b in zip(prev, lo)])
            prev = lo
    progress(0.5)
    paths = {}
    for n in names:
        f = os.path.join(pass_dir, "out_(%s)_mock.wav" % n)
        write_wav_f32(f, sr, out[n])
        paths[n] = f
    progress(1.0)
    return paths, VERSION, "cpu"
