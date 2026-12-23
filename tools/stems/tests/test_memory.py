"""Memory-sized chunks (M087): available-memory parsing, budget and overrides, budget -> chunk length, reports.
Stdlib only (canned vm_stat / meminfo text, a linear mock backend, no models).

Run: `cd tools/stems && python3 -m unittest discover -s tests`.
"""

import copy
import io
import json
import os
import shutil
import tempfile
import unittest

from test_chunking import SR, LinearBackend, song
from wingmix_stems import cascade, memory
from wingmix_stems.protocol import serve

VM_STAT = """Mach Virtual Memory Statistics: (page size of 16384 bytes)
Pages free:                                  3107203.
Pages active:                                2390852.
Pages inactive:                              2031696.
Pages speculative:                            429746.
Pages throttled:                                   0.
Pages wired down:                             346815.
Pages purgeable:                              139996.
"Translation faults":                    10132680427.
Pages copy-on-write:                       304407800.
File-backed pages:                           2599518.
Anonymous pages:                             2252776.
Pages stored in compressor:                    85240.
Pages occupied by compressor:                  21583.
"""

MEMINFO = """MemTotal:       16303428 kB
MemFree:          512344 kB
MemAvailable:    9876544 kB
Buffers:          123456 kB
Cached:          7654321 kB
"""

GB = 1e9


def probe(avail_gb, total_gb):
    return lambda: (None if avail_gb is None else avail_gb * GB, None if total_gb is None else total_gb * GB)


class ParseTest(unittest.TestCase):
    def test_vm_stat_counts_reclaimable_pages(self):
        want = (3107203 + 2031696 + 429746 + 139996) * 16384
        self.assertEqual(memory.parse_vm_stat(VM_STAT), want)
        # "free" alone would be a third of it: inactive/speculative/purgeable are reclaimed on demand
        self.assertGreater(want, 1.8 * 3107203 * 16384)
        # 4 KiB pages (Intel Macs) and missing optional lines
        self.assertEqual(memory.parse_vm_stat("(page size of 4096 bytes)\nPages free:  10.\nPages inactive: 5.\n"),
                         15 * 4096)
        self.assertIsNone(memory.parse_vm_stat("Pages free: 10."))
        self.assertIsNone(memory.parse_vm_stat("(page size of 4096 bytes)\n"))
        self.assertIsNone(memory.parse_vm_stat(""))

    def test_meminfo_uses_mem_available(self):
        self.assertEqual(memory.parse_meminfo(MEMINFO), (9876544 * 1024, 16303428 * 1024))
        self.assertEqual(memory.parse_meminfo("MemTotal: 1000 kB\n"), (None, 1000 * 1024))
        self.assertEqual(memory.parse_meminfo(""), (None, None))

    def test_probe_of_this_machine_is_sane(self):
        avail, total = memory.available()
        if total is None:
            self.skipTest("no memory probe on this platform")
        self.assertGreater(total, 1e9)
        if avail is not None:
            self.assertTrue(0 < avail <= total, (avail, total))


class BudgetTest(unittest.TestCase):
    def test_three_quarters_of_available_capped_at_16_gb(self):
        b = memory.budget(None, {}, probe(10, 64))
        self.assertEqual((b["budget_gb"], b["available_gb"], b["total_gb"], b["source"]),
                         (7.5, 10.0, 64.0, "available"))
        # lots free on a machine: at most 16 GB
        self.assertEqual(memory.budget(None, {}, probe(20, 128))["budget_gb"], 15.0)
        self.assertEqual(memory.budget(None, {}, probe(100, 128))["budget_gb"], 16.0)
        self.assertEqual(memory.budget(None, {}, probe(100, 128), max_gb=32)["budget_gb"], 32.0)
        self.assertEqual(memory.budget(None, {}, probe(10, 64), fraction=0.5)["budget_gb"], 5.0)
        self.assertEqual(memory.budget(None, {}, probe(10, None))["budget_gb"], 7.5)

    def test_unknown_machine_gets_a_conservative_default(self):
        b = memory.budget(None, {}, probe(None, None))
        self.assertEqual(b["source"], "default")
        self.assertLessEqual(b["budget_gb"], 0.75 * memory.DEFAULT_AVAILABLE_GB)
        self.assertIsNone(b["available_gb"])

    def test_overrides_request_then_env(self):
        env = {memory.ENV: "3.5"}
        b = memory.budget(None, env, probe(10, 64))
        self.assertEqual((b["budget_gb"], b["source"], b["available_gb"]), (3.5, "env", 10.0))
        b = memory.budget(2, env, probe(10, 64))
        self.assertEqual((b["budget_gb"], b["source"]), (2.0, "request"))
        # an override is not capped by what is free: the user asked for it
        self.assertEqual(memory.budget(48, {}, probe(10, 64))["budget_gb"], 48.0)
        # nonsense overrides are ignored
        for bad in ("", "abc", "0", "-1"):
            self.assertEqual(memory.budget(None, {memory.ENV: bad}, probe(10, 64))["source"], "available")
        self.assertEqual(memory.budget(0, {}, probe(10, 64))["source"], "available")


class ChunkLengthTest(unittest.TestCase):
    ROOT = (4.7, 14.0)  # the shipped BS-Roformer-SW model

    def test_budget_to_chunk_length(self):
        # (8 - 4.7) GB / 14 MB/s = 235.7 s
        self.assertAlmostEqual(cascade.memory_chunk_seconds(self.ROOT, 8.0, 644.0), 3300 / 14.0)
        # more budget, longer chunks
        a, b = (cascade.memory_chunk_seconds(self.ROOT, g, 3600.0) for g in (6.0, 12.0))
        self.assertLess(a, b)

    def test_clamped_to_floor_and_whole_input(self):
        self.assertEqual(cascade.memory_chunk_seconds(self.ROOT, 4.0, 644.0), 60.0)  # below the model's base
        self.assertEqual(cascade.memory_chunk_seconds(self.ROOT, 5.0, 644.0, min_s=90), 90.0)
        # the whole song fits: one piece (0)
        self.assertEqual(cascade.memory_chunk_seconds(self.ROOT, 4.7 + 14.0 * 0.644, 644.0), 0.0)
        self.assertEqual(cascade.memory_chunk_seconds(self.ROOT, 56.0, 644.0), 0.0)
        # a song shorter than the floor is never chunked
        self.assertEqual(cascade.memory_chunk_seconds(self.ROOT, 1.0, 50.0), 0.0)
        self.assertEqual(cascade.memory_chunk_seconds((1.0, 0.0), 1.0, 644.0), 0.0)

    def test_pass_chunking_settings(self):
        calls = []

        def budget(fraction, max_gb):
            calls.append((fraction, max_gb))
            return {"budget_gb": 8.0, "available_gb": 20.0, "source": "available"}

        spec = {"chunk": {"overlap_s": 6, "min_s": 60, "memory_fraction": 0.4, "max_gb": 12}, "passes": []}
        p = {"id": "root", "memory": {"base_gb": 4.7, "mb_per_s": 14.0}}
        secs, info = cascade.pass_chunking(spec, p, 644.0, budget)
        self.assertAlmostEqual(secs, 3300 / 14.0)
        self.assertEqual(info, {"budget_gb": 8.0, "available_gb": 20.0, "budget_source": "available"})
        self.assertEqual(calls, [(0.4, 12.0)])
        # a pass's own min_s (the karaoke pass: 240 s)
        secs, _ = cascade.pass_chunking(spec, dict(p, chunk={"min_s": 300}), 644.0, budget)
        self.assertEqual(secs, 300.0)
        # a fixed chunk.seconds wins over the memory model and probes nothing (M086 specs, tests)
        calls.clear()
        self.assertEqual(cascade.pass_chunking(dict(spec, chunk={"seconds": 120}), p, 644.0, budget), (120.0, {}))
        self.assertEqual(cascade.pass_chunking(spec, dict(p, chunk={"seconds": 90}), 644.0, budget), (90.0, {}))
        # no memory model, no fixed length: never chunked
        self.assertEqual(cascade.pass_chunking(spec, {"id": "x"}, 644.0, budget), (0.0, {}))
        self.assertEqual(calls, [])

    def test_shipped_fine_cascade_on_this_kind_of_machine(self):
        spec = cascade.resolve_spec("fine")
        # 128 GB Mac with ~90 GB reclaimable (M087's measurement machine): every pass in one piece
        roomy = lambda f, c: memory.budget(None, {}, probe(90, 137), f, c)  # noqa: E731
        self.assertEqual([cascade.pass_chunking(spec, p, 644.0, roomy)[0] for p in spec["passes"]], [0.0] * 3)
        # 16 GB machine with 7 GB free: root/drums chunked, karaoke at its floor
        tight = lambda f, c: memory.budget(None, {}, probe(7, 16), f, c)  # noqa: E731
        secs = [cascade.pass_chunking(spec, p, 644.0, tight)[0] for p in spec["passes"]]
        self.assertEqual(secs[0], 60.0)  # 4.2 GB budget < root base
        self.assertEqual(secs[2], 240.0)


def spec_mem(**chunk):
    c = {"overlap_s": 0.1, "min_s": 0.5}
    c.update(chunk)
    return {"version": "x", "chunk": c,
            "passes": [{"id": "root", "input": "mix", "model": "m", "outputs": {"a": "a", "b": "b"},
                        "memory": {"base_gb": 1.0, "mb_per_s": 1000.0}}]}


class RunTest(unittest.TestCase):
    """A 3 s song; the model needs 1 GB + 1 GB per second of input."""

    def setUp(self):
        self.dir = tempfile.mkdtemp(prefix="wingmix-mem-")
        self.inp = os.path.join(self.dir, "in.wav")
        self.x = song(self.inp, 3.0)

    def tearDown(self):
        shutil.rmtree(self.dir, ignore_errors=True)

    def run_spec(self, s, out, **kw):
        be = LinearBackend()
        res, _, _ = cascade.run_cascade(be, s, self.inp, os.path.join(self.dir, out), "cpu", lambda _: None, **kw)
        return be, res

    def test_budget_sets_chunks_and_report(self):
        be, res = self.run_spec(spec_mem(), "c", env={}, probe=probe(2.4, 64))  # 1.8 GB: 0.8 s chunks
        p = res["passes"][0]
        self.assertEqual(p["chunks"], len(be.calls))
        self.assertGreater(p["chunks"], 3)
        self.assertTrue(all(c <= int(0.8 * SR) + 1 for c in be.calls), be.calls)
        self.assertAlmostEqual(p["chunk_s"], 0.8, places=1)
        self.assertEqual((p["budget_gb"], p["available_gb"], p["budget_source"]), (1.8, 2.4, "available"))
        self.assertAlmostEqual(p["estimate_gb"], 1.8, places=1)

    def test_whole_song_fits_in_one_piece(self):
        be, res = self.run_spec(spec_mem(), "w", env={}, probe=probe(100.0, 64))
        p = res["passes"][0]
        self.assertEqual((p["chunks"], p["chunk_s"], be.calls), (1, 3.0, [3 * SR]))
        self.assertEqual(p["budget_gb"], 16.0)
        self.assertAlmostEqual(p["estimate_gb"], 4.0)

    def test_floor(self):
        be, res = self.run_spec(spec_mem(), "f", env={}, probe=probe(0.5, 64))
        self.assertEqual(res["passes"][0]["chunk_s"], 0.5)

    def test_request_beats_env_beats_probe(self):
        _, res = self.run_spec(spec_mem(), "e", env={memory.ENV: "2.5"}, probe=probe(100.0, 64))
        self.assertEqual((res["passes"][0]["budget_source"], res["passes"][0]["chunk_s"]), ("env", 1.5))
        _, res = self.run_spec(spec_mem(), "r", max_memory_gb=2.0, env={memory.ENV: "2.5"}, probe=probe(100.0, 64))
        self.assertEqual((res["passes"][0]["budget_source"], res["passes"][0]["chunk_s"]), ("request", 1.0))

    def test_protocol_request_field(self):
        out = io.StringIO()
        req = {"id": 7, "input_wav": self.inp, "out_dir": os.path.join(self.dir, "p"), "model": "fine",
               "cascade": spec_mem(), "max_memory_gb": 2.0}
        serve(io.StringIO(json.dumps(req) + "\n"), out, {"WINGMIX_STEMS_BACKEND": "mock", memory.ENV: "50"})
        res = json.loads(out.getvalue().splitlines()[-1])
        self.assertNotIn("error", res, res)
        p = res["passes"][0]
        self.assertEqual((p["budget_source"], p["budget_gb"], p["chunk_s"]), ("request", 2.0, 1.0))
        self.assertEqual(p["chunks"], 4)  # 1 s chunks overlapping by 0.1 s

    def test_spec_is_not_changed_and_stems_match_unchunked(self):
        # The memory-derived length never enters the spec (whose hash is the stem cache key, see mix-stems'
        # StemConfig::cache_model): the spec object is untouched and the stems equal the one-piece run.
        s = spec_mem()
        before = copy.deepcopy(s)
        _, chunked = self.run_spec(s, "a", env={}, probe=probe(3.0, 64))
        self.assertEqual(s, before)
        _, whole = self.run_spec(s, "b", env={}, probe=probe(100.0, 64))
        self.assertGreater(chunked["passes"][0]["chunks"], 1)
        from wingmix_stems import wavio

        for k in ("a", "b"):
            a, b = wavio.read_wav(chunked["stems"][k])[2], wavio.read_wav(whole["stems"][k])[2]
            self.assertLess(max(abs(p - q) for ca, cb in zip(a, b) for p, q in zip(ca, cb)), 2e-6)


if __name__ == "__main__":
    unittest.main()
