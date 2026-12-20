---
id: M074
title: Per-channel setup feedback engine (reference stems vs the user's channels)
stage: S4
status: review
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
- 2026-12-21 agent-M074: done, status review.
  **API.** `mix_engine::setup::report(&SetupInput { reference: Option<&StemTargets>, channels: &[ChannelCapture],
  state: &ConsoleState, remit: Remit }, kb, &SetupConfig) -> SetupReport { depth: None|Coarse|Fine, channels:
  Vec<ChannelAdvice>, fx: Vec<FxAdvice>, notes }`; `capture(channels, fs, source, tempo) -> SetupSummary` for the
  user's audio (`ChannelCapture { strip, name, source, tap: Input|Processed, summary, wet, section }`).
  `AdviceItem { id: "setup:<strip>:<aspect>", kind, title, detail, evidence, confidence, actuation:
  Actuatable { action, phase, needs_confirmation, limited } | Advisory { reason }, section }`;
  `SetupReport::item(id)`, `items()`, `moves(Some(&[ids]))` → `PlannedMove`s (problem = item id) for
  `Controller::queue_setup` (runs first at the next plan through guard/budget/safety/keep; `setup` batches are
  worthwhile within the target and kept unless the mix measurably worsens; suggest mode publishes them).
  Reference side: serialisable summaries in `mix_core::setup` (built by `mix_setup::summary`), computed per kept
  stem (coarse and fine) by the mix-stems provider (`StemConfig.setup`, `mix_stems::setup::stem_setup`, loudest
  90 s + per-section dynamics, bleed-scaled by M072 quality) into `StemTargets.setup`, cached with the profile
  (provider id `+setup1`).
  **Kinds.** drum tuning, drum damping (advisory); trim (input taps, reference-free; clipping on processed taps
  advisory); low cut; EQ (level-matched LTAS diff → eqfit, ≤3 bands + shelves, boosts capped +6 dB, mapped onto
  shelf/nearest band); compressor (on/ratio/threshold, attack; section-aware); gate (drums); drive (advisory);
  reverb (decay, pre-delay, damping, send level from a wet capture, missing reverb → send on); delay (time re-timed
  to the live tempo as a note value, feedback, repeat filter). FX items are per slot (confidence-weighted median
  over the channels sharing it). Reverb None on the reference = no evidence → no advice. Drum tuning suppresses EQ
  around the fundamentals; a compressor item down-weights the channel's EQ items (×0.7).
  **Actuatable vs advisory.** Instrument/amp/patch changes always advisory; console changes are built as generic
  param changes and run through `plan::check_remit` (forbidden → advisory with the reason; conditional →
  actuatable with confirmation keys; envelope clamps kept and reported in `limited`); missing params → advisory;
  no-op changes dropped.
  **Files.** crates/mix-core/src/{setup.rs (new), lib.rs, profile.rs}; crates/mix-setup/src/{summary.rs (new),
  tempo.rs, lib.rs}, Cargo.toml; crates/mix-stems/src/{setup.rs (new), provider.rs, lib.rs}, Cargo.toml,
  tests/mock_sidecar.rs; crates/mix-engine/src/setup/{mod.rs, channel.rs, fx.rs, tests.rs} (new),
  src/plan/mod.rs (check_remit pub(crate)), src/control/{mod.rs, event.rs} (queue_setup, PlanReason::Setup),
  src/lib.rs, Cargo.toml, tests/setup_sim.rs (new), tests/control_sim.rs (queued_setup_item_is_suggested_first);
  docs/setup-feedback.md (new), docs/ARCHITECTURE.md.
  **Test.** `cargo test -p mix-engine --lib setup` (19 fixture-free tests: every kind both directions + match,
  coarse/no-stems/low-confidence, overheads, remit → advisory, ids/moves/JSON); `cargo test -p mix-engine --test
  setup_sim` (mix-sim VOX with low cut off + 10:1 at -40 dB + 4 s HALL → lowcut on, less compression (ratio
  10 → 5, threshold up), decay 4.0 → 1.2 s; applying the moves moves the comp score towards the reference; 1.3 s);
  `cargo test -p mix-stems --test mock_sidecar` (fine cascade carries 14 stem setups). `make check` green locally.
  **Follow-ups.** cut-preferring EQ fit (now a +6 dB boost cap); per-tom clustering of the toms stem; M075:
  retain solo-capture audio in the controller/daemon to build `ChannelCapture`s, GUI dismiss/apply by id; WING
  delay FACTOR ignored; FX DECAY ≈ RT60 uncalibrated; reverb estimator on dense stems often returns None (no
  evidence, by design); mix-stems fine_cascade mock test ~8.7 s in dev (close to the 10 s budget).
