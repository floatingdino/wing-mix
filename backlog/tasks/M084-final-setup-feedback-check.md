---
id: M084
title: Final end-to-end real-song check of setup feedback (show mode, fresh cascade)
stage: S4
status: review
owner: agent
depends: [M083]
branch: task/M084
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
- 2026-12-21 M084 agent: fresh fine cascade (scratch state dir with the repo's current sidecar code, caches and outputs
  under the session scratchpad), six per-song runs + show reports for the records and the FOH sections, harness tests
  pointed at the outputs, `make check-full` green (715 tests, 0 failed; `real_cli_smoke` passes). "Final check (M084)"
  written in docs/milestones/setup-feedback.md. Cascade 0.40-0.45x realtime (287.9 s for the 10:44 record).
  Regression found and fixed: the show's low cut took the median song's item ranked by excess, so VOX 3 got 200 Hz
  (own corner 99 Hz in I Know) and VOX 1 200 Hz; now the lowest of the songs' cuts (`vote` in
  crates/mix-engine/src/setup/show.rs, test `show_low_cut_stays_under_every_songs_ceiling`, docs/setup-feedback.md
  show table). Files: crates/mix-engine/src/setup/{show.rs,tests.rs}, docs/setup-feedback.md,
  docs/milestones/setup-feedback.md, this file.
  Note: the user's installed sidecar (~/Library/Application Support/WingMix/stems) predates M080 (cascades.json
  without `params`); re-run `tools/stems/install.sh --profile fine` (download-free for weights already cached) to get
  the 0.4x speed in the daemon.
  Proposed follow-ups: (1) root-pass memory (peak RSS unchanged, ~7.6 GB for 10:44); (2) records' Show/Holy ch 33 and
  Show's guitar: Show has no drums/acoustic and ch 33 is idle there (no new advice possible); (3) the daemon's installed
  sidecar refresh check (warn when installed wingmix_stems differs from the repo's).
