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

    def test_spec_chunk_frames(self):
        self.assertEqual(cascade.chunk_frames({}, 44100), (0, 0))
        self.assertEqual(cascade.chunk_frames({"chunk": {"seconds": 2, "overlap_s": 0.5}}, 1000), (2000, 500))
        with self.assertRaises(ValueError):
            cascade.chunk_frames({"chunk": {"seconds": 2, "overlap_s": 0.6}}, 1000)

    def test_shipped_cascades_chunk_long_inputs(self):
        for name, s in cascade.load_cascades().items():
            chunk, ov = cascade.chunk_frames(s, 44100)
            self.assertTrue(30 * 44100 <= chunk <= 120 * 44100, name)
            self.assertGreater(ov, 44100, name)  # covers the edge effects of a ~13 s model segment's padding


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
