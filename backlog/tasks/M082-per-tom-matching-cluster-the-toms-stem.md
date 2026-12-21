---
id: M082
title: Per-tom matching (cluster the toms stem)
stage: S4
status: review
owner: sonnet-agent
depends: [M078]
branch: task/M082
model: sonnet
---

## Goal
The DrumSep toms stem mixes every tom, so setup advice compares each tom channel against a median (64-76 Hz).
Cluster the toms stem's hits by pitch (crates/mix-setup drums) into up to 4 toms, order by pitch, and match each tom
channel to the cluster with the nearest rank/pitch; report tuning per tom, with confidence from cluster separation.

## Acceptance criteria
- Synthetic test with 3 toms; on the fixtures each tom channel gets its own reference tom pitch; `make check` green.

## Log
- 2026-12-21 coordinator: created from M076 objections (docs/milestones/setup-feedback.md).
- 2026-12-21 sonnet-agent: implemented.
  - `mix_setup::drums::cluster_toms` (pitch clustering of the loud hits: optimal 1-D k-means over 8 groups in
    semitones, then merging neighbours until each pair is >= 2 st and >= 2 pooled sigma apart, >= 3 hits and 1.5 % per
    cluster; isolated readings dropped; <= 5 clusters), `DrumReport.toms`, `drums::match_toms` (pitch-ordered
    injective assignment, min total semitone distance, max matches). `DrumSummary.toms` (`TomSummary`), summary
    version 2 -> 3 (stored profiles recompute from the stem cache, no separation).
  - Engine: `setup/toms.rs` (reference cluster for a tom channel: drops the cluster at the reference snare's pitch,
    +-100 cents = snare bleed; strongest 4; peers = non-idle tom channels) and a few lines in `channel.rs::drum`.
    Tuning item quotes "#k of n" with the cluster's hits/spread and carries its confidence; extra toms (more toms
    than clusters) get a note, no item; no clusters: stem median as before. Damping unchanged (stem-wide).
  - Real data (cached M076 fine toms stems; numbers only): FOH I Know clusters 67.8 / 122.1 / 137.1 (+180.1 snare
    bleed) for the kit's 67.5 / 120.5 / 136.7 Hz toms; see the milestone / agent report for the per-song table.
  - Tests: drums unit tests (3 toms synthetic, one tom, scatter/strays, cap, `match_toms`), summary test, engine
    `each_tom_is_matched_to_its_cluster`, ignored real-data `tests/toms_stem.rs` (`WINGMIX_TOMS_STEMS`,
    `WINGMIX_TOMS_FOH_IKNOW`; skips without), bench `cluster_toms_600_hits` (1.3 ms).
  - Docs: docs/setup-feedback.md (per-tom paragraph, limits), milestones follow-up #2 marked done.
