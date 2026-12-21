---
id: M078
title: Regularised EQ fit and slope-based low cut
stage: S4
status: in_progress
owner: agent-M078
depends: [M076]
branch: task/M078
model: opus
---

## Goal
On the real fixtures (M076) the setup EQ fit still (a) pairs opposing moves on vocals (a -12 dB shelf near 1 kHz
with +6 dB bells), (b) keeps proposing a -12 dB bell at 3-4 kHz on every vocal, and (c) answers a 24 dB excess
below 31 Hz on the kick with "low cut at 20 Hz". Regularise the fit in crates/mix-setup/src/eqfit.rs and its use in
crates/mix-engine/src/setup: penalise opposing adjacent moves, cap the band count by comparability/confidence, cap cut
depth by stem confidence, prefer cuts, and derive the low-cut frequency from the excess's slope/corner (not the band
edge) with an instrument-sane range (kick ~30-60 Hz, vocals ~80-200 Hz).

## Acceptance criteria
- Synthetic unit tests for each failure mode; the ignored fixture test (or a new one, skipping without fixtures)
  shows no opposing shelf+bell pairs on any vocal channel and a kick low cut >= 30 Hz on the three references.
- Numbers added to docs/milestones/setup-feedback.md; `make check` green.

## Log
- 2026-12-21 coordinator: created from M076 objections (docs/milestones/setup-feedback.md).
- 2026-12-21 agent-M078: started. Plan: offline harness from M076 measurements + cached reference profiles (no separation), then regularise eqfit (opposition penalty, band budget, cut cap, cut preference) and a slope-based low-cut corner.
