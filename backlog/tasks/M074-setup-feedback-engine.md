---
id: M074
title: Per-channel setup feedback engine (reference stems vs the user's channels)
stage: S4
status: in_progress
owner: agent-M074
depends: [M072, M073]
branch: task/M074
model: opus
---

## Goal
Give per-channel set-up feedback: for every input/bus the user has (multitrack taps, or per-strip solo captures from
M062), match it to the reference's fine stem(s) via its source role (mix-sources) and compare M073 measurements,
then produce engineer-facing advice:
- drum tuning (e.g. "Kick: ref fundamental 52 Hz (G#1), yours 61 Hz: tune down ~3 semitones or support 52 Hz");
- channel strip: trim (gain staging), low cut, gate threshold/range/release, EQ moves, compressor
  ratio/threshold/attack/release (WING models; dyn model choice), from the measured differences;
- guitar/bass drive ("ref is crunch (0.6), yours clean (0.1): more amp gain; don't fix this with EQ");
- FX: reverb type/decay/pre-delay/HF damping and send level per source; delay time (ms + note value at tempo),
  feedback and filtering, mapped to the WING FX models in the FOH FX slots (remit: FOH FX only).
Each item: evidence (ref vs yours numbers), confidence, whether it is **actuatable** (within remit: strip params, FOH
FX params, sends → can become a planner suggestion and go through the normal closed loop/suggest/autopilot path)
or **advisory** (drum tuning, amp drive, mic choice/placement: needs a human).

## Work
- `mix_engine::setup` (or a new crate): `SetupReport { channels: Vec<ChannelAdvice>, fx: Vec<FxAdvice> }`, stable
  ids so the GUI can dismiss/apply items; scaled by the M070 scrutiny setting.
- Bleed and multi-source channels (overheads contain kick/snare; room mics): compare against the right stem
  combination and lower confidence; never advise from a stem whose bleed/confidence is below threshold.
- Actuatable items feed the planner as optional "setup" moves (the user applies them, or autopilot may with the
  usual remit/safety/budget rules); advisory items never write to the console.
- Section-aware where it matters (verse vs chorus vocal compression) using the existing sectioning.

## Acceptance criteria
- Fixture-free unit tests with synthetic stems/channels for every advice kind (both directions, plus "already
  matches → no advice").
- An e2e-style test on mix-sim with a deliberately mis-set strip (e.g. no low cut + over-compressed vocal + long
  verb) that the report flags with correct direction.
- Docs: docs/setup-feedback.md (what is measured, thresholds, how to read the report). `make check` green.

## Log
- 2026-12-20 agent-M074: started. Plan: serialisable measurement summary types in `mix_core::setup` (built by
  `mix_setup::summary`), reference fine/coarse stem summaries computed by mix-stems' provider and stored in
  `StemTargets.setup` (cached with the profile, keyed like the stems cache), engine module `mix_engine::setup`
  (`SetupInput` → `SetupReport { channels, fx, notes }` with stable item ids; actuatable items remit-checked into
  optional `PlannedMove`s, `Controller::queue_setup`), docs/setup-feedback.md.
