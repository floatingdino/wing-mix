#!/usr/bin/env bash
# Installs the optional Wing Mix stem-separation sidecar into <state-dir>/stems (uv venv + model weights).
#
# Profiles:
#   coarse (default): Demucs 4-stem. ~1 GB (torch + deps) plus weights (htdemucs 84 MB, htdemucs_ft 336 MB,
#                     htdemucs_6s 55 MB or umxhq 143 MB).
#   fine (M072):      hierarchical cascade (drums -> kick/snare/toms/hihat/cymbals, vocals -> lead/backing,
#                     other -> guitar/piano/rest) via python-audio-separator. ~1 GB packages plus ~1.3 GB weights
#                     (cascade `fine`) or ~1.0 GB (`--cascade fine-demucs`); `--dry-run` lists every URL and size.
# Re-running it after a repo update refreshes the sidecar code (the daemon flags `stems.stale`); weights already
# present are not downloaded again.
# It refuses to download without --approved (docs/HUMAN-ACTIONS.md). Nothing is downloaded at runtime otherwise.
#
# usage: install.sh --approved [--state-dir DIR] [--profile coarse|fine] [--model M] [--cascade C]
#        install.sh --dry-run [--profile fine] ...  (print every step, package and weight URL + size; no network)
#        install.sh --check [--state-dir DIR]       (offline: report whether a usable install exists and its profile)
#   --model (coarse): htdemucs|htdemucs_ft|htdemucs_6s|umxhq   --cascade (fine): fine|fine-demucs
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
state_dir="${WINGMIX_STATE_DIR:-}"
profile="coarse"
model="htdemucs"
cascade="fine"
approved=0 dry=0 check=0

while [ $# -gt 0 ]; do
  case "$1" in
    --approved) approved=1 ;;
    --dry-run) dry=1 ;;
    --check) check=1 ;;
    --state-dir) state_dir="$2"; shift ;;
    --profile) profile="$2"; shift ;;
    --model) model="$2"; shift ;;
    --cascade) cascade="$2"; shift ;;
    -h|--help) sed -n '2,17p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done

if [ -z "$state_dir" ]; then
  if [ "$(uname -s)" = Darwin ]; then state_dir="$HOME/Library/Application Support/WingMix"
  else state_dir="${XDG_STATE_HOME:-$HOME/.local/state}/wingmix"; fi
fi
proj="$state_dir/stems"
marker="$proj/installed.json"
cascades="$here/wingmix_stems/cascades.json"

if [ "$check" = 1 ]; then
  if [ -f "$marker" ] && command -v uv >/dev/null 2>&1; then
    cat "$marker"
    python3 -I - "$marker" >&2 <<'PY' || true
import json, sys
m = json.load(open(sys.argv[1]))
p = m.get("profile", "coarse")
what = ("cascade " + m.get("cascade", m.get("model", "?"))) if p == "fine" else ("model " + m.get("model", "?"))
print("stems sidecar installed: profile %s, %s, at %s" % (p, what, m.get("installed_at", "?")))
PY
    exit 0
  fi
  echo "stems sidecar not installed (state dir: $state_dir)" >&2; exit 1
fi

case "$profile" in
  coarse)
    case "$model" in
      htdemucs|htdemucs_ft|htdemucs_6s|umxhq) ;;
      *) echo "unsupported model: $model" >&2; exit 2 ;;
    esac
    extra=(--extra demucs)
    [ "$model" = umxhq ] && extra=(--extra umx)
    fetch="$model"
    ;;
  fine)
    python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1])); sys.exit(0 if sys.argv[2] in d and not sys.argv[2].startswith("_") else 1)' \
      "$cascades" "$cascade" || { echo "unknown cascade: $cascade" >&2; exit 2; }
    extra=(--extra fine)
    fetch="$cascade"
    model="$cascade"
    ;;
  *) echo "unsupported profile: $profile (coarse|fine)" >&2; exit 2 ;;
esac

if [ "$dry" = 1 ]; then
  echo "dry run: nothing is downloaded or written" >&2
  if [ "$profile" = fine ]; then
    python3 -I - "$cascades" "$cascade" <<'PY'
import json, sys
spec = json.load(open(sys.argv[1]))[sys.argv[2]]
print("cascade %s: %s" % (sys.argv[2], spec["description"]))
print("package: %s (plus torch and deps, ~1 GB, via uv)" % spec["package"])
for p in spec["passes"]:
    print("pass %-6s input %-6s model %s -> %s" % (p["id"], p["input"], p["model"], ", ".join(sorted(set(p["outputs"].values())))))
total = 0
for f in spec["files"]:
    total += f["bytes"]
    print("weight %8.1f MB  %s" % (f["bytes"] / 1e6, f["url"]))
print("weights total %.1f MB" % (total / 1e6))
PY
  else
    echo "model $model: weights via demucs/openunmix pretrained download (see docs/research/analysis.md §6)"
  fi
elif [ "$approved" != 1 ]; then
  echo "refusing to run: this downloads ~1 GB of Python packages plus model weights (fine profile: ~1.3 GB more)." >&2
  echo "Re-run with --approved once you have approved it (docs/HUMAN-ACTIONS.md), or --dry-run to list it." >&2
  exit 3
fi

run() { echo "+ $*" >&2; [ "$dry" = 1 ] || "$@"; }

[ "$dry" = 1 ] || command -v uv >/dev/null 2>&1 || { echo "uv not found; install it first (https://docs.astral.sh/uv/)" >&2; exit 4; }

echo "state dir: $state_dir; profile: $profile; model: $model" >&2
run mkdir -p "$proj/cache"
# Copy the project (pyproject + package) next to the venv; the venv lives in $proj/.venv.
run cp "$here/pyproject.toml" "$proj/pyproject.toml"
run rm -rf "$proj/wingmix_stems"
run cp -R "$here/wingmix_stems" "$proj/wingmix_stems"
run find "$proj/wingmix_stems" -name __pycache__ -type d -prune -exec rm -rf {} +

export TORCH_HOME="$proj/cache/torch" XDG_CACHE_HOME="$proj/cache" UV_PYTHON_PREFERENCE=managed
run uv python install 3.12
run uv sync --project "$proj" --python 3.12 "${extra[@]}"
# One-shot weight fetch (the only other network access).
# --no-sync: a plain `uv run` re-syncs without the profile extra and downgrades numpy (fine profile).
run uv run --no-sync --project "$proj" python -m wingmix_stems --fetch-weights "$fetch"

if [ "$dry" != 1 ]; then
  # M085: content hash of the installed package sources; the daemon compares it with the one compiled into it.
  src_hash="$(python3 -I "$here/srchash.py" "$here/wingmix_stems")"
  if [ "$profile" = fine ]; then
    printf '{"profile":"fine","model":"%s","cascade":"%s","installed_at":"%s","sources_hash":"%s"}\n' "$cascade" "$cascade" \
      "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$src_hash" > "$marker"
  else
    printf '{"profile":"coarse","model":"%s","installed_at":"%s","sources_hash":"%s"}\n' "$model" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
      "$src_hash" > "$marker"
  fi
fi
echo "done: $proj" >&2
