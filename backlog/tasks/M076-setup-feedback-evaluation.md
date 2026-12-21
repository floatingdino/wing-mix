---
id: M076
title: Evaluate fine stems + setup feedback on the real fixtures
stage: S4
status: review
owner: agent-M076
depends: [M074]
branch: task/M076
model: opus
---

## Goal
With the fine cascade installed (needs the user's download approval, see docs/HUMAN-ACTIONS.md), separate the three
reference songs in fixtures/mixes and run the setup report against the user's multitrack (fixtures/, 28 channels,
music from ~190 s) and against the FOH recording. Judge plausibility: drum fundamentals in instrument ranges and
consistent across songs for the same kit; lead/backing split sanity; advice directions agree with listening notes
in fixtures/README.md where they exist; cascade time and memory per song. Tune thresholds/confidence from the
results. Write docs/milestones/setup-feedback.md (numbers only; never commit audio, stems or copyrighted
material). If weights are not installed, set `blocked` with the exact install command.

## Acceptance criteria
- Report per song in the milestone doc; threshold changes committed with tests; `make check-full` green.

## Log
- 2026-12-21 coordinator: blocked on the user approving the fine-cascade download (~1.34 GB weights + ~1 GB packages): `tools/stems/install.sh --profile fine --approved`.
- 2026-12-21 agent-M076: fine cascade installed (profile fine); started evaluation on task/M076.
- 2026-12-21 agent-M076: done, ready for review. Results: docs/milestones/setup-feedback.md (cascade 1.03-1.14x
  realtime on MPS, karaoke pass 53-73 %; sidecar peak 2.1-6.2 GB; same kit within 0.4 semitone across songs).
  Fixes (each with a regression test): time-resolved stem bleed (toms / backing / piano / cymbals no longer
  confidence 0), drum peak prominence (kick ripple at the range edge), snare early body window + loud-hit pitch
  (p98 - 12 dB) + snare-on-tom note (the toms ring in the snare mic), idle inputs (< -40 dBFS: note, no
  comparison), silent strips -60 dBFS, trim-up headroom 12 dB, retune limit 6 semitones, EQ boost cap +6 dB
  with peaks clamped and stacked bells merged, EQ comparability gate (> 12 dB RMS), drive only for guitar/bass,
  no space advice for kick/bass, CLI no longer clones the multitrack (3.5 -> 2.2 GB) and gains --measurements.
  Whole-song kit regression on the local fixtures: crates/mix-setup/tests/fixture_kit.rs (ignored, check-full).
  Files: crates/mix-stems/src/provider.rs, crates/mix-setup/src/{drums,eqfit}.rs, crates/mix-engine/src/setup/
  {mod,channel,tests}.rs, apps/wing-mixd/src/setup.rs, apps/wing-mix-cli/src/setup_cmd.rs, mix-core
  (SETUP_SUMMARY_VERSION 2), docs/setup-feedback.md, docs/research/stems-fine.md, docs/milestones/setup-feedback.md.
  Test: `make check`, `make check-full`; real run: see "How to run" in the milestone doc.
  Follow-ups proposed: karaoke pass speed-up; per-tom matching (cluster the toms stem); regularised vocal EQ fit;
  low cut for a large sub excess; keys / backing-vocal classification; drive calibration; per-show trims.
  Checks: `make check` green (3:54). `make check-full`: fmt + clippy green; the release `--include-ignored` run is
  green except mix-llm `real_cli_smoke` (real `claude` CLI call, exits 1 in the agent sandbox; mix-llm untouched),
  re-run with `--no-fail-fast --skip real_cli_smoke`: all green (28:45, the real-time e2e included).
