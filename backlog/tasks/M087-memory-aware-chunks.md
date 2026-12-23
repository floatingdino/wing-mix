---
id: M087
title: Size separation chunks by available memory
stage: S4
status: in_progress
owner: agent-M087
depends: [M086]
branch: task/M087
model: opus
---

## Goal
M086 fixed chunks at 120 s (karaoke 240 s): peak 2.9 GB on a 10:44 song, but 14–27 % slower because overlaps are
separated twice. Pick each pass's chunk length from the memory the machine can spare instead: on a machine with
plenty of free memory a song runs in one piece (M080 speed), on a tight one it falls back to grid-aligned chunks.
- Per-model memory model (base + MB per second of audio per pass, measured; root ~1.5 GB + 7.4 MB/s) in
  cascades.json; budget = a fraction of available memory at pass start (stdlib only: sysctl / vm_stat on macOS,
  /proc/meminfo on Linux, a safe fixed default elsewhere), clamped to [floor, whole song]; still grid-aligned.
- Override: request field / env (`WINGMIX_STEMS_MAX_MEMORY_GB`) and an optional daemon setting; report the chosen
  chunk length + budget per pass.
- The memory-derived chunk length must not enter the stem cache key (chunked output equals unchunked).

## Acceptance criteria
- Python tests (budget → chunk length, clamping, override, cache key unchanged); measured on Holy Forever with a
  large budget (one piece) and a small one (≤ 4 GB) — RSS, time, stem difference — in docs/milestones/setup-feedback.md;
  `make check` green.

## Log
- 2026-12-23 coordinator: created at the user's request ("Allow for bigger chunks depending on available memory").
- 2026-12-23 agent-M087: started on task/M087. Plan: per-pass `memory` model in cascades.json, budget from
  sysctl/vm_stat or /proc/meminfo, chunk = clamp((budget − base)/slope, 60 s, song); `chunk`/`memory` dropped from
  the cache key; measure the three models' constants, then Holy Forever at default and 4 GB budgets.
