"""Chunked separation (M086): chunk plans, crossfade reassembly, short inputs untouched. Stdlib only (mock backends).

Run: `cd tools/stems && python3 -m unittest discover -s tests`.
"""

import io
import json
import math
import os
import shutil
import tempfile
import unittest

from wingmix_stems import audioops, cascade, mock_backend, wavio
from wingmix_stems.protocol import serve

SR = 8000


def song(path, secs, ch=2):
    n = int(SR * secs)
    chans = [[0.4 * math.sin(2 * math.pi * (110 + 37 * c) * i / SR) + 0.2 * math.sin(2 * math.pi * 1700 * i / SR)
              for i in range(n)] for c in range(ch)]
    wavio.write_wav_f32(path, SR, chans)
    return chans


# (step, window) frames of the fine cascade's models: BS-Roformer-SW, karaoke Roformer, MDX23C DrumSep (overlap 2)
GRIDS = {"BS-Roformer-SW.ckpt": (204800, 409600), "bs_roformer_karaoke_frazer_becruily.ckpt": (512000, 1024000),
         "MDX23C-DrumSep-aufr33-jarredou.ckpt": (65280, 130560)}


class LinearBackend:
    """A "separator" that is linear and pointwise: stem a = g_k * x, b = (1 - g_k) * x, with g_k depending on the
    chunk (its call index) when ``per_chunk`` is set. Records each call's input length."""

    def __init__(self, gains=(0.25,)):
        self.gains = gains
        self.calls = []

    def run_pass(self, p, input_wav, pass_dir, device, progress):
        sr, _, x = wavio.read_wav(input_wav)
        g = self.gains[len(self.calls) % len(self.gains)]
        self.calls.append(len(x[0]))
        out = {}
        for name, k in (("a", g), ("b", 1.0 - g)):
            f = os.path.join(pass_dir, "in_(%s).wav" % name)
            wavio.write_wav_f32(f, sr, [[v * k for v in c] for c in x])
            out[name] = f
        progress(1.0)
        return out, "lin-1", "cpu"


def model_windows(n, window, step, roformer):
    """Window starts of audio-separator 0.49.1's MDXC overlap-add (see separator_backend.model_grid): Roformer from
    0 with the last window aligned to the end; MDX23C on a grid shifted by window - step with zero padding."""
    if roformer:
        out = []
        for off in range(0, n, step):
            if off + window >= n:
                t = max(n - window, 0)
                if not out or out[-1] != t:
                    out.append(t)
                break
            out.append(off)
        return out
    pad = step - (n - window) % step
    return [k * step - (window - step) for k in range((n + pad + window - step) // step)]


class WindowedBackend:
    """A toy model with the overlap-add of audio-separator's MDXC/Roformer models: each window's output is a
    nonlinear function of the whole window (x scaled by the window's RMS, so results depend on where windows fall),
    weighted (Hamming-like for the Roformer schedule, flat for MDX23C) and normalised by the summed weights."""

    def __init__(self, step, window, roformer=True):
        self.step, self.window, self.roformer = step, window, roformer
        self.calls = []
        self.report_grid = True

    def open_pass(self, p, device):
        be = self

        class S:
            def grid(self, sr):
                return (be.step, be.window) if be.report_grid else None

            def run(self, input_wav, out_dir, progress):
                return be.run_pass(p, input_wav, out_dir, device, progress)

            def close(self):
                pass

        return S()

    def run_pass(self, p, input_wav, pass_dir, device, progress):
        sr, _, x = wavio.read_wav(input_wav)
        n, C = len(x[0]), self.window
        self.calls.append(n)
        w = [0.54 - 0.46 * math.cos(2 * math.pi * i / (C - 1)) for i in range(C)] if self.roformer else [1.0] * C
        acc = [[0.0] * n for _ in x]
        cnt = [0.0] * n
        for g in model_windows(n, C, self.step, self.roformer):
            lo, hi = max(g, 0), min(g + C, n)
            seg = [c[lo:hi] for c in x]
            rms = math.sqrt(sum(v * v for c in seg for v in c) / (len(x) * C)) + 1e-3
            for i in range(lo, hi):
                cnt[i] += w[i - g]
                for ci in range(len(x)):
                    acc[ci][i] += w[i - g] * x[ci][i] * min(1.0, 0.1 / rms)
        a = [[v / max(cnt[i], 1e-10) for i, v in enumerate(c)] for c in acc]
        out = {}
        for name, sig in (("a", a), ("b", [[xv - av for xv, av in zip(xc, ac)] for xc, ac in zip(x, a)])):
            f = os.path.join(pass_dir, "in_(%s).wav" % name)
            wavio.write_wav_f32(f, sr, sig)
            out[name] = f
        progress(1.0)
        return out, "win-1", "cpu"


def spec(chunk=None):
    s = {"version": "x", "passes": [{"id": "root", "input": "mix", "model": "m", "outputs": {"a": "a", "b": "b"}}]}
    if chunk:
        s["chunk"] = chunk
    return s


class PlanTest(unittest.TestCase):
    def test_short_inputs_are_one_chunk(self):
        self.assertEqual(cascade.plan_chunks(1000, 0, 0), [(0, 1000)])
        self.assertEqual(cascade.plan_chunks(1000, 1000, 100), [(0, 1000)])
        self.assertEqual(cascade.plan_chunks(999, 1000, 100), [(0, 999)])

    def test_long_inputs_cover_with_exact_overlaps(self):
        for n in (1001, 1500, 2345, 9999, 44100 * 644):
            for chunk, ov in ((1000, 100), (1000, 250), (1000, 0), (44100 * 90, 44100 * 6)):
                if n <= chunk:
                    continue
                plan = cascade.plan_chunks(n, chunk, ov)
                self.assertGreater(len(plan), 1)
                self.assertEqual(plan[0][0], 0)
                self.assertEqual(plan[-1][1], n)
                for (a, b), (c, d) in zip(plan, plan[1:]):
                    self.assertEqual(b - c, ov, (n, chunk, ov, plan))
                    self.assertLess(a, c)
                for a, b in plan:
                    self.assertLessEqual(b - a, chunk)
                    self.assertGreaterEqual(b - a, 2 * ov)
                # no more chunks than needed
                self.assertEqual(len(plan), -(-(n - ov) // (chunk - ov)))

    def test_fades_are_complementary_and_monotonic(self):
        w = cascade.fade_in(64)
        self.assertTrue(all(0 < v < 1 for v in w))
        self.assertEqual(w, sorted(w))
        for i in range(64):
            self.assertAlmostEqual(w[i] + w[63 - i], 1.0, places=12)

    def test_aligned_plans(self):
        for n in (5000, 7777, 20001):
            plan = cascade.plan_chunks(n, 1600, 300, 100)
            self.assertEqual(plan[-1][1], n)
            for (a, b), (c, d) in zip(plan, plan[1:]):
                self.assertEqual(b - c, 300)
                self.assertEqual((a % 100, b % 100, c % 100), (0, 0, 0), plan)
            self.assertTrue(all(b - a <= 1600 for a, b in plan))

    def test_chunk_plan_from_spec(self):
        p = {"id": "x"}
        self.assertEqual(cascade.chunk_plan({}, p, 44100).ranges(10 ** 7), [(0, 10 ** 7)])
        pl = cascade.chunk_plan({"chunk": {"seconds": 2, "overlap_s": 0.5}}, p, 1000)
        self.assertEqual((pl.chunk, pl.overlap, pl.align, pl.guard), (2000, 500, 1, 0))
        with self.assertRaises(ValueError):
            cascade.chunk_plan({"chunk": {"seconds": 2, "overlap_s": 0.7}}, p, 1000)
        # a pass's own chunk overrides the spec's
        pl = cascade.chunk_plan({"chunk": {"seconds": 2}}, {"id": "y", "chunk": {"seconds": 5, "overlap_s": 1}}, 1000)
        self.assertEqual((pl.chunk, pl.overlap), (5000, 1000))
        # on a model grid (step 300, window 600): chunk rounded down, overlap up to hold 2 guards + a fade
        pl = cascade.chunk_plan({"chunk": {"seconds": 5, "overlap_s": 0.2}}, p, 1000, (300, 600))
        self.assertEqual((pl.chunk, pl.overlap, pl.align, pl.guard), (4800, 900, 300, 300))
        w = pl.weights()
        self.assertEqual(len(w), 900)
        self.assertEqual(w[:300] + w[600:], [0.0] * 300 + [1.0] * 300)
        self.assertEqual(w[300:600], cascade.fade_in(300))

    def test_shipped_cascades_chunk_long_inputs(self):
        # a tight budget (4 GB, below every model's base): memory-sized passes fall back to the floor, fixed ones
        # keep their length; either way long inputs are chunked with a real overlap
        tight = lambda fraction, total_cap: {"budget_gb": 4.0, "available_gb": 6.0, "source": "request"}  # noqa: E731
        roomy = lambda fraction, total_cap: {"budget_gb": 64.0, "available_gb": 100.0, "source": "available"}  # noqa: E731
        for name, s in cascade.load_cascades().items():
            for p in s["passes"]:
                secs, _ = cascade.pass_chunking(s, p, 644.0, tight)
                self.assertTrue(60 <= secs <= 300, (name, p["id"], secs))
                pl = cascade.chunk_plan(s, p, 44100, None, secs)
                self.assertGreater(pl.overlap, 44100, (name, p["id"]))
                # on the real model grids (audio-separator 0.49.1 at the passes' overlap 2) at most 45 % extra work
                grid = GRIDS.get(p["model"])
                if grid:
                    pl = cascade.chunk_plan(s, p, 44100, grid, secs)
                    self.assertLessEqual(pl.chunk, 300 * 44100)
                    self.assertLessEqual(pl.overlap / (pl.chunk - pl.overlap), 0.45, (name, p["id"]))
                # plenty of memory: a 10:44 song runs in one piece (only the fixed-chunk Demucs passes chunk)
                secs, _ = cascade.pass_chunking(s, p, 644.0, roomy)
                self.assertEqual(secs == 0, "memory" in p, (name, p["id"], secs))


class ReassemblyTest(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp(prefix="wingmix-chunk-")
        self.inp = os.path.join(self.dir, "in.wav")

    def tearDown(self):
        shutil.rmtree(self.dir, ignore_errors=True)

    def run_spec(self, backend, s, out="out"):
        prog = []
        res, _, _ = cascade.run_cascade(backend, s, self.inp, os.path.join(self.dir, out), "cpu", prog.append)
        self.assertEqual(prog, sorted(prog))
        self.assertEqual(prog[-1], 1.0)
        self.assertFalse([d for d in os.listdir(os.path.join(self.dir, out)) if d.startswith("pass-")])
        return res, {k: wavio.read_wav(f)[2] for k, f in res["stems"].items()}

    def assert_close(self, a, b, tol=2e-6):
        self.assertEqual([len(c) for c in a], [len(c) for c in b])
        self.assertLess(max(abs(x - y) for ca, cb in zip(a, b) for x, y in zip(ca, cb)), tol)

    def test_identity_separator_reassembles_exactly(self):
        x = song(self.inp, 2.3)
        be = LinearBackend()
        res, st = self.run_spec(be, spec({"seconds": 0.5, "overlap_s": 0.1}))
        plan = cascade.plan_chunks(len(x[0]), 4000, 800)
        self.assertEqual(be.calls, [b - a for a, b in plan])
        self.assertEqual(res["passes"][0]["chunks"], len(plan))
        self.assert_close(st["a"], [[0.25 * v for v in c] for c in x])
        self.assert_close(st["b"], [[0.75 * v for v in c] for c in x])

    def test_crossfade_blends_chunk_outputs(self):
        x = song(self.inp, 1.7, ch=1)
        gains = (0.1, 0.9)
        be = LinearBackend(gains)
        _, st = self.run_spec(be, spec({"seconds": 0.4, "overlap_s": 0.1}))
        plan = cascade.plan_chunks(len(x[0]), 3200, 800)
        self.assert_close([[p + q for p, q in zip(ca, cb)] for ca, cb in zip(st["a"], st["b"])], x)  # stems still sum to the mix through every fade
        w = cascade.fade_in(800)
        a = st["a"][0]
        for k, (s, e) in enumerate(plan):
            g = gains[k % 2]
            lo = s + (800 if k else 0)
            hi = e - (800 if k < len(plan) - 1 else 0)
            for i in range(lo, hi, 97):  # inside a chunk only: that chunk's output
                self.assertAlmostEqual(a[i], g * x[0][i], places=5)
            if k:
                for j in range(0, 800, 53):  # the overlap: previous chunk fading out, this one fading in
                    want = (gains[(k - 1) % 2] * (1 - w[j]) + g * w[j]) * x[0][s + j]
                    self.assertAlmostEqual(a[s + j], want, places=5)

    def test_grid_aligned_chunks_reproduce_the_unchunked_model(self):
        # loud and quiet halves, so a window's gain depends on where it falls
        x = song(self.inp, 4.0)
        x = [[v * (1.0 if (i // 1500) % 3 else 0.1) for i, v in enumerate(c)] for c in x]
        wavio.write_wav_f32(self.inp, SR, x)
        for roformer in (True, False):
            _, whole = self.run_spec(WindowedBackend(200, 400, roformer), spec(), "w%d" % roformer)
            be = WindowedBackend(200, 400, roformer)
            res, chunked = self.run_spec(be, spec({"seconds": 1.0, "overlap_s": 0.05}), "c%d" % roformer)
            self.assertGreater(len(be.calls), 2)
            self.assertTrue(all(c <= 8000 for c in be.calls))
            self.assert_close(chunked["a"], whole["a"], 1e-5)
            self.assert_close(chunked["b"], whole["b"], 1e-5)
            # the same chunks off the grid (no guard zones) do change the output
            off = WindowedBackend(200, 400, roformer)
            off.report_grid = False
            _, rough = self.run_spec(off, spec({"seconds": 1.0, "overlap_s": 0.0625}), "o%d" % roformer)
            diff = max(abs(p - q) for ca, cb in zip(rough["a"], whole["a"]) for p, q in zip(ca, cb))
            self.assertGreater(diff, 1e-3)

    def test_short_input_is_untouched(self):
        song(self.inp, 0.6)
        be = LinearBackend()
        _, chunked = self.run_spec(be, spec({"seconds": 1.0, "overlap_s": 0.2}), "c")
        self.assertEqual(be.calls, [int(0.6 * SR)])
        _, plain = self.run_spec(LinearBackend(), spec(), "p")
        self.assertEqual(chunked, plain)
        # the mock band-split backend too: byte-identical files with and without a chunk spec
        fine = cascade.resolve_spec("fine")
        unchunked = dict(fine)
        unchunked.pop("chunk", None)
        r1, _ = self.run_spec(mock_backend, fine, "f1")
        r2, _ = self.run_spec(mock_backend, unchunked, "f2")
        self.assertEqual(sorted(r1["stems"]), sorted(r2["stems"]))
        for k in r1["stems"]:
            with open(r1["stems"][k], "rb") as f1, open(r2["stems"][k], "rb") as f2:
                self.assertEqual(f1.read(), f2.read(), k)
        self.assertEqual([p["chunks"] for p in r1["passes"]], [1, 1, 1])

    def test_mock_fine_cascade_chunked_tree_sums(self):
        song(self.inp, 1.2)
        s = dict(cascade.resolve_spec("fine"), chunk={"seconds": 0.3, "overlap_s": 0.05})
        s["passes"] = [{k: v for k, v in p.items() if k != "chunk"} for p in s["passes"]]
        out = io.StringIO()
        req = {"id": 1, "input_wav": self.inp, "out_dir": os.path.join(self.dir, "o"), "model": "fine",
               "cascade": s, "device": "cpu"}
        serve(io.StringIO(json.dumps(req) + "\n"), out, {"WINGMIX_STEMS_BACKEND": "mock"})
        res = json.loads(out.getvalue().splitlines()[-1])
        self.assertNotIn("error", res, res)
        self.assertTrue(all(p["ok"] and p["chunks"] == 5 for p in res["passes"]), res["passes"])
        mix = wavio.read_wav(self.inp)[2]
        for parent, kids in res["tree"].items():
            total = None
            for k in kids:
                sk = wavio.read_wav(res["stems"][k])[2]
                total = sk if total is None else [[p + q for p, q in zip(ca, cb)] for ca, cb in zip(total, sk)]
            ref = mix if parent == "" else wavio.read_wav(res["stems"][parent])[2]
            self.assert_close(total, ref, 2e-4)


class StreamIoTest(unittest.TestCase):
    def test_writer_and_range_reader_round_trip(self):
        d = tempfile.mkdtemp(prefix="wingmix-wav-")
        try:
            f = os.path.join(d, "x.wav")
            x = [[float(i) / 1000 for i in range(1000)], [-float(i) / 1000 for i in range(1000)]]
            w = audioops.Writer(f, 8000, 2)
            for b in range(0, 1000, 300):
                w.write([c[b : b + 300] for c in x])
            w.close()
            self.assertEqual(audioops.info(f), (8000, 2, 1000))
            whole = wavio.read_wav(f)[2]
            self.assertLess(max(abs(a - b) for ca, cb in zip(whole, x) for a, b in zip(ca, cb)), 1e-6)
            self.assertEqual([list(c) for c in audioops.read_range(f, 250, 260)], [c[250:260] for c in whole])
            self.assertEqual([list(c) for c in audioops.read_range(f, 990, 2000)], [c[990:] for c in whole])
        finally:
            shutil.rmtree(d, ignore_errors=True)


if __name__ == "__main__":
    unittest.main()
