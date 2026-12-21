---
id: M083
title: Low-cut ceiling from the channel's own low end; keys stem fallback
stage: S4
status: review
owner: agent-M083
depends: [M081]
branch: task/M083
model: sonnet
---

## Goal
After M078, vocal low cuts hit the 200 Hz cap on Show/Holy because the separated reference vocals have almost
nothing below 250-315 Hz (a separation artefact, not the engineer's choice). Never advise a low cut above the
channel's own low corner plus a margin, and discount the reference's sub-250 Hz band by the stem's low-band
reliability (vocals/backing stems from the karaoke pass). The snare low cut moved to its 120 Hz cap for the same
reason; apply the same rule. Also (M079): keys roles map to the OtherRest stem, which can be unreliable (FOH I Know
confidence 0.17), so 28/29 lose their comparison; fall back to the Piano stem (or the better-confidence of the two). Also (M081): in Holy, M082's tom matching picks a
10-hit 61 Hz cluster over the 111-hit 76 Hz one for the floor tom; weight the assignment by cluster hit share so a
sparse cluster cannot take a tom from a dominant one (crates/mix-setup/src/drums.rs `match_toms`).

## Acceptance criteria
- Unit tests; the fixture EQ test (apps/wing-mixd/tests/fixture_setup_eq.rs, WINGMIX_SETUP_RUNS) shows no vocal
  low cut at the 200 Hz cap unless the channel itself has content to remove there; keys channels get a comparison on
  all six runs. Milestone doc updated; `make check` green.

## Log
- 2026-12-21 coordinator: created from the M078/M079 reports.
- 2026-12-21 agent-M083: implemented, ready for review.
  Changed: crates/mix-engine/src/setup/channel.rs (`low_band_trust`, `LOW_CUT_MARGIN`: vocal/snare low cut capped at
  own low corner x 1.12, confidence x 0.85), setup/mod.rs (`match_stem`: keys fall back to the Piano stem when
  other/rest is below the floor/absent, factor 0.8, note), setup/toms.rs + crates/mix-setup/src/drums.rs
  (`match_toms_weighted`, hit-share credit 6 st), tests (setup/tests.rs x3, drums.rs x1), apps/wing-mixd/tests/
  fixture_setup_eq.rs (prints evidence/keys/toms; fails on a vocal/snare cut at its cap with no own content, or an
  uncompared keys channel), docs/setup-feedback.md, docs/milestones/setup-feedback.md (M083 section, numbers).
  Test: WINGMIX_SETUP_RUNS=<dir of <run>.meas.json + <run>.profile.json built from the M081 per-song measurements and
  profiles> cargo test --release -p wing-mixd --test fixture_setup_eq; WINGMIX_SETUP_SHOW=<M081 data4> ... fixture_setup_show.
