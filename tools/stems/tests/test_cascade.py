"""Stdlib unittest for the fine cascade with the mock backend (no numpy/torch/downloads).

Run: `cd tools/stems && python3 -m unittest discover -s tests` (also run by mix-stems' `python_unit_tests`).
"""

import io
import json
import math
import os
import shutil
import tempfile
import unittest

from wingmix_stems import PROTOCOL, cascade, separator_backend, wavio
from wingmix_stems.protocol import serve

SR = 16000


def write_song(path, secs=0.6):
    n = int(SR * secs)
    chans = []
    for c in range(2):
        x = []
        for i in range(n):
            t = i / SR
            x.append(0.3 * math.sin(2 * math.pi * 60 * t) + 0.1 * math.sin(2 * math.pi * (1000 + c * 7) * t)
                     + 0.05 * math.sin(2 * math.pi * 6000 * t))
        chans.append(x)
    wavio.write_wav_f32(path, SR, chans)


def read(path):
    return wavio.read_wav(path)[2]


def max_abs_diff(a, b):
    return max(abs(x - y) for ca, cb in zip(a, b) for x, y in zip(ca, cb))


def add(a, b):
    return [[x + y for x, y in zip(ca, cb)] for ca, cb in zip(a, b)]


class CascadeTest(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp(prefix="wingmix-cascade-")
        self.song = os.path.join(self.dir, "in.wav")
        write_song(self.song)
        self.env = {"WINGMIX_STEMS_BACKEND": "mock"}
        self._saved = {k: os.environ.get(k) for k in ("WINGMIX_STEMS_MOCK_FAIL_PASS", "WINGMIX_STEMS_MOCK_MODE")}
        for k in self._saved:
            os.environ.pop(k, None)

    def tearDown(self):
        shutil.rmtree(self.dir, ignore_errors=True)
        for k, v in self._saved.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v

    def request(self, **kw):
        req = {"id": 7, "input_wav": self.song, "out_dir": os.path.join(self.dir, "out"), "device": "cpu"}
        req.update(kw)
        out = io.StringIO()
        serve(io.StringIO(json.dumps(req) + "\n"), out, self.env)
        msgs = [json.loads(line) for line in out.getvalue().splitlines()]
        self.assertEqual(msgs[0], {"ready": True, "protocol": PROTOCOL})
        prog = [m["progress"] for m in msgs[1:] if "progress" in m]
        return msgs[-1], prog

    def assert_sums(self, res, parent, children, tol=2e-4):
        total = None
        for c in children:
            s = read(res["stems"][c])
            total = s if total is None else add(total, s)
        ref = read(self.song) if parent == "" else read(res["stems"][parent])
        self.assertLess(max_abs_diff(total, ref), tol, parent)

    def test_fine_tree_sums_and_progress(self):
        res, prog = self.request(model="fine")
        self.assertNotIn("error", res, res)
        self.assertEqual(res["model"], "fine")
        self.assertEqual(res["version"], "mock-1")
        tree = res["tree"]
        self.assertEqual(tree[""], ["bass", "drums", "other", "vocals"])
        self.assertEqual(tree["drums"], ["drums/cymbals", "drums/hihat", "drums/kick", "drums/snare", "drums/toms"])
        self.assertEqual(tree["vocals"], ["vocals/backing", "vocals/lead"])
        self.assertEqual(tree["other"], ["other/guitar", "other/piano", "other/rest"])
        for parent, kids in tree.items():
            for k in kids:
                self.assertTrue(os.path.isfile(res["stems"][k]), k)
            self.assert_sums(res, parent, kids)
        self.assertEqual(res["failed"], {})
        self.assertEqual(sorted(res["models"]), ["drums", "root", "vocals"])
        self.assertEqual([p["id"] for p in res["passes"]], ["root", "drums", "vocals"])
        self.assertTrue(all(p["ok"] and p["elapsed_s"] >= 0 and abs(p["gain"] - 1) < 1e-3 for p in res["passes"]))
        self.assertTrue(prog and prog == sorted(prog) and prog[-1] == 1.0, prog)
        # pass scratch directories are cleaned up
        self.assertFalse([d for d in os.listdir(os.path.join(self.dir, "out")) if d.startswith("pass-")])

    def test_child_failure_keeps_parent(self):
        os.environ["WINGMIX_STEMS_MOCK_FAIL_PASS"] = "drums"
        res, _ = self.request(model="fine")
        self.assertNotIn("error", res)
        self.assertIn("drums", res["failed"])
        self.assertIn("mock pass failure", res["failed"]["drums"])
        self.assertIn("drums", res["stems"])
        self.assertNotIn("drums", res["tree"])
        self.assertFalse([k for k in res["stems"] if k.startswith("drums/")])
        self.assertIn("vocals/lead", res["stems"])
        self.assertEqual([p["ok"] for p in res["passes"]], [True, False, True])

    def test_root_failure_is_an_error(self):
        os.environ["WINGMIX_STEMS_MOCK_FAIL_PASS"] = "root"
        res, _ = self.request(model="fine")
        self.assertIn("mock pass failure", res["error"])

    def test_fine_demucs_and_inline_spec(self):
        res, _ = self.request(model="fine-demucs")
        self.assertEqual(sorted(res["models"]), ["drums", "other", "root", "vocals"])
        self.assertEqual(res["tree"]["other"], ["other/guitar", "other/piano", "other/rest"])
        self.assert_sums(res, "other", res["tree"]["other"])
        spec = {"version": "x", "passes": [
            {"id": "root", "input": "mix", "model": "m", "outputs": {"bass": "bass", "drums": "drums"}},
            {"id": "d", "input": "drums", "model": "n", "outputs": {"kick": "drums/kick", "snare": "drums/snare"}},
        ]}
        res, _ = self.request(model="custom", cascade=spec)
        self.assertEqual(res["tree"], {"": ["bass", "drums"], "drums": ["drums/kick", "drums/snare"]})

    def test_coarse_request_unchanged(self):
        res, _ = self.request(model="htdemucs")
        self.assertEqual(sorted(res["stems"]), ["bass", "drums", "other", "vocals"])
        self.assertNotIn("tree", res)

    def test_cascades_json_lists_every_model_file(self):
        for name, spec in cascade.load_cascades().items():
            files = {f["name"]: f for f in spec["files"]}
            self.assertTrue(spec["package"].startswith("audio-separator"), name)
            for p in spec["passes"]:
                self.assertIn(p["model"], files, (name, p["id"]))
            for f in spec["files"]:
                self.assertTrue(f["url"].startswith("https://") and f["bytes"] > 0, f)
            ids = [p["id"] for p in spec["passes"]]
            self.assertEqual(len(ids), len(set(ids)))


class PassParamsTest(unittest.TestCase):
    def test_defaults_leave_the_model_config_alone(self):
        m = separator_backend.mdxc_params(None)
        self.assertEqual((m["overlap"], m["batch_size"], m["override_model_segment_size"]), (None, None, False))

    def test_overrides(self):
        m = separator_backend.mdxc_params({"overlap": 2, "segment_size": 1001, "batch_size": 4})
        self.assertEqual((m["overlap"], m["segment_size"], m["batch_size"], m["override_model_segment_size"]),
                         (2, 1001, 4, True))

    def test_every_cascade_pass_param_is_known(self):
        known = {"overlap", "segment_size", "batch_size", "precision"}
        for name, spec in cascade.load_cascades().items():
            for p in spec["passes"]:
                self.assertLessEqual(set(p.get("params", {})), known, (name, p["id"]))
                self.assertGreater(p.get("params", {}).get("overlap", 1), 0)


if __name__ == "__main__":
    unittest.main()
