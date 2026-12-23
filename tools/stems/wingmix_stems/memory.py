"""How much memory a separation pass may use (M087). Stdlib only.

``available()`` probes the machine: macOS via ``sysctl -n hw.memsize`` (total) and ``vm_stat`` (free + inactive +
speculative + purgeable pages × page size: macOS keeps "free" low on purpose and reclaims inactive, speculative and
purgeable pages on demand, so "free" alone can be a small fraction of what a process can get); Linux via
``/proc/meminfo`` (``MemAvailable``, ``MemTotal``); anything else, or a failed probe, gives ``None``.

``budget()`` turns that into the memory a pass may plan for: a request's ``max_memory_gb``, else the env
``WINGMIX_STEMS_MAX_MEMORY_GB``, else ``fraction`` × available, never above ``total_cap`` × physical memory; without a
probe a conservative ``DEFAULT_AVAILABLE_GB``.
"""

import os
import re
import subprocess
import sys

GB = 1e9
ENV = "WINGMIX_STEMS_MAX_MEMORY_GB"
FRACTION = 0.6  # of the available memory
TOTAL_CAP = 0.5  # of physical memory, whatever is available
DEFAULT_AVAILABLE_GB = 8.0  # unknown platform / failed probe: assume a small machine (also its total)

_VM_PAGE = re.compile(r"page size of (\d+) bytes")
_VM_LINE = re.compile(r'^"?([^":]+)"?:\s+(\d+)\.?\s*$')


def parse_vm_stat(text):
    """Reclaimable bytes from macOS ``vm_stat`` output: (free + inactive + speculative + purgeable) × page size, or
    None if the text has no page size or no free count."""
    m = _VM_PAGE.search(text)
    if not m:
        return None
    page = int(m.group(1))
    pages = {}
    for line in text.splitlines():
        lm = _VM_LINE.match(line.strip())
        if lm:
            pages[lm.group(1).strip().lower()] = int(lm.group(2))
    if "pages free" not in pages:
        return None
    keys = ("pages free", "pages inactive", "pages speculative", "pages purgeable")
    return sum(pages.get(k, 0) for k in keys) * page


def parse_meminfo(text):
    """(available, total) bytes from Linux ``/proc/meminfo`` (``MemAvailable``, ``MemTotal``; kB); None for a value
    the text lacks."""
    vals = {}
    for line in text.splitlines():
        parts = line.split()
        if len(parts) >= 2 and parts[0].endswith(":") and parts[1].isdigit():
            unit = parts[2].lower() if len(parts) > 2 else ""
            vals[parts[0][:-1]] = int(parts[1]) * (1024 if unit == "kb" else 1)
    return vals.get("MemAvailable"), vals.get("MemTotal")


def _run(args):
    return subprocess.run(args, capture_output=True, text=True, timeout=5, check=True).stdout


def available():
    """(available, total) bytes of this machine, each None when unknown."""
    try:
        if sys.platform == "darwin":
            total = int(_run(["sysctl", "-n", "hw.memsize"]).strip())
            return parse_vm_stat(_run(["vm_stat"])), total
        if sys.platform.startswith("linux"):
            with open("/proc/meminfo") as f:
                return parse_meminfo(f.read())
    except Exception:  # noqa: BLE001 - a failed probe means "unknown"
        pass
    return None, None


def _positive(v):
    try:
        v = float(v)
    except (TypeError, ValueError):
        return None
    return v if v > 0 else None


def budget(request_gb=None, env=None, probe=available, fraction=FRACTION, total_cap=TOTAL_CAP):
    """The memory budget for one pass: ``{"budget_gb", "available_gb", "total_gb", "source"}``.

    ``source`` is ``request`` (the request's ``max_memory_gb``), ``env`` (``WINGMIX_STEMS_MAX_MEMORY_GB``),
    ``available`` (``fraction`` × the probed available memory, at most ``total_cap`` × physical memory) or ``default``
    (nothing probed: ``fraction`` × ``DEFAULT_AVAILABLE_GB``). An override is used as is (not capped): the user knows
    their machine. ``available_gb`` / ``total_gb`` are reported (None when unknown) whatever the source.
    """
    env = os.environ if env is None else env
    avail, total = probe()
    avail_gb = avail / GB if avail else None
    total_gb = total / GB if total else None
    out = {"available_gb": _round(avail_gb), "total_gb": _round(total_gb)}
    for src, v in (("request", request_gb), ("env", env.get(ENV))):
        v = _positive(v)
        if v is not None:
            return dict(out, budget_gb=v, source=src)
    if avail_gb is None:
        a = DEFAULT_AVAILABLE_GB
        b = min(fraction * a, total_cap * (total_gb or a))
        return dict(out, budget_gb=_round(b), source="default")
    b = fraction * avail_gb
    if total_gb:
        b = min(b, total_cap * total_gb)
    return dict(out, budget_gb=_round(b), source="available")


def _round(v):
    return None if v is None else round(v, 2)
