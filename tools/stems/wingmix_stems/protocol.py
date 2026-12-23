"""JSON-lines protocol loop (stdlib only; backends are imported lazily so this runs without torch).

stdin, one request per line:
    {"id": 1, "input_wav": "/x/in.wav", "out_dir": "/x/out", "model": "htdemucs", "device": "auto"}
    {"id": 2, ..., "model": "fine", "cascade": {...}}     fine cascade (protocol 2, M072); "cascade" is optional
                                                          (default: the named entry of cascades.json)
    {"id": 3, ..., "model": "fine", "max_memory_gb": 4}   optional (M087): memory budget per pass, overrides the
                                                          env WINGMIX_STEMS_MAX_MEMORY_GB and the probed budget
stdout, one message per line (anything else a library prints is routed to stderr):
    {"ready": true, "protocol": 2}                                   once at start-up
    {"id": 1, "progress": 0.25}                                      zero or more
    {"id": 1, "stems": {"vocals": "/x/out/vocals.wav", ...}, "model": "htdemucs", "version": "4.1.0",
     "device": "cpu", "elapsed_s": 61.2}                             success
    {"id": 1, "error": "message"}                                    failure (the loop keeps serving)
A cascade success reply adds "tree" ({parent: [children]}, root parent ""), "models" ({pass id: {model, version,
input}}), "failed" ({pass id: message}: that child pass failed, its parent stem is kept) and "passes" (per-pass
elapsed_s/device/gain, chunks/chunk_s and, for memory-sized passes, budget_gb/available_gb/budget_source/estimate_gb);
"stems" is keyed by tree path ("vocals", "drums/kick", ...). See cascade.py.
Stem outputs are float32 WAVs at the input sample rate. Exits on stdin EOF.
"""

import json
import sys
import time

from . import PROTOCOL, cascade


def get_cascade_backend(spec, env):
    if env.get("WINGMIX_STEMS_BACKEND") == "mock":
        from . import mock_backend

        return mock_backend
    if spec.get("backend", "audio-separator") == "audio-separator":
        from . import separator_backend

        return separator_backend
    raise ValueError("unknown cascade backend %r" % spec.get("backend"))


def get_backend(model, env):
    """Returns (backend_module, effective_model). WINGMIX_STEMS_BACKEND=mock selects the stdlib test backend."""
    if env.get("WINGMIX_STEMS_BACKEND") == "mock":
        from . import mock_backend

        return mock_backend
    if model.startswith("htdemucs"):
        from . import demucs_backend

        return demucs_backend
    if model == "umxhq":
        from . import umx_backend

        return umx_backend
    raise ValueError("unknown model %r (supported: htdemucs, htdemucs_ft, htdemucs_6s, umxhq)" % model)


def serve(stdin, out, env):
    def send(obj):
        out.write(json.dumps(obj, separators=(",", ":")) + "\n")
        out.flush()

    send({"ready": True, "protocol": PROTOCOL})
    for line in stdin:
        line = line.strip()
        if not line:
            continue
        rid = None
        try:
            req = json.loads(line)
            rid = req.get("id")
            model = req.get("model", "htdemucs")
            t0 = time.time()

            def progress(p, rid=rid):
                send({"id": rid, "progress": round(min(max(float(p), 0.0), 1.0), 4)})

            if cascade.is_cascade(model, req):
                spec = cascade.resolve_spec(model, req.get("cascade"))
                backend = get_cascade_backend(spec, env)
                res, version, device = cascade.run_cascade(
                    backend, spec, req["input_wav"], req["out_dir"], req.get("device", "auto"), progress,
                    max_memory_gb=req.get("max_memory_gb"), env=env,
                )
                res.update(id=rid, model=model, version=version, device=device,
                           elapsed_s=round(time.time() - t0, 3))
                send(res)
                continue
            backend = get_backend(model, env)

            stems, version, device = backend.separate(
                req["input_wav"], req["out_dir"], model, req.get("device", "auto"), progress
            )
            send(
                {
                    "id": rid,
                    "stems": stems,
                    "model": model,
                    "version": version,
                    "device": device,
                    "elapsed_s": round(time.time() - t0, 3),
                }
            )
        except Exception as e:  # keep serving; the client decides what to do
            send({"id": rid, "error": "%s: %s" % (type(e).__name__, e)})
    return 0


def main(argv, stdin=None, stdout=None, env=None):
    import os

    env = os.environ if env is None else env
    if "--fetch-weights" in argv:
        model = argv[argv.index("--fetch-weights") + 1]
        if cascade.is_cascade(model):
            backend = get_cascade_backend(cascade.resolve_spec(model), env)
        else:
            backend = get_backend(model, env)
        backend.fetch_weights(model)
        print("weights ready: %s" % model, file=sys.stderr)
        return 0
    # Libraries print to stdout; keep it for the protocol only.
    out = stdout or sys.stdout
    sys.stdout = sys.stderr
    return serve(stdin or sys.stdin, out, env)
