---
id: M078
title: Regularised EQ fit and slope-based low cut
stage: S4
status: review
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
- 2026-12-21 agent-M078: done, review. Changes:
  - crates/mix-setup/src/eqfit.rs: `EqFitOptions` gains `max_bands`, `low_shelf_max_hz` / `high_shelf_min_hz`,
    `opposition_weight`, `overshoot_weight`, `gain_weight` / `boost_weight`, `smooth_oct` (defaults = the old plain
    fit); the objective adds the penalties, errors are reported against the raw target. New `opposing_overlap_db`,
    `spread_db`. Unit tests: no_opposing_shelf_and_bell (plain fit cancels > 3 dB, regularised ≤ 2 dB),
    band_budget_caps_the_count, prefers_a_cut_to_an_equivalent_boost (plain boosts, regularised cuts),
    stacked_bands_stay_within_the_limit, ripple_is_smoothed_away. Bench `eq_fit_regularised` (31 ms vs 55 ms plain).
  - crates/mix-engine/src/setup/channel.rs: tone() fits with trust-scaled budget (`eq_max_bands`, `eq_max_cut_db`)
    and the regularisation; low cut corner from the excess (`low_cut_corner`) in the role's range
    (`low_cut_range`). Tests in setup/tests.rs: kick_low_cut_follows_the_excess, low_cut_corner_from_the_excess_slope,
    vocal_eq_items_do_not_fight_each_other.
  - crates/mix-engine/tests/setup_sim.rs: comp_score saturates at 1 after one compressor step; the test now checks
    level spread / LRA (it passed before only because the low cut over-cut at 250 Hz vs the scene's 100 Hz).
  - apps/wing-mixd/tests/fixture_setup_eq.rs (+ mix-setup dev-dep): rebuilds the report from saved measurements +
    cached reference profiles (`WINGMIX_SETUP_RUNS` or `<fixtures>/setup-runs`, skips without), prints a SUMMARY
    per run, asserts no opposing shelf+bell pair on vocals and kick low cut ≥ 30 Hz on the records. Passes on the
    six M076 runs (before: 39 opposing pairs, kick 20 / 24 Hz; after: 0, kick 32 / 40 Hz).
  - docs/milestones/setup-feedback.md (M078 section, numbers), docs/setup-feedback.md (low cut / EQ rows, limits).
  - Test: `make check`; real data: `WINGMIX_SETUP_RUNS=<dir> cargo test -p wing-mixd --test fixture_setup_eq -- --nocapture`.
  - Proposed follow-ups: vocal low cut reaches the 200 Hz cap against thin (separated) reference vocals; a
    "never above your own low corner" limit or a per-voice range may be wanted. Snare low cut now 113–120 Hz (cap).
