"""Hierarchical (fine) stem cascade: a root pass on the mix, then child passes on coarse stems (M072).

A cascade spec (``cascades.json``, or sent inline by the client) lists passes. Each pass runs one model on its
input (``"mix"`` or a coarse stem path) through ``backend.run_pass`` and maps the model's stem names to tree paths
(``outputs``; several names mapped to one path are summed). ``group`` builds a coarse stem as the sum of children, so
a 6-stem root still yields the 4-stem coarse layer (vocals/drums/bass/other) with ``other/guitar`` etc. below it.

Level handling: the pass input is pre-scaled to a 0.5 peak (backends that normalise loud outputs never touch it) and
the outputs are scaled back, then by the least-squares gain that makes them sum to the input (clamped to x0.25..4;
reported per pass). Children therefore keep their level relative to the mix.

Failure policy: a failing root pass fails the request; a failing child pass is recorded in ``failed`` and its parent
stem is kept as is. Passes run one at a time (bounded peak memory: one model and one stem in RAM).

Result: ``{"stems": {path: wav}, "tree": {parent: [children]}, "models": {pass_id: {...}}, "failed": {pass_id:
msg}, "passes": [{id, model, version, device, elapsed_s, ok, gain}]}``; the root's parent key is ``""``.
"""

import json
import os
import time

from . import audioops

INPUT_PEAK = 0.5


def load_cascades():
    with open(os.path.join(os.path.dirname(__file__), "cascades.json")) as f:
        d = json.load(f)
    return {k: v for k, v in d.items() if not k.startswith("_")}


def resolve_spec(model, inline=None):
    """The spec for a request: the inline one if given, else the named cascade from cascades.json."""
    if inline:
        return inline
    cascades = load_cascades()
    if model not in cascades:
        raise ValueError("unknown cascade %r (have: %s)" % (model, ", ".join(sorted(cascades))))
    return cascades[model]


def is_cascade(model, req=None):
    return bool(req and req.get("cascade")) or model in load_cascades()


def _parent(path):
    return path.rsplit("/", 1)[0] if "/" in path else ""


def _safe(path):
    return path.replace("/", "__")


def _run_one(backend, p, src_wav, out_dir, device, sub):
    """Runs one pass; returns ({tree_path: wav}, info)."""
    pass_dir = os.path.join(out_dir, "pass-" + p["id"])
    os.makedirs(pass_dir, exist_ok=True)
    sr, x = audioops.load(src_wav)
    pk = audioops.peak(x)
    pre = INPUT_PEAK / pk if pk > 1e-9 else 1.0
    scaled = os.path.join(pass_dir, "input.wav")
    audioops.save(scaled, sr, audioops.scale(x, pre))
    raw, version, used = backend.run_pass(p, scaled, pass_dir, device, sub)
    raw = {k.lower(): v for k, v in raw.items()}
    outputs = p["outputs"]
    missing = [n for n in outputs if n.lower() not in raw]
    if missing:
        raise RuntimeError("pass %s: model produced no %s (got %s)" % (p["id"], missing, sorted(raw)))
    sums = {}
    for name, path in outputs.items():
        _, s = audioops.load(raw[name.lower()])
        s = audioops.fit(s, x)
        sums[path] = audioops.add(sums[path], s) if path in sums else s
    for path in sums:
        sums[path] = audioops.scale(sums[path], 1.0 / pre)
    total = None
    for s in sums.values():
        total = s if total is None else audioops.add(total, s)
    den = audioops.dot(total, total)
    gain = audioops.dot(x, total) / den if den > 1e-12 else 1.0
    gain = min(max(gain, 0.25), 4.0)
    for path, s in list(sums.items()):
        sums[path] = audioops.scale(s, gain)
    for parent, children in (p.get("group") or {}).items():
        g = None
        for c in children:
            g = sums[c] if g is None else audioops.add(g, sums[c])
        sums[parent] = g
    files = {}
    for path, s in sums.items():
        f = os.path.join(out_dir, _safe(path) + ".wav")
        audioops.save(f, sr, s)
        files[path] = f
    if os.environ.get("WINGMIX_STEMS_KEEP_PASSES") != "1":
        for fn in os.listdir(pass_dir):
            try:
                os.remove(os.path.join(pass_dir, fn))
            except OSError:
                pass
        try:
            os.rmdir(pass_dir)
        except OSError:
            pass
    return files, {"version": version, "device": used, "gain": round(gain, 4)}


def run_cascade(backend, spec, input_wav, out_dir, device, progress):
    """Executes ``spec``; returns (result dict, backend version, device)."""
    os.makedirs(out_dir, exist_ok=True)
    passes = spec["passes"]
    if not passes or passes[0]["input"] != "mix":
        raise ValueError("cascade: the first pass must take the mix")
    total_w = sum(float(p.get("weight", 1.0)) for p in passes) or 1.0
    done_w = 0.0
    stems, tree, models, failed, report = {}, {}, {}, {}, []
    version, device_used = None, "cpu"
    progress(0.0)
    for p in passes:
        w = float(p.get("weight", 1.0))
        t0 = time.time()

        def sub(x, base=done_w, w=w):
            progress(min(1.0, (base + w * min(max(float(x), 0.0), 1.0)) / total_w))

        src = input_wav if p["input"] == "mix" else stems.get(p["input"])
        entry = {"id": p["id"], "input": p["input"], "model": p["model"]}
        try:
            if src is None:
                raise RuntimeError("input stem %r not produced" % p["input"])
            files, info = _run_one(backend, p, src, out_dir, device, sub)
        except Exception as e:  # noqa: BLE001
            if p["input"] == "mix":
                raise
            failed[p["id"]] = "%s: %s" % (type(e).__name__, e)
            entry.update(ok=False, elapsed_s=round(time.time() - t0, 3), error=failed[p["id"]])
            report.append(entry)
            done_w += w
            progress(min(1.0, done_w / total_w))
            continue
        version = version or info["version"]
        device_used = info["device"] or device_used
        models[p["id"]] = {"model": p["model"], "version": info["version"], "input": p["input"]}
        for path, f in files.items():
            stems[path] = f
            parent = _parent(path)
            kids = tree.setdefault(parent, [])
            if path not in kids:
                kids.append(path)
        entry.update(ok=True, elapsed_s=round(time.time() - t0, 3), device=info["device"], gain=info["gain"],
                     version=info["version"])
        report.append(entry)
        done_w += w
        progress(min(1.0, done_w / total_w))
    for k in tree:
        tree[k].sort()
    progress(1.0)
    return (
        {"stems": stems, "tree": tree, "models": models, "failed": failed, "passes": report},
        version or "",
        device_used,
    )
