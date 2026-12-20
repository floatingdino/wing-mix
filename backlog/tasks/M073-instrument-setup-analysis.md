---
id: M073
title: Per-instrument setup analysis (drum tuning, strip inference, drive, reverb/delay)
stage: S4
status: in_progress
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
