"""Small audio-file operations for the cascade (sum stems, scale, least-squares gain).

Uses numpy + soundfile when importable (the real backends' environment; fast on 4-minute songs), else the stdlib
WAV reader/writer (mock backend and tests: no third-party packages). Signals are (channels x samples) either way.
"""

from . import wavio

try:  # pragma: no cover - exercised only in the installed sidecar
    import numpy as _np
    import soundfile as _sf
except Exception:  # noqa: BLE001 - any import failure means "stdlib mode"
    _np = None
    _sf = None


def load(path):
    """Returns (sample_rate, signal)."""
    if _np is not None:
        data, sr = _sf.read(path, dtype="float32", always_2d=True)
        return sr, _np.ascontiguousarray(data.T)
    sr, _, chans = wavio.read_wav(path)
    return sr, chans


def save(path, sr, sig):
    if _np is not None:
        _sf.write(path, _np.asarray(sig).T, sr, subtype="FLOAT")
    else:
        wavio.write_wav_f32(path, sr, sig)


def channels(sig):
    return len(sig)


def length(sig):
    return len(sig[0]) if len(sig) else 0


def zeros_like(sig):
    if _np is not None:
        return _np.zeros_like(sig)
    return [[0.0] * len(c) for c in sig]


def fit(sig, like):
    """`sig` with `like`'s channel count (mono <-> stereo) and length (pad/truncate)."""
    n, ch = length(like), channels(like)
    if _np is not None:
        s = _np.asarray(sig, dtype=_np.float32)
        if s.shape[0] != ch:
            s = _np.repeat(s.mean(0, keepdims=True), ch, axis=0)
        out = _np.zeros((ch, n), dtype=_np.float32)
        m = min(n, s.shape[1])
        out[:, :m] = s[:, :m]
        return out
    s = sig
    if len(s) != ch:
        mono = [sum(v) / len(s) for v in zip(*s)]
        s = [list(mono) for _ in range(ch)]
    return [(list(c[:n]) + [0.0] * max(0, n - len(c))) for c in s]


def add(a, b):
    if _np is not None:
        return a + b
    return [[x + y for x, y in zip(ca, cb)] for ca, cb in zip(a, b)]


def scale(a, g):
    if _np is not None:
        return a * _np.float32(g)
    return [[x * g for x in c] for c in a]


def dot(a, b):
    if _np is not None:
        return float(_np.vdot(_np.asarray(a, dtype=_np.float64), _np.asarray(b, dtype=_np.float64)))
    return sum(x * y for ca, cb in zip(a, b) for x, y in zip(ca, cb))


def peak(a):
    if _np is not None:
        return float(_np.abs(a).max()) if a.size else 0.0
    return max((abs(x) for c in a for x in c), default=0.0)
