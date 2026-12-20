---
id: M072
title: Fine stem separation cascade (drumsep, lead/backing vocals, guitar, keys)
stage: S4
status: in_progress
owner: agent-M072
depends: []
branch: task/M072
model: opus
---

## Goal
User request (2026-12-20): split reference tracks as finely as possible: kick, snare, toms, hi-hat, cymbals
(drumsep-style), lead vs backing vocals, bass, electric/acoustic guitar, piano/keys, other. Today the sidecar
(`tools/stems`, M023) runs one Demucs pass giving vocals/drums/bass/other (or htdemucs_6s with guitar/piano).

Build a **hierarchical cascade** in the sidecar: mix → 4/6-stem pass (htdemucs_ft or a Roformer model) → second
passes on the child stems: drums → kick/snare/toms/hh/cymbals; vocals → lead/backing (karaoke/BVE model);
other → guitar/piano/keys/other (htdemucs_6s or a dedicated model). Reuse first: evaluate
`audio-separator` (python-audio-separator, MIT; UVR MDX/MDX23C/Roformer/Demucs backends with a model downloader)
for the MDX23C DrumSep (kick/snare/toms/hh/ride/crash), Mel-Roformer karaoke and guitar/piano models, versus
drumsep (inagoy, Demucs-based) and LarsNet. Pick per child the best-SDR model whose weights are reachable by an
automated `--approved` install. Record the choice, the sources, sizes and weight licences in docs/research/stems-fine.md.

## Work
- Sidecar: a `cascade` request (`"model": "fine"`) that runs the passes and returns a stem tree
  `{"stems": {"drums/kick": path, ..., "vocals/lead": path, ...}, "tree": {...}, "models": {...}}`; progress
  across all passes; per-stem `bleed_db` estimate (energy of the stem in bands where its parent's other children
  dominate) so downstream code can weight confidence. Keep protocol v1 requests working; bump PROTOCOL.
- `install.sh --profile fine --approved`: installs the extra package(s) and fetches all cascade weights into
  `<state>/stems/cache`; `--dry-run` lists every URL + size. NEVER download in tests or CI. The actual download
  needs the user's go-ahead (coordinator asks): do everything else with the mock backend.
- mock_backend: a deterministic synthetic cascade (sine/noise stand-ins) so Rust tests cover the tree.
- mix-core: extend `StemKind` (Kick, Snare, Toms, HiHat, Cymbals, LeadVocal, BackingVocal, ElectricGuitar or
  Guitar, AcousticGuitar if a model supports it, Piano, Keys, Other...) with a `parent()` relation; serde stays
  backward compatible with existing cached profiles (old keys still deserialize). `StemTargets` carries the
  tree and per-stem `bleed_db`/confidence.
- mix-stems: client parses the tree, cache keys include the cascade spec + every model version; provider computes
  the same StemProfile statistics per fine stem, section-aware; `StemConfig { depth: Coarse|Fine }`.
- Keep peak memory bounded (segmented passes; children run one at a time) and report elapsed per pass. Target: a
  4-min song on an M1 completes the fine cascade in < 10 min on MPS/CPU (measure once weights are installed).

## Acceptance criteria
- Mock-backend Rust + Python tests cover the cascade tree, partial failure (a child pass fails → coarse stem kept,
  status says which), cache hit/miss on spec change, old-profile deserialization.
- `install.sh --profile fine --dry-run` lists models with sources/sizes; `--check` reports the profile.
- docs/research/stems-fine.md: model comparison + choice + licences. `make check` green.

## Log
- 2026-12-20 agent-M072: started. Plan: StemKind fine variants + parent(); StemTargets gains `fine`, `tree`,
  `quality` (bleed_db/confidence), `failed` (all serde-default, no schema bump); sidecar protocol 2 with a
  `fine` cascade request (coarse stems kept on child failure); mock cascade; Rust client/cache/provider with
  `StemDepth::{Coarse,Fine}`; install.sh `--profile fine`; docs/research/stems-fine.md.
- 2026-12-20 agent-M072: sidecar cascade done (protocol 2): `wingmix_stems/cascades.json` (specs `fine`,
  `fine-demucs`; single source for sidecar, install.sh, Rust), `cascade.py` (executor, grouping, level fix,
  partial failure), `audioops.py`, `separator_backend.py` (audio-separator, untested without weights),
  mock `run_pass`; stdlib tests `tools/stems/tests` (6 pass). Next: pyproject/install.sh, then Rust.
