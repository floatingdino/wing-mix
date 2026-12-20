---
id: M073
title: Per-instrument setup analysis (drum tuning, strip inference, drive, reverb/delay)
stage: S4
status: review
owner: agent-M073
depends: []
branch: task/M073
model: opus
---

## Goal
Measure, from one isolated source (a fine reference stem, a multitrack channel or a solo capture), the quantities an
engineer would use to set a channel up, so M074 can compare the user's channels to the reference stems. New
module(s) in mix-analysis (or a new crate `mix-setup` if it is large), offline, pure Rust, each with a test on
synthetic signals with known ground truth (render through wing-blocks/wing-dsp where possible) and a bench.

## Measurements
- **Drum tuning**: per-hit onset segmentation; kick/tom fundamental (and pitch glide), snare fundamental and
  ring (head modes / dominant resonance and its decay time), batter "click" band energy, hit-to-hit consistency;
  tom-to-tom interval (semitones). Report Hz + note name + cents.
- **Tone / EQ inference**: long-term spectrum (ERB/1/3-oct) relative to the instrument's knowledge-base prior and
  to another source; express the difference as a small set of parametric EQ moves (low cut, shelves, ≤ 4 peaks
  with freq/gain/Q) fitted to the difference curve (reuse the planner's EQ fitting if it exists).
- **Dynamics**: crest factor, short-term loudness range, attack/sustain envelope (transient-to-body ratio), inferred
  compression amount (gain-reduction proxy from the level-dependence of crest), gate/expander evidence (noise floor
  between hits, tail truncation time).
- **Gain staging**: peak, true peak, RMS, headroom at the input, noise floor; recommended trim for a target
  peak/average at the WING preamp (input-referred, -18 dBFS average / -6 peak default, configurable).
- **Drive / distortion** (guitars, bass, vocals): harmonic-distortion estimate (spectral flatness, odd/even
  harmonic ratio on sustained notes, crest compression, high-frequency extension), classified clean / edge-of-
  breakup / crunch / high-gain with a continuous score.
- **Space**: reverb decay (RT60 from the late tail after isolated onsets, EDC/Schroeder; frequency-dependent in
  octave bands), pre-delay, direct-to-reverb ratio (wet amount), stereo width of the tail; delay/echo detection from
  envelope autocorrelation/cepstrum: time in ms, nearest note value at the song tempo (detect tempo), feedback
  (echo decay per repeat), filtering of the repeats.
- Every measurement carries a confidence (signal length, number of hits/notes used, bleed estimate from M072).

## Acceptance criteria
- Ground-truth tests: synthetic kick/tom at known pitch within ±3%; known EQ curve recovered within ±1.5 dB; known
  compressor (wing-blocks) ranked correctly vs uncompressed; RT60 of a synthetic exponential tail ±15%; delay time
  ±2 ms and feedback ±0.1; clean vs clipped (tanh) guitar classified correctly.
- Benches for the heavier ones. Module docs. `make check` green.

## Log
- 2026-12-20 agent-M073: started. Plan: new crate `crates/mix-setup` (pure Rust; deps mix-core-free: realfft only;
  wing-blocks/wing-dsp dev-deps for ground truth). No reusable EQ-curve fit exists in mix-engine (the planner
  generates candidate moves, and mix-analysis cannot depend on mix-engine), so a small greedy+coordinate-descent
  RBJ fit lives in mix-setup. API takes plain buffers + sample rate + own `Instrument` enum (`Instrument::from_role`).
- 2026-12-20 agent-M073: done, status review.
  Files: new crate `crates/mix-setup` (src/{lib,util,onsets,notes,drums,tone,eqfit,gain,dynamics,drive,space,tempo,
  synth}.rs, tests/wing_ground_truth.rs, benches/setup.rs); workspace Cargo.toml (member + dev opt-level 2).
  Deps: realfft only; wing-blocks + criterion are dev-deps. No mix-core/mix-stems dependency (M072 untouched).
  API: `mix_setup::analyse(channels: &[&[f32]], fs, Instrument, &SetupOptions) -> SetupReport` (gain, dynamics,
  tone, drum?, drive?, reverb?, delay?, tempo?), `Instrument::from_role(&str)`; every measurement is also callable
  alone (`onsets::detect`, `drums::analyse`/`tom_intervals`, `tone::{ltas_db, compare, prior}`, `eqfit::fit`,
  `gain::analyse`, `dynamics::{compression, gate_evidence}`, `drive::analyse`, `space::{reverb, delay,
  remove_delay}`, `tempo::{estimate, note_value}`, `notes::note_of`). `SetupOptions { tempo_bpm, bleed_db (M072
  bleed → confidence), gain_target (-18 avg / -6 peak), tone_target }`. Every report carries `confidence` 0..1.
  Accuracy vs acceptance (synthetic ground truth, all in `make check`):
  - kick 48/62 Hz, toms 98/147/220 Hz: 0.06-0.19 % error (target ±3 %); snare 190 Hz + ring T60 within 20 %;
    kick glide detected (> 100 c), flat kick < 60 c.
  - WING channel STD EQ (low shelf, 4 PEQ, high shelf) rendered through wing-blocks, recovered from LTAS: worst
    0.99 dB over 30 Hz-16 kHz (target ±1.5); WING low cut 120 Hz/24 dB: worst 0.23 dB, fitted LowCut 119 Hz.
  - WING COMP (thr -30, att 10 ms, rel 120 ms) on snare hits spanning 24 dB: dry score 0.00, ratio 3 → 1.0
    (gr proxy 8.4 dB), ratio 8 → gr proxy 11.7 dB (ranked correctly).
  - RT60 0.6/1.2/2.0 s: 0.600/1.198/1.997 s (target ±15 %); octave bands within 20 %; pre-delay 30 ms → 30 ms;
    D/R 3 dB → 3.06-3.08 dB; decorrelated tail correlation < 0.3; frequency-dependent decay resolved.
  - Delay 375/250/600 ms: exact to < 0.1 ms (target ±2 ms); feedback 0.5/0.3/0.7 → 0.486/0.299/0.663 (target
    ±0.1); first-repeat level within 0.5 dB; LP'd repeats read < -6 dB HF; no false delay on dry tracks; 1/8D at 120.
  - Drive: clean pluck riff → Clean (0.04); tanh g=2 0.14, g=6 0.34 (edge), g=30 0.90 (HighGain), monotonic.
    Delay is removed (`space::remove_delay`) before drive analysis: echoes otherwise read as drive.
  - Gate: hard-gated toms detected (truncation 150 ms ± 20), natural decays not; floor -70 dBFS within 4 dB.
  - Tempo 96/120/140 BPM within 1.5 %; true peak of an fs/4 45° sine within 0.2 dB.
  Benches (release, 10 s at 48 kHz): drums 16 ms, EQ fit 43 ms, LTAS 1.7 ms, drive 16 ms, reverb (stereo) 24 ms,
  delay 36 ms, full `analyse` on a guitar 113 ms.
  How to test: `cargo test -p mix-setup` (33 tests, < 1 s in dev after build), `cargo bench -p mix-setup --bench
  setup`, `make check` (green, 3:44 incl. build).
  Proposed follow-ups: (1) M074: build tone targets from reference stems (`tone::ltas_db` of the stem) instead of
  the coarse `tone::prior`; feed M072 bleed estimates into `SetupOptions::bleed_db`. (2) Drive thresholds are
  calibrated on tanh-driven additive plucks; validate/recalibrate on real DI vs amp stems (and polyphonic chords,
  where harmonic slope is weaker). (3) Compression proxy needs velocity variation; a constant-velocity performance
  reads as uncompressed (confidence scales with the level spread). (4) The EQ fit can trade a broadband gain for
  wide cuts (curve within 1 dB, different decomposition); if M074 needs "boost vs cut" fidelity, add a
  cut-preferring cost. (5) Reverb on dense material without isolated hits returns None; a blind-RT estimator
  (decay-rate distribution) would cover pads/vocals.
