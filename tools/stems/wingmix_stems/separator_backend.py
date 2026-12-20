"""python-audio-separator backend for the fine cascade (M072): MDX23C / Roformer / Demucs models by file name.

Needs the `--profile fine` environment (`uv sync --extra fine`). Not exercised by the repository's tests (they use
mock_backend); see backlog/tasks/M072 for the manual check. Weights live in `$AUDIO_SEPARATOR_MODEL_DIR`, else
`$XDG_CACHE_HOME/audio-separator-models` (the Rust client and install.sh point XDG_CACHE_HOME at
`<state>/stems/cache`), and are only fetched by `--fetch-weights <cascade>` (install.sh --approved).
"""

import os
import re

STEM_RE = re.compile(r"_\(([^)]+)\)")


def model_dir():
    d = os.environ.get("AUDIO_SEPARATOR_MODEL_DIR")
    if d:
        return d
    base = os.environ.get("XDG_CACHE_HOME") or os.path.join(os.path.expanduser("~"), ".cache")
    return os.path.join(base, "audio-separator-models")


def version():
    from importlib.metadata import version as v

    return v("audio-separator")


def _device():
    try:
        import torch

        if torch.backends.mps.is_available():
            return "mps"
        if torch.cuda.is_available():
            return "cuda"
    except Exception:  # noqa: BLE001
        pass
    return "cpu"


def _separator(out_dir):
    import logging

    from audio_separator.separator import Separator

    return Separator(
        log_level=logging.WARNING,
        model_file_dir=model_dir(),
        output_dir=out_dir,
        output_format="WAV",
        use_soundfile=True,  # float WAVs (input is float), no 16-bit clipping
        normalization_threshold=1.0,  # input is pre-scaled to a 0.5 peak, so this never rescales a stem
        amplification_threshold=0.0,
        sample_rate=44100,
    )


def fetch_weights(cascade_name):
    """Downloads every model of a cascade (one-shot, install.sh --approved only)."""
    from .cascade import resolve_spec

    spec = resolve_spec(cascade_name)
    os.makedirs(model_dir(), exist_ok=True)
    sep = _separator(model_dir())
    for p in spec["passes"]:
        sep.download_model_and_data(p["model"])


def run_pass(p, input_wav, pass_dir, device, progress):
    """Runs model `p["model"]` on `input_wav`; returns ({model stem name: wav}, version, device)."""
    sep = _separator(pass_dir)
    sep.load_model(model_filename=p["model"])
    progress(0.1)
    files = sep.separate(input_wav)
    out = {}
    for f in files:
        path = f if os.path.isabs(f) else os.path.join(pass_dir, f)
        m = STEM_RE.findall(os.path.basename(path))
        if m:
            out[m[0].lower()] = path
    progress(1.0)
    return out, version(), _device()
