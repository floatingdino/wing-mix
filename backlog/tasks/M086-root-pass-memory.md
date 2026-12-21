---
id: M086
title: Bound the fine cascade root-pass memory
stage: S4
status: review
owner: agent-M086
depends: []
branch: task/M086
model: sonnet
---

## Goal
The BS-Roformer-SW root pass sets the sidecar's peak RSS (~1.5 GB + 7.4 MB per second of audio; 7.6 GB for a
10:44 song). Process long references in chunks (e.g. 60-90 s with overlap-add crossfades) so peak memory is bounded
(< 4 GB) independent of length, without changing stems by more than the M080 tolerances (levels within 0.5 dB, bleed
within 1 dB). Measure on the three fixtures/mixes songs; outputs outside the repo; no downloads.

## Acceptance criteria
- Before/after RSS and stem-difference table in docs/milestones/setup-feedback.md; Python tests; `make check` green.

## Log
- 2026-12-21 coordinator: created from M080/M084 (milestone follow-up 1).
- 2026-12-22 agent: audio-separator 0.49.1 has `chunk_duration` but it splits with pydub and concatenates without
  overlap or crossfade (clicks/edge artefacts at every boundary, int PCM via pydub), so not used. Implemented own
  chunking in cascade.py (`chunk` in the spec, plan_chunks, raised-cosine crossfade, stems streamed to disk, gain and
  groups applied block-wise; separator_backend keeps the model loaded across chunks via `open_pass`). Tests in
  tools/stems/tests/test_chunking.py. Next: before/after RSS and stem-difference measurements.
- 2026-12-22 agent: unaligned 90 s / 6 s chunks bounded memory (2.2 GB) but changed stems by 9-27 dB SNR (the model's
  windows move; I Know piano p50 +0.57 dB, over tolerance). Final version aligns chunks to the model's overlap-add grid
  (`separator_backend.model_grid`, read from the loaded audio-separator model) with a 3-step overlap whose middle step
  is crossfaded: chunked stems equal unchunked ones to float rounding.
- 2026-12-22 agent: **review.** Results (docs/milestones/setup-feedback.md "M086"): root-pass peak RSS 3.79 / 5.54 /
  6.80 GB -> 2.56 / 2.43 / 2.35 GB (I Know / Show / Holy), whole cascade on Holy Forever 7.57 -> 2.87 GB; wall time
  +14-27 % (overlaps separated twice); every stem 0.00 dB level / bleed change, SNR 133-170 dB vs unchunked (karaoke
  fp16 71-73 dB).
  Files: tools/stems/wingmix_stems/{cascade.py (ChunkPlan, chunk_plan, plan_chunks, streamed _run_one),
  separator_backend.py (open_pass session keeps the model loaded, model_grid), audioops.py + wavio.py (info,
  range reads, streaming writer, crossfade), cascades.json (`chunk` 120 s / 6 s, karaoke pass 240 s)},
  tools/stems/tests/test_chunking.py (plans, aligned plans, identity reassembly exact, crossfade blend, toy
  overlap-add model reproduced exactly on its grid for Roformer and MDX23C schedules and not off it, short inputs
  byte-identical, mock fine cascade chunked), crates/mix-stems (PassReport.chunks; mock test asserts chunks == 1),
  docs/milestones/setup-feedback.md.
  Test: `make check` (runs the Python tests via mix-stems `python_unit_tests`), or `cd tools/stems && python3 -m
  unittest discover -s tests` (also passes under the fine venv's numpy path). Results: make check green.
  Notes: the cascade spec changed, so cached fine stems are recomputed once; the user's installed sidecar must be
  reinstalled (`install.sh --profile fine`) to get chunking (M085's stale-sidecar warning will say so).
  Proposed follow-ups: chunk length could be raised (e.g. 180 s) if the 14-27 % time cost matters more than ~0.5 GB.
