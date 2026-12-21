---
id: M086
title: Bound the fine cascade root-pass memory
stage: S4
status: in_progress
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
