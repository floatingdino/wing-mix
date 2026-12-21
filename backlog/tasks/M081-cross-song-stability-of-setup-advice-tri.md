---
id: M081
title: Cross-song stability of setup advice (trims, damping, drive)
stage: S4
status: review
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
- 2026-12-21 agent-M081: done, merged main (M082) in. Ready for review.
  Changed: crates/mix-engine/src/setup/show.rs (new: `show_report`, ShowReport/AspectSpread/Verdict; trims from the
  loudest song, tuning/damping/drive from the songs' medians with direction gating, other items by vote; toms use
  each song's matched M082 cluster), setup/channel.rs (pub(super) helpers, `trim_rec`, drive needs single-line
  readings), setup/mod.rs (ChannelCapture.descriptor, re-exports), setup/tests.rs (8 show tests + crest-only drive);
  crates/mix-sources (PitchStats::pool, `resolve_show_vocal_roles`, `Identifier::classify_shows`);
  crates/mix-setup/src/drive.rs (calibrated score: single-line slope + crest, bass slope only; documented thresholds),
  lib.rs/summary.rs; crates/mix-core/src/setup.rs (DriveSummary.line, SETUP_SUMMARY_VERSION 4); apps/wing-mixd
  (setup.rs offline show + `show_roles`/`assemble_show`/`show_json`/`show_markdown`; daemon `setup_show`,
  `setup_apply` `show`; protocol.rs; tests setup_sim.rs show flow, new fixture_setup_show.rs); apps/wing-mix-cli
  setup_cmd.rs (several references + repeated --multitrack); docs/setup-feedback.md (show-level advice, drive
  calibration), docs/control-protocol.md (setup_show, CLI), docs/milestones/setup-feedback.md (M081 section).
  Test: `make check` (green, ~4.5 min); fixture: `WINGMIX_SETUP_SHOW=<dir with ref/foh .meas.json + per-song profiles>
  cargo test --release -p wing-mixd --test fixture_setup_show -- --nocapture` (passes: no direction differs between
  any 2-/3-song subset; VOX 2 lead in every song, 0.67–0.69 over the show vs 0.40 in Holy alone).
  Proposed follow-ups: show report in the WingMix GUI (SetupView); M082 matching picks a 10-hit 61 Hz cluster over
  the 111-hit 76 Hz one for the floor tom in Holy; drive vs chord-bed reference guitars is never compared.

