---
id: M081
title: Cross-song stability of setup advice (trims, damping, drive)
stage: S4
status: todo
owner: -
depends: [M078, M079]
branch: -
model: opus
---

## Goal
M076: trim advice varies ~10 dB between songs, snare ring time 0.42-0.87 s across references (damping advice flips
between songs), and the drive metric is uncalibrated on real material. Make the setup advice stable for a show:
aggregate measurements across the show's songs/references (median with spread), only advise when the direction is
consistent across references (else a note naming the spread), whole-show trims (gain staging from the loudest
section of the show, not per song), and calibrate the drive classifier against the fixture guitars/bass (clean vs
driven by listening-free cues: crest factor, odd/even harmonics) with documented thresholds.

## Acceptance criteria
- Unit tests for aggregation/consistency gating; on the fixtures, trim and damping advice for each channel no longer
  flip direction between the three references; milestone doc updated; `make check` green.

## Log
- 2026-12-21 coordinator: created from M076 objections (docs/milestones/setup-feedback.md).
