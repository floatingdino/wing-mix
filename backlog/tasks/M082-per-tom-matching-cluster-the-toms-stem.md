---
id: M082
title: Per-tom matching (cluster the toms stem)
stage: S4
status: todo
owner: -
depends: [M078]
branch: -
model: sonnet
---

## Goal
The DrumSep toms stem mixes every tom, so setup advice compares each tom channel against a median (64-76 Hz).
Cluster the toms stem's hits by pitch (crates/mix-setup drums) into up to 4 toms, order by pitch, and match each tom
channel to the cluster with the nearest rank/pitch; report tuning per tom, with confidence from cluster separation.

## Acceptance criteria
- Synthetic test with 3 toms; on the fixtures each tom channel gets its own reference tom pitch; `make check` green.

## Log
- 2026-12-21 coordinator: created from M076 objections (docs/milestones/setup-feedback.md).
