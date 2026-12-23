"""Hierarchical (fine) stem cascade: a root pass on the mix, then child passes on coarse stems (M072).

A cascade spec (``cascades.json``, or sent inline by the client) lists passes. Each pass runs one model on its
input (``"mix"`` or a coarse stem path) through ``backend.run_pass`` and maps the model's stem names to tree paths
(``outputs``; several names mapped to one path are summed). ``group`` builds a coarse stem as the sum of children, so
a 6-stem root still yields the 4-stem coarse layer (vocals/drums/bass/other) with ``other/guitar`` etc. below it.

Level handling: the pass input is pre-scaled to a 0.5 peak (backends that normalise loud outputs never touch it) and
the outputs are scaled back, then by the least-squares gain that makes them sum to the input (clamped to x0.25..4;
reported per pass). Children therefore keep their level relative to the mix.

Chunking (M086, M087): a pass separates an input longer than its chunk length in chunks that share an overlap with
their neighbours, crossfaded over the overlap (raised cosine), and streams stems to disk, so peak memory is set by
the chunk length, not the song's. When the backend reports the model's own overlap-add grid (audio-separator's MDXC /
Roformer models), chunks are aligned to it and overlap enough that every output sample outside the crossfade's guard
zones sees the same model windows as in one piece: the stems equal the unchunked ones up to float rounding (see
``chunk_plan``). The chunk settings are the spec's ``chunk`` merged with the pass's own ``chunk``:

- ``seconds`` > 0: fixed chunks of at most that many seconds (M086; tests, and passes without a memory model);
- else, with a ``memory`` model (``{"base_gb", "mb_per_s"}``: the pass's measured peak memory is base + MB per second
  of input, safety margin included), the chunk length comes from the memory the machine can spare at the start of
  the pass (M087, ``memory.budget``: ``max_memory_gb`` of the request, else ``WINGMIX_STEMS_MAX_MEMORY_GB``, else
  ``memory_fraction`` × available memory, at most ``total_cap`` × physical memory): (budget − base) / slope seconds,
  at least ``min_s``; when the whole input fits, it is separated in one piece (no overlap separated twice);
- neither: the whole input in one piece.

``overlap_s`` is the minimum overlap (widened on a model grid). Inputs up to the chunk length run in one piece.

Failure policy: a failing root pass fails the request; a failing child pass is recorded in ``failed`` and its parent
stem is kept as is. Passes run one at a time (bounded peak memory: one model and one chunk in RAM).

Result: ``{"stems": {path: wav}, "tree": {parent: [children]}, "models": {pass_id: {...}}, "failed": {pass_id:
msg}, "passes": [{id, model, version, device, elapsed_s, ok, gain, chunks, chunk_s, budget_gb, available_gb,
budget_source, estimate_gb}]}`` (``chunk_s``: the chunk length used, the input's length when in one piece; ``budget_*`` only for a
memory-sized pass; ``estimate_gb``: the memory model's peak for ``chunk_s``); the root's parent key is ``""``.
"""

import json
import math
import os
import time

from . import audioops, memory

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


BLOCK = 1 << 20  # frames per block for the streaming passes over a whole stem


class ChunkPlan:
    """How a pass splits a long input (M086), in frames: chunks of at most ``chunk`` frames that share ``overlap``
    frames with their neighbours; starts and inner ends are multiples of ``align``; inside an overlap the first and
    last ``guard`` frames are taken whole from the earlier / later chunk and the rest is crossfaded."""

    def __init__(self, chunk=0, overlap=0, align=1, guard=0):
        self.chunk, self.overlap, self.align, self.guard = chunk, overlap, align, guard

    def ranges(self, n):
        return plan_chunks(n, self.chunk, self.overlap, self.align)

    def weights(self):
        """Per-frame weight of the later chunk across one overlap: 0 over the first guard, a raised-cosine fade, 1
        over the last guard."""
        return [0.0] * self.guard + fade_in(self.overlap - 2 * self.guard) + [1.0] * self.guard


def _up(x, a):
    return -(-x // a) * a


def chunk_settings(spec, p):
    """The pass's chunk settings: the spec's ``chunk`` updated with the pass's own."""
    return dict(spec.get("chunk") or {}, **(p.get("chunk") or {}))


def memory_model(spec, p):
    """(base_gb, mb_per_s) of the pass's ``memory`` (else the spec's), or None."""
    m = p.get("memory") or spec.get("memory")
    if not m:
        return None
    return float(m["base_gb"]), float(m["mb_per_s"])


MIN_CHUNK_S = 60.0


def memory_chunk_seconds(model, budget_gb, duration_s, min_s=MIN_CHUNK_S):
    """Chunk length in seconds for a pass whose peak memory is ``base_gb + mb_per_s`` × seconds of input under
    ``budget_gb``: (budget − base) / slope, at least ``min_s``; 0 (= the whole input) when the input fits or the floor
    is the whole input anyway."""
    base, slope = model
    if slope <= 0:
        return 0.0
    fit = (budget_gb - base) * 1000.0 / slope
    secs = max(fit, float(min_s))
    return 0.0 if secs >= duration_s else secs


def pass_chunking(spec, p, duration_s, budget=None):
    """(chunk seconds or 0 for none, report fields) for pass ``p`` on ``duration_s`` seconds of input.

    ``budget(fraction, total_cap)`` returns ``memory.budget``'s dict; it is called only for a memory-sized pass.
    """
    c = chunk_settings(spec, p)
    secs = float(c.get("seconds", 0) or 0)
    if secs > 0:
        return secs, {}
    model = memory_model(spec, p)
    if model is None:
        return 0.0, {}
    b = (budget or (lambda fraction, total_cap: memory.budget(fraction=fraction, total_cap=total_cap)))(
        float(c.get("memory_fraction", memory.FRACTION)), float(c.get("total_cap", memory.TOTAL_CAP)))
    secs = memory_chunk_seconds(model, b["budget_gb"], duration_s, float(c.get("min_s", MIN_CHUNK_S)))
    info = {"budget_gb": b["budget_gb"], "available_gb": b.get("available_gb"), "budget_source": b["source"]}
    return secs, info


def chunk_plan(spec, p, sr, grid=None, seconds=None):
    """The ChunkPlan of pass ``p`` for chunks of ``seconds`` (default: the chunk settings' fixed ``seconds``; 0 or
    none = never chunk) overlapping by at least the settings' ``overlap_s``.

    ``chunk`` must be at least 3 overlaps (every chunk then has a stretch of its own between its two overlaps); on a
    grid it is raised to that if needed.
    ``grid`` = (step, window) frames of the model's own overlap-add (the backend's, if it knows it). Chunks are then
    aligned to ``step`` and the overlap is widened so its crossfade lies where both chunks see every model window the
    whole input would have (``guard = window - step`` from each end): there the chunks reproduce the unchunked output
    and the crossfade changes nothing.
    """
    c = chunk_settings(spec, p)
    secs = float(c.get("seconds", 0) or 0) if seconds is None else float(seconds)
    ov = float(c.get("overlap_s", 0))
    if secs <= 0:
        return ChunkPlan()
    chunk, overlap, align, guard = int(round(secs * sr)), int(round(ov * sr)), 1, 0
    if grid:
        step, window = int(grid[0]), int(grid[1])
        if step > 0 and window >= step:
            align, guard = step, window - step
            overlap = _up(max(overlap, 2 * guard + 1), step)
            chunk = max(chunk // step * step, 3 * overlap)  # a model with a long window gets longer chunks
    if overlap < 2 * guard + 1 or chunk < 3 * overlap:
        raise ValueError("cascade chunk: %s s too short for an overlap of %d frames (pass %s)"
                         % (secs, overlap, p.get("id")))
    return ChunkPlan(chunk, overlap, align, guard)


def plan_chunks(n, chunk, overlap, align=1):
    """Frame ranges [(start, stop)] covering 0..n for chunked separation (M086).

    One range (the whole input) when ``n <= chunk`` or chunking is off (``chunk <= 0``). Otherwise ranges of nearly
    equal length (at most ``chunk``) where neighbours share exactly ``overlap`` frames; starts and every end but the
    last are multiples of ``align`` (``chunk`` and ``overlap`` must be too).
    """
    if chunk <= 0 or n <= chunk:
        return [(0, n)]
    k = -(-(n - overlap) // (chunk - overlap))
    hop = _up(-(-(n - overlap) // k), align)
    out, s = [], 0
    while s + chunk < n:
        out.append((s, s + hop + overlap))
        s += hop
    out.append((s, n))
    return out


def fade_in(n):
    """Raised-cosine fade-in weights over n frames (the fade-out is ``1 - w``, so the pair sums to 1)."""
    return [math.sin(0.5 * math.pi * (i + 0.5) / n) ** 2 for i in range(n)]


def _stream_peak(path, n):
    pk = 0.0
    for b in range(0, n, BLOCK):
        pk = max(pk, audioops.peak(audioops.read_range(path, b, min(n, b + BLOCK))))
    return pk


def _remove_tree(d):
    for root, dirs, files in os.walk(d, topdown=False):
        for fn in files:
            try:
                os.remove(os.path.join(root, fn))
            except OSError:
                pass
        for dn in dirs:
            try:
                os.rmdir(os.path.join(root, dn))
            except OSError:
                pass
    try:
        os.rmdir(d)
    except OSError:
        pass


class _Runner:
    """One model per pass: the backend's ``open_pass`` (model loaded once for every chunk) or ``run_pass`` per chunk."""

    def __init__(self, backend, p, device):
        self.backend, self.p, self.device = backend, p, device
        self.session = backend.open_pass(p, device) if hasattr(backend, "open_pass") else None

    def run(self, input_wav, out_dir, progress):
        if self.session is not None:
            return self.session.run(input_wav, out_dir, progress)
        return self.backend.run_pass(self.p, input_wav, out_dir, self.device, progress)

    def grid(self, sr):
        """(step, window) frames of the model's overlap-add at ``sr``, if the backend knows it, else None."""
        g = getattr(self.session, "grid", None)
        return g(sr) if g else None

    def close(self):
        if self.session is not None:
            self.session.close()


def _run_one(backend, p, src_wav, out_dir, device, sub, planner=None):
    """Runs one pass; returns ({tree_path: wav}, info).

    The input is separated in chunks (``plan_chunks``; one chunk for short inputs) whose overlaps are crossfaded
    (raised cosine, weights summing to 1), and stems are streamed to disk, so peak memory is set by the chunk length,
    not by the song's (M086). The gain to the input and the coarse groups are then applied block by block.
    """
    pass_dir = os.path.join(out_dir, "pass-" + p["id"])
    os.makedirs(pass_dir, exist_ok=True)
    sr, nch, n = audioops.info(src_wav)
    runner = _Runner(backend, p, device)
    try:
        plan = planner(sr, runner.grid(sr)) if planner else ChunkPlan()
        chunks = plan.ranges(n)
    except Exception:
        runner.close()
        raise
    overlap = plan.overlap
    pk = _stream_peak(src_wav, n)
    pre = INPUT_PEAK / pk if pk > 1e-9 else 1.0
    outputs = p["outputs"]
    paths = list(dict.fromkeys(outputs.values()))
    raw_files = {path: os.path.join(pass_dir, "raw-" + _safe(path) + ".wav") for path in paths}
    writers = {path: audioops.Writer(f, sr, nch) for path, f in raw_files.items()}
    acc = {"xt": 0.0, "tt": 0.0}

    def emit(segs, x):
        total = None
        for path in paths:
            writers[path].write(segs[path])
            total = segs[path] if total is None else audioops.add(total, segs[path])
        acc["xt"] += audioops.dot(x, total)
        acc["tt"] += audioops.dot(total, total)

    version = used = None
    tails, w_in = {}, plan.weights() if len(chunks) > 1 else []
    try:
        for i, (s, e) in enumerate(chunks):
            last = i == len(chunks) - 1
            x = audioops.read_range(src_wav, s, e)
            cdir = pass_dir if len(chunks) == 1 else os.path.join(pass_dir, "chunk-%03d" % i)
            os.makedirs(cdir, exist_ok=True)
            scaled = os.path.join(cdir, "input.wav")
            audioops.save(scaled, sr, audioops.scale(x, pre))

            def csub(f, i=i):
                sub((i + min(max(float(f), 0.0), 1.0)) / len(chunks))

            raw, version, used = runner.run(scaled, cdir, csub)
            raw = {k.lower(): v for k, v in raw.items()}
            missing = [nm for nm in outputs if nm.lower() not in raw]
            if missing:
                raise RuntimeError("pass %s: model produced no %s (got %s)" % (p["id"], missing, sorted(raw)))
            sums = {}
            for name, path in outputs.items():
                _, st = audioops.load(raw[name.lower()])
                st = audioops.fit(st, x)
                sums[path] = audioops.add(sums[path], st) if path in sums else st
            for path in sums:
                sums[path] = audioops.scale(sums[path], 1.0 / pre)
            m = e - s
            head = overlap if i > 0 else 0
            body_end = m if last else m - overlap
            if i > 0:
                emit({path: audioops.crossfade(tails[path], audioops.crop(sums[path], 0, head), w_in)
                      for path in paths}, audioops.crop(x, 0, head))
            emit({path: audioops.crop(sums[path], head, body_end) for path in paths},
                 audioops.crop(x, head, body_end))
            tails = {path: audioops.crop(sums[path], body_end, m) for path in paths} if not last else {}
            del sums, x
            if len(chunks) > 1 and os.environ.get("WINGMIX_STEMS_KEEP_PASSES") != "1":
                _remove_tree(cdir)
    finally:
        runner.close()
        for w in writers.values():
            w.close()
    gain = acc["xt"] / acc["tt"] if acc["tt"] > 1e-12 else 1.0
    gain = min(max(gain, 0.25), 4.0)
    groups = p.get("group") or {}
    files = {path: os.path.join(out_dir, _safe(path) + ".wav") for path in list(paths) + list(groups)}
    final = {path: audioops.Writer(f, sr, nch) for path, f in files.items()}
    try:
        for b in range(0, n, BLOCK):
            blk = {path: audioops.scale(audioops.read_range(raw_files[path], b, min(n, b + BLOCK)), gain)
                   for path in paths}
            for parent, children in groups.items():
                g = None
                for c in children:
                    g = blk[c] if g is None else audioops.add(g, blk[c])
                blk[parent] = g
            for path, w in final.items():
                w.write(blk[path])
    finally:
        for w in final.values():
            w.close()
    if os.environ.get("WINGMIX_STEMS_KEEP_PASSES") != "1":
        _remove_tree(pass_dir)
    chunk_s = plan.chunk / sr if len(chunks) > 1 else n / sr  # the planned (longest) chunk
    return files, {"version": version, "device": used, "gain": round(gain, 4), "chunks": len(chunks),
                   "chunk_s": round(chunk_s, 1)}


def run_cascade(backend, spec, input_wav, out_dir, device, progress, max_memory_gb=None, env=None,
                probe=memory.available):
    """Executes ``spec``; returns (result dict, backend version, device).

    ``max_memory_gb`` (the request's) / ``env`` (``WINGMIX_STEMS_MAX_MEMORY_GB``) / ``probe`` (``memory.available``)
    set the memory budget of memory-sized passes, read at the start of each pass (M087)."""

    def budget(fraction, total_cap):
        return memory.budget(max_memory_gb, env, probe, fraction, total_cap)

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
            sr, _, n = audioops.info(src)
            secs, mem = pass_chunking(spec, p, n / sr, budget)
            entry.update(mem)
            files, info = _run_one(backend, p, src, out_dir, device, sub,
                                   lambda sr, grid, p=p, secs=secs: chunk_plan(spec, p, sr, grid, secs))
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
                     version=info["version"], chunks=info["chunks"], chunk_s=info["chunk_s"])
        model = memory_model(spec, p)
        if model and mem:
            entry["estimate_gb"] = round(model[0] + model[1] * info["chunk_s"] / 1000.0, 2)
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
