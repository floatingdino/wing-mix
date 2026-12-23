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


def mdxc_params(params):
    """Separator `mdxc_params` from a pass's optional ``params`` (M080): ``overlap`` (prediction windows per chunk),
    ``segment_size`` (model frames per chunk; replaces the model's own `dim_t`, so a smaller value means shorter
    chunks), ``batch_size``. Anything left out keeps the model's yaml value."""
    params = params or {}
    seg = params.get("segment_size")
    return {
        "segment_size": int(seg) if seg else 256,
        "override_model_segment_size": bool(seg),
        "batch_size": params.get("batch_size"),
        "overlap": params.get("overlap"),
        "pitch_shift": 0,
    }


def _separator(out_dir, params=None):
    import logging

    from audio_separator.separator import Separator

    extra = {}
    if (params or {}).get("precision") == "autocast":
        extra["use_autocast"] = True
    elif (params or {}).get("precision") == "fp16":
        extra["use_native_fp16"] = True
    return Separator(
        log_level=logging.WARNING,
        model_file_dir=model_dir(),
        output_dir=out_dir,
        output_format="WAV",
        use_soundfile=True,  # float WAVs (input is float), no 16-bit clipping
        normalization_threshold=1.0,  # input is pre-scaled to a 0.5 peak, so this never rescales a stem
        amplification_threshold=0.0,
        sample_rate=44100,
        mdxc_params=mdxc_params(params),
        **extra,
    )


def fetch_weights(cascade_name):
    """Downloads every model of a cascade (one-shot, install.sh --approved only)."""
    from .cascade import resolve_spec

    spec = resolve_spec(cascade_name)
    os.makedirs(model_dir(), exist_ok=True)
    sep = _separator(model_dir())
    for p in spec["passes"]:
        sep.download_model_and_data(p["model"])


def model_grid(m, sr):
    """(step, window) frames at ``sr`` of an audio-separator MDXC model's overlap-add, mirroring
    `MDXCSeparator.demix` of audio-separator 0.49.1: windows of `chunk_size` frames every `chunk_size // overlap`;
    Roformers from frame 0 with the last window aligned to the end, MDX23C on a grid padded by `chunk_size - step`
    at the front (the same grid modulo `step`). None for other architectures (Demucs, VR) or unexpected configs."""
    try:
        cfg = m.model_data_cfgdict
        dim_t = m.segment_size if m.override_model_segment_size else cfg.inference.dim_t
        if getattr(m, "is_roformer", False):
            hop = getattr(cfg.model, "stft_hop_length", None) or cfg.audio.hop_length
        else:
            hop = cfg.audio.hop_length
        window = int(hop) * (int(dim_t) - 1)
        step = window // int(m.overlap)
        if getattr(m, "pitch_shift", 0) or step <= 0 or window % step:
            return None
        model_sr = int(getattr(m, "sample_rate", None) or sr)
    except Exception:  # noqa: BLE001 - not an MDXC model
        return None
    if model_sr != sr:  # the separator resamples; the grid is then only approximately aligned
        step, window = round(step * sr / model_sr), round(window * sr / model_sr)
    return step, window


class _Session:
    """One loaded model for every chunk of a pass (M086): `run` separates one file into `out_dir`."""

    def __init__(self, p):
        self.sep = None
        self.p = p

    def _load(self, out_dir):
        if self.sep is None:
            self.sep = _separator(out_dir, self.p.get("params"))
            self.sep.load_model(model_filename=self.p["model"])

    def grid(self, sr):
        """(step, window) in frames at ``sr`` of the loaded model's overlap-add, or None (not an MDXC model)."""
        self._load(None)
        return model_grid(self.sep.model_instance, sr)

    def run(self, input_wav, out_dir, progress):
        self._load(out_dir)
        # as audio-separator's own file chunking does: point the separator and the loaded model at the new dir
        self.sep.output_dir = out_dir
        self.sep.model_instance.output_dir = out_dir
        progress(0.1)
        files = self.sep.separate(input_wav)
        out = {}
        for f in files:
            path = f if os.path.isabs(f) else os.path.join(out_dir, f)
            m = STEM_RE.findall(os.path.basename(path))
            if m:
                out[m[0].lower()] = path
        progress(1.0)
        return out, version(), _device()

    def close(self):
        self.sep = None
        import gc

        gc.collect()
        try:  # hand the MPS allocator's cached blocks back, so the next pass's memory probe sees them (M087)
            import torch

            if torch.backends.mps.is_available():
                torch.mps.empty_cache()
        except Exception:  # noqa: BLE001
            pass


def open_pass(p, device):
    """A session that keeps `p["model"]` loaded across the chunks of one pass (see cascade._Runner)."""
    return _Session(p)


def run_pass(p, input_wav, pass_dir, device, progress):
    """Runs model `p["model"]` on `input_wav`; returns ({model stem name: wav}, version, device)."""
    s = _Session(p)
    try:
        return s.run(input_wav, pass_dir, progress)
    finally:
        s.close()
