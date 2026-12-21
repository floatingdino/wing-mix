---
id: M076
title: Evaluate fine stems + setup feedback on the real fixtures
stage: S4
status: in_progress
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
