---
id: M081
title: Cross-song stability of setup advice (trims, damping, drive)
stage: S4
status: in_progress
owner: agent-M081
depends: [M078, M079]
branch: task/M081
model: opus
---

## Goal
M076: trim advice varies ~10 dB between songs, snare ring time 0.42-0.87 s across references (damping advice flips
between songs), and the drive metric is uncalibrated on real material. Make the setup advice stable for a show:
aggregate measurements across the show's songs/references (median with spread), only advise when the direction is
consistent across references (else a note naming the spread), whole-show trims (gain staging from the loudest
section of the show, not per song), and calibrate the drive classifier against the fixture guitars/bass (clean vs
driven by listening-free cues: crest factor, odd/even harmonics) with documented thresholds. Also decide the lead/backing vocal split over the whole show, not per song (M079: the
I Know lead call flips when the excerpt start moves 4 s; ensemble.rs `classify_show`).

## Acceptance criteria
- Unit tests for aggregation/consistency gating; on the fixtures, trim and damping advice for each channel no longer
  flip direction between the three references; milestone doc updated; `make check` green.

## Log
- 2026-12-21 coordinator: created from M076 objections (docs/milestones/setup-feedback.md).
- 2026-12-21 agent-M081: started. Plan: show-level aggregation in mix-engine (`setup::show`: per-song reports →
  whole-show trims, median + spread with direction gating), whole-show lead/backing (pooled pitch cues), CLI
  multi-reference `setup-report`, daemon `setup_show`, drive calibration on the fixture guitars/bass.
