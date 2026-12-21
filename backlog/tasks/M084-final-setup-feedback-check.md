---
id: M084
title: Final end-to-end real-song check of setup feedback (show mode, fresh cascade)
stage: S4
status: todo
owner: -
depends: [M083]
branch: -
model: sonnet
---

## Goal
After M078-M083, re-run the whole path end to end on the fixtures with a fresh fine cascade (M080 changed the cache
key): the three records and the three FOH sections as references, show mode (M081) via `wing-mix-cli setup-report A B
C --multitrack a --multitrack b --multitrack c`, plus the per-song reports. Check each M076 objection is cleared (no
opposing vocal EQ pairs, kick low cut >= 30 Hz, no low cut pinned at its cap without own content, roles: 28/29 keys,
33 guitar, one lead; consistent show directions; per-tom matching; cascade < 0.7x realtime). Run `make check-full`.
Write a short "Final check (M084)" section in docs/milestones/setup-feedback.md listing each objection with
cleared / still open and the number behind it.

## Acceptance criteria
- Section written; `make check-full` green; any regression found gets a failing test + fix or a new backlog task.

## Log
- 2026-12-21 coordinator: created.
