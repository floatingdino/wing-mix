---
id: M087
title: Size separation chunks by available memory
stage: S4
status: done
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
- 2026-12-23 agent-M087: done, status review.
  - Sidecar: new `tools/stems/wingmix_stems/memory.py` (stdlib probe: macOS sysctl hw.memsize + vm_stat free +
    inactive + speculative + purgeable; Linux MemAvailable; 8 GB default; budget = request `max_memory_gb` > env
    `WINGMIX_STEMS_MAX_MEMORY_GB` > 0.6 × available capped at 0.5 × physical). `cascade.py`: `chunk_settings`
    (spec `chunk` updated by the pass's), `memory_model`, `memory_chunk_seconds` (clamp((budget − base)/slope,
    min_s, whole song → one piece)), `pass_chunking`; budget read at the start of each pass; fixed `chunk.seconds`
    still wins. Pass report adds `chunk_s`, `budget_gb`, `available_gb`, `budget_source`, `estimate_gb`.
    `protocol.py` passes `max_memory_gb`; `separator_backend` empties the MPS cache on pass close.
  - cascades.json: spec `chunk` {overlap_s 6, min_s 60, memory_fraction 0.6, total_cap 0.5}; `memory` per pass
    (root 4.7 GB + 14.0 MB/s, drums 3.7 + 6.3, karaoke 4.7 + 4.3 with `chunk.min_s` 240) from measured MPS peak
    footprints + margin; fine-demucs' Demucs passes keep fixed 120 s chunks.
  - Rust (mix-stems): `Request.max_memory_gb`, `StemConfig.max_memory_gb`, `PassReport` fields, `cache_spec`
    (key hashes the spec without `chunk`/`memory`: equals the M080 key again).
  - Measured (docs/milestones/setup-feedback.md "M087"): Holy Forever whole cascade, default budget 57 GB: one piece
    per pass, 298 s, RSS 6.74 GB, footprint 10.2 GB; `max_memory_gb` 4: 16/13/4 chunks, 381 s, RSS 2.67 GB,
    footprint 5.26 GB; stems (b) vs (a): level p50/p90 and bleed Δ 0.00 dB, SNR 68–162 dB. Scratch audio deleted.
  - Docs: setup-feedback.md M087, cascades.json _comment, control-protocol.md (Separation memory), stems-fine.md §6.
  - Tests: tools/stems/tests/test_memory.py (parsing canned vm_stat/meminfo, budget/cap/default, override
    precedence, budget → chunk length, clamping, one-piece fit, report fields, protocol field, spec unchanged +
    stems equal unchunked), test_chunking shipped-cascade test updated; mock_sidecar.rs: max_memory_gb reaches the
    sidecar and the pass reports, cache hit across chunk/memory/budget changes, cache_spec strips them.
    `make check` green (incl. python_unit_tests).
  - Proposed follow-ups: daemon/GUI setting for `max_memory_gb` (env works today); refit memory models with a
    third length (360 s) — the linear fit over-estimates the root at 644 s by ~35 % (13.7 vs 10.2 GB).
- 2026-12-23 coordinator: default budget changed at the user's request to min(16 GB, 0.75 × available) (was 0.6 × available, at most 0.5 × physical); `chunk.max_gb` replaces `total_cap`.
