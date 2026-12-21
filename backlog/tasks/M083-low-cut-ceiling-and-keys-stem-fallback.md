---
id: M083
title: Low-cut ceiling from the channel's own low end; keys stem fallback
stage: S4
status: todo
owner: -
depends: [M081]
branch: -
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
