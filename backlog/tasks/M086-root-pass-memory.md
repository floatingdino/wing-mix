---
id: M086
title: Bound the fine cascade root-pass memory
stage: S4
status: todo
owner: -
depends: []
branch: -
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
