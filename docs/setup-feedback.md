# Setup feedback (M074)

Setup feedback compares **each of your channels** with the **matching instrument stem of the reference track** and
tells you, per channel and per FX slot, what to change at the source, on the channel strip and in the FX: drum
tuning and damping, gain staging, low cut, EQ, compressor, gate, guitar drive, reverb and delay settings. It is a
report you read, dismiss or apply item by item; the mix loop (M033) is a separate thing that keeps balancing.

Code: `mix_engine::setup` (report), `mix_setup` (measurements), `mix_stems::setup` (reference stem measurements),
`mix_core::setup` (the serialised summaries).

## Where the numbers come from

**Reference side.** When stems are enabled, the stem provider (mix-stems) measures every separated stem it keeps
(the coarse four and, with the fine cascade, kick/snare/toms/hi-hat/cymbals, lead/backing vocals, guitar, piano,
other) with `mix_setup` over its loudest 90 s, plus its dynamics per reference section. The results
are stored in the target profile (`StemTargets.setup`) and cached with it; the provider id carries
`+setup<version>`, so a measurement change re-measures. Each stem's measurement is scaled by its M072 quality
(bleed and presence): a stem below the confidence floor (0.3) is never compared. Bleed is judged per 3 s window
and ERB band (M076): energy in cells where the siblings are 10 dB louder is leakage, so a part that plays now and
then (toms, backing vocals) or sits a little under a sibling is not mistaken for bleed; presence uses the stem's
loud windows (p90 level).

**Your side.** One measurement per channel you can hear in isolation: a multitrack tap / direct out (input tap,
before processing) or a solo capture (M062, after processing). The channel's mix-sources role picks the reference
stem (`stem_for_role`): the fine stem when separated, else its coarse parent with lower confidence and fewer
aspects (a lead vocal against the whole vocals stem gets no drum aspects; overheads and room mics hold the whole
kit, so they are compared for space only). With an input-tap capture the console's own low cut and EQ curve are
applied to the measurement before comparing (the compressor is not simulated: compressor advice needs a
processed capture when the compressor is on).

## Channel roles (M079)

The role decides which stem a channel is compared with, so a wrong role is wrong advice. Roles are decided for all
measured channels together (`mix_sources::Identifier::classify_show`, called by the daemon's and the CLI's
`measure`) and carried with a confidence (`ChannelCapture.role_confidence`, `role_notes`; `setup_get.report.measured`).

| Cue | What it separates | Measured |
|---|---|---|
| Name / tag / icon, colour consensus | most channels (`KICK`, `BASS DI`, `LV`, `BV 2`); `VOX`/`VOC` says "a vocal", not which | strip name |
| Spectral prototypes (band shares, centroid, flatness, crest, onsets) | instrument family | the capture's descriptor |
| Pitch track (`mix_sources::pitch`: YIN on the capture decimated to ~6 kHz, 0.5 s windows, two 67 ms frames each) | **keys vs bass**: a bass line has one clear period (aperiodicity < 0.2) in most active frames, at < 180 Hz; chords have one in about a third. The Bass probability is scaled by the monophony (voiced share 0.35 → ×0.15, 0.75 → ×1) and moved to Keys | voiced share, median aperiodicity, f0 p10/p50/p90 |
| Crest (prototype `guitar/driven`) | a driven guitar DI/modeler (crest 7–8 dB) vs a raw vocal mic (17–25 dB) | crest |
| Sung share + relative level (`mix_sources::ensemble`) | **lead vs backing** across the vocal channels: score = share of windows sung (voiced, within 12 dB of the channel's own p95) + 0.015 × (input level p90 − the loudest vocal's, ≥ −20 dB). Lead = best when it leads the next by ≥ 20 % of its score; the others are backing | sung share, level p90 |

Spectral centroid was measured too and does not separate lead from backing on the live fixture (the VOX channels sit
within 0.3 octave of each other), so it is not scored.

**Confidence gate.** A role below `mix_sources::ROLE_CONFIDENT` (0.5) is a guess:

- lead/backing vocal whose part is unclear (several channels sing a similar share at similar levels: called
  lead/backing at confidence 0.4): compared with the **whole vocals stem** (coarse match 0.6, no part-specific
  stem) with the note "lead or backing unclear ... set the role for part-specific advice";
- any other role: compared with its own stem, every item's confidence × (confidence / 0.5, at least 0.3), with the
  note "role 'keys_synth' is a guess from the audio".

A user-set role is always trusted. A named lead (`LV`) or a set lead makes every other open vocal channel backing.

**Reference side.** When the reference's backing stem sits more than 6 dB (median level re the mix) above its lead
stem, the karaoke split is not trusted (M076: FOH Show/Holy, a blend of three similar voices, came out backing −5 dB,
lead −16/−21 dB): lead and backing channels are compared with the whole vocals stem, and the report says so.

**Overrides.** Set a role where detection is wrong or unsure: `setup_set_role` (daemon, persisted per console +
scene in `setup-roles.json`), the role menu on each channel card (GUI), or `--role STRIP=ROLE` (CLI, repeatable:
`--role 28=keys_synth --role "VOX 2=lead_vocal"`; STRIP is a name, number or `input.N`, ROLE a mix-sources id or
`auto`). An override from lead to backing (or any change that measures the same way) re-assembles the daemon's
report at once; one that changes the measurement (e.g. bass → keys) applies at the next `setup_compute`.

On the live fixture (M079, the six M076 runs): ch 28/29 (unnamed) were `bass_di` in every run and are now
`keys_synth` (0.71–0.72 in I Know, 0.44–0.53 in Holy / Show: below the gate, so said so); the unnamed ch 33 (crest
7–8 dB) was `lead_vocal` and is now `electric_guitar` (0.84–0.85; unverified by ear); of VOX 1–3, all `lead_vocal`
before, VOX 2 is the lead in I Know (0.65) and Show (0.82) and the split is unclear in Holy (0.40, whole vocals
stem). I Know is borderline: its score margin is ~0.2 and moving the window by 4 s turns it unclear.

The console side is read through the generic surface: strip params (`in/trim`, `filter/lowcut.*`, `eq/*`,
`dyn/*`, `gate/*`, `send/*`) and FX slot params (`fx.N/param.dcy`, `param.pdel`, `param.damp`, `param.time`,
`param.feed`, `param.fhc`, ...). The engine never sees WING paths; mix-wing-map does the translation.

## What is measured and when it is flagged

Thresholds below are at scrutiny 1.0; they scale with `SetupConfig::scrutiny` (M070: lower = stricter).

| Kind | Measured | Flagged when | Suggested change | Actuation |
|---|---|---|---|---|
| Drum tuning | fundamental (Hz, note): median over the loud hits (within 12 dB of the p98 hit level; quieter ones are ghost notes and other drums' bleed); snare body 20–120 ms after the hit (later, the snare mic hears the toms ring) | > 1 semitone (snare 1.5) apart; > 6 semitones: "too far to retune, shape with EQ" at half confidence (toms: compared with their own cluster, see below; a tom beyond 6 semitones of it: not compared); a snare reading within 50 cents of a tom channel's: not compared (sympathetic ring) | "tune up/down ~N semitones" | advisory |
| Drum damping | ring time (T60 of the fundamental) | > 2× longer or shorter | more / less damping (or gate release) | advisory |
| Trim | peak, true peak, active RMS at the input | > 3 dB from the preamp target (−18 dBFS average, peaks < −6 dBFS); trimming up stops at −12 dBFS peaks | `in/trim` (remit envelope: 6 dB per step) | actuatable |
| Idle input | input peak < −40 dBFS (a source that did not play: bleed only) | always | "barely any signal: check the gain while it plays"; nothing else compared | advisory |
| Trim (processed) | true peak after processing | > −0.5 dBTP | lower trim/makeup | advisory |
| Low cut | energy below the reference's low corner, relative to the body | > 6 dB more (or less with your low cut far above the corner) | `filter/lowcut.on/freq` at the corner of your excess (M078: the highest 24 dB/oct corner that takes off at most the excess − 3 dB, 1 dB where there is none, from half an octave below it up; lowering: 0.6 × the reference's corner), clamped to the role's range (kick 30–60 Hz, bass 25–50, toms 40–100, snare 50–120, vocals 80–200, else 20–250); vocals and snare (separated references with no low end of their own, M083) never above your own low corner × 1.12 (1/6 octave), confidence × 0.85 | actuatable |
| EQ | 1/6-octave long-term spectrum difference, level-matched above the low corner, smoothed ±1/3 octave and fitted with a regularised fit (M078): bells and shelves together at most 1–3 by trust (stem/channel confidence × comparability), cuts 6–12 dB by trust, boosts ≤ 6 dB, low shelf ≤ 500 Hz, high shelf ≥ 1.5 kHz, penalties on bands that cancel each other, on the summed curve beyond the limits and on gain (boosts twice), no two same-sign bells within half an octave | weighted RMS > 1.5 dB; each band ≥ 2 dB; not above 12 dB RMS (too different: a note), confidence × 6 / RMS above 6 dB | shelf / bell on the nearest free or matching band | actuatable |
| Compressor | compression score (level-dependent crest), gain-reduction proxy, crest | score differs by > 0.25 | on/ratio/threshold | actuatable |
| Compressor attack | transient-to-body ratio | > 3 dB | slower / faster attack | actuatable |
| Gate (drums) | floor between hits, truncated tails | reference gated and yours bleeds ≥ 10 dB higher, or yours chopped where the reference rings | gate on/threshold/range/release | actuatable |
| Drive | drive class (clean / edge / crunch / high-gain) and score (M081: harmonic slope of a single line −12..−4 dB/oct and frame crest 7..3 dB, mean; bass: slope only; see [Drive calibration](#drive-calibration-m081)) | score differs by > 0.2; guitars and bass only (a bass DI only towards more drive); both readings from a single line (chords / several parts: not compared, a note) | more / less amp gain ("don't fix this with EQ") | advisory |
| Reverb | RT60, per-band RT60 (damping), pre-delay, direct-to-reverb | decay ratio > 1.3, pre-delay > 15 ms, damping > 1 octave, D/R > 3 dB (wet capture); not for kick and bass (kept dry) | FX slot decay / pre-delay / damping, send level; send on if a reverb is reachable but off | actuatable (FX params conditional in the default remit) |
| Delay | time (as a note value), feedback, repeat HF loss | time > 3 % off the note at the live tempo, feedback > 15 %, filter | FX slot time / feedback / high cut | actuatable (conditional) |

Notes:

- A drum tuned differently from the reference also shows up as a spectral peak in the wrong place; that region is
  left to the tuning item, not EQ'd.
- When a compressor item exists, the channel's EQ items count for less (×0.7): the spectrum was measured with
  today's dynamics, re-check after the compressor change.
- Reverb and delay advice comes from the reference stem's measured space. "No reverb found" on dense material is
  **no evidence**, not "dry": nothing is advised. Reverb decay assumes the FX DECAY is roughly the RT60.
- Delay times are re-timed to the live tempo when one is known (`SetupConfig::tempo_bpm` or the capture's own
  estimate): a 1/8 dotted at 100 BPM is 450 ms, whatever the reference's tempo.
- When several channels share an FX slot, the slot's advice is the confidence-weighted median of what each
  channel wants, with a note.
- Section-aware: a capture tagged with a section label is compared with the stem's dynamics in that section
  (e.g. chorus vocal compression).

## Show-level advice (M081)

One song is a poor basis for gain staging, damping or drive: a quiet song trims every channel up, one record's
snare rings twice as long as the next one's, and per-song advice flips between songs. `mix_engine::setup::show_report`
takes the songs of a show (each with its reference stems and its captures) and builds one report:

| Aspect | Show value | Advised when |
|---|---|---|
| Trim | the channel's loudest song (highest active RMS; peaks the show's highest): gain staging for the loudest section | as per song, from those numbers; idle songs (only bleed) are left out and named |
| Drum tuning | geometric median of the reference's and of your fundamentals over the songs that compared it (toms: each song's matched cluster, M082) | as per song; not when the songs' directions are opposed (a song more than half a threshold the other way) |
| Drum damping | median ring time of the reference and of yours | as per song; not when opposed: a note `damping not advised for the show: the references disagree (ring 866 ms (A), 427 ms (B); yours 325–375 ms)` |
| Drive | median score of the reference and of yours | as per song; not when opposed (a note) |
| Low cut | the lowest of the songs' cuts (M084: each song's cut is capped by that song's own low corner, so the show's never exceeds any of those caps) | at least half of the songs that compared it advise it and none advises the opposite direction; confidence × that share; else a note |
| EQ, compressor, gate, FX | the median song's item (by id) | at least half of the songs that compared it advise it and none advises the opposite direction; confidence × that share; else a note (`eq:low: not advised for the show, the songs disagree (...)`, `lowcut: only in A (1 of 3 songs that compared it)`) |

Every song's own report stays in `ShowReport::songs`; `ShowReport::spreads` lists, per channel and aspect, each
song's reference/your value and direction and the verdict (`advised`, `within`, `inconsistent`, `minority`). Ids are
the per-song ids, so a dismissal holds for both. A show of one song is that song's report.

The lead/backing vocal split is decided over the whole show (`mix_sources::resolve_show_vocal_roles`): each vocal
channel's sung share and level are pooled over the songs (window-weighted pitch statistics, `PitchStats::pool`) and
the split is decided once, so the lead does not move between songs because one song's harmony is louder. The notes
say `over the whole show (N songs)`. Overrides still win.

Where: daemon `setup_show` (every `setup_compute` adds its song, labelled by the loaded reference) and `setup_apply`
with `show: true` (docs/control-protocol.md); CLI `setup-report A B C --multitrack a --multitrack b --multitrack c`.

## Drive calibration (M081)

`mix_setup::drive` (thresholds in its module doc) was calibrated on the live fixture (raw channels) and the
separated reference stems, listening-free:

- **Scored:** the harmonic slope of a single line (−12 dB/oct → 0, −4 → 1), only when ≥ 50 % of the active frames
  are pitched (a strummed chord gives the pitch tracker a wrong harmonic series: it read as high gain), and the frame
  crest (7 dB → 0, 3 → 1; not for a bass, whose fundamental-heavy waveform has a low crest whether driven or not).
  Classes: < 0.2 clean, < 0.4 edge, < 0.65 crunch, else high gain. One cue only: confidence × 0.6.
- **Measured, not scored:** odd/even (raw, and around the slope), sustain drop and spectral flatness: each reads
  "driven" on clean real sources (sustain drop 0–7 dB everywhere, flatness of a room mic).
- **Results:** the fixture's driven guitar (a modeler, −2..−3 dB/oct, 6 dB crest) 0.59–0.64 crunch; vocals
  0.05–0.18, bass DI and amp 0–0.18, acoustic and keys 0 (clean); synthetic tanh plucks: gain 0 → 0.11, 6 → 0.36,
  30 → 0.58. The separated guitar stems of the three records are chord beds (no single line): clean, `line: false`,
  so drive is not compared against them (a note says so) instead of "less amp gain" from an uncalibrated score.
- `SETUP_SUMMARY_VERSION` 4 (M082 took 3): cached reference profiles re-measure.

## Actuatable vs advisory

Instrument, amp and patching changes (tuning, damping, drive, adding a reverb you have no send to) are always
advisory. Every console change is checked against the remit exactly like a planner move: forbidden → advisory with
the reason ("outside the remit: ..."), conditional → actuatable but needing the listed confirmation, envelope-limited
→ actuatable with a smaller step (`limited` says by how much; apply again once it has settled). A strip without
the param (no low cut, non-standard EQ/compressor model, no free EQ band) also makes the item advisory. Advisory
items never write to the console.

Applying: `SetupReport::moves(Some(&[ids]))` turns the chosen actuatable items into planner moves (workflow order:
gain staging → filters → gate → EQ → dynamics → FX). `Controller::queue_setup(moves)` runs them first at the next
plan, through the same guard, change budget, safety gate and keep/revert verification (no predicted gain, so they
are kept unless the measured mix clearly worsens). In suggest mode they are published as suggestions.

## Reading the report

```text
SetupReport { depth: Fine | Coarse | None, channels: [ChannelAdvice], fx: [FxAdvice], notes }
ChannelAdvice { strip, name, source, stem: { stem, fine, factor, stem_confidence }, notes, items }
FxAdvice { slot, model, kind: reverb | delay, channels, items }
AdviceItem { id, kind, strip, title, detail, evidence: [{ what, reference, yours, unit }], confidence,
             actuation: actuatable { action, phase, needs_confirmation, limited } | advisory { reason }, section }
```

- `depth` says what the reference offered: `fine` (separate drums/vocals/guitar/...), `coarse` (four stems: fewer,
  lower-confidence items, said so in `notes`), `none` (no stems: only gain staging).
- `title` is the one-liner ("Kick: ref fundamental 52 Hz (G#1), yours 61 Hz (B1): tune down ~3 semitones or support
  52 Hz with EQ"); `detail` says how it was measured; `evidence` has the numbers side by side.
- `confidence` (0..1) is the product of both measurements' confidences and the stem match (fine 1.0, coarse
  0.4–0.7, overheads 0.5). Items below 0.2 are dropped.
- Ids are stable: `setup:<strip>:<aspect>` (`setup:input.13:lowcut`, `setup:input.13:eq:lowmid`,
  `setup:input.13:comp.attack`, `setup:fx.2:delay.time`). The same finding on the same strip keeps its id across
  reports, so dismissals and applies survive a re-run.
- Channel `notes` explain what was not compared and why (stem below the confidence floor, coarse fallback,
  compressor on with an input-tap capture).

Per-tom matching (M082): the reference toms stem mixes every tom, so its loud hits' fundamentals are clustered by
pitch (optimal 1-D k-means in semitones, then neighbours merged until each pair is ≥ 2 semitones and ≥ 2 pooled
standard deviations apart and each cluster has ≥ 3 hits and ≥ 1.5 % of them; stray readings with fewer than 3 hits
within ±0.7 semitone are dropped first; at most 5 clusters are kept). Setup advice drops the cluster within 100 cents
of the reference snare's pitch (the snare's bleed), keeps the strongest 4, and assigns the kit's toms that played to
the clusters in pitch order, each cluster once, minimising the total semitone distance, each matched cluster earning up to 6 semitones of credit by its share of the stem's hits (M083: a 10-hit cluster cannot take a tom from a 111-hit one a little further away). A tom's tuning item quotes its
cluster ("#k of n", hits, spread) and carries the cluster's confidence (separation from its neighbours × hits/6);
with fewer clusters than toms the extra tom is not compared (note); with no clusters (old summary, too few hits) the
stem median is used as before.

## Limits / follow-ups

- The EQ fit is a regularised least-squares fit (M078), not a perceptual one: it matches long-term spectra, so a live
  mic against a produced, separated vocal still gets large low-mid cuts (the reference stem is thin).
- Toms are one stem (M082): its loud hits' pitches are clustered into up to 4 toms and each tom channel is matched to
  the cluster nearest in pitch order. A rack tom played in few hits (≲ 6) or two toms less than ~2 semitones apart
  merge into one cluster; a kit with more toms than clusters leaves the extra tom uncompared (with a note). The
  reference records resolve one dominant (floor) tom plus one to three sparsely hit ones, so most per-tom items
  carry the cluster's (lower) confidence.
- Show-level advice needs the songs measured against their own references; a show where a channel plays in only
  one song gives that song's advice (with a note naming where it was idle).
- WING delay FACTOR (note multiplier) is ignored: the TIME param is set directly.
- Reverb decay ≈ RT60 is uncalibrated against the WING algorithms.
- Live capture is from the strip taps (post-fader). Capturing through the solo bus (M062 sweep) and pre-processing
  taps live is not done; the CLI measures a multitrack recording instead.

## Daemon, GUI and CLI (M075)

- **Daemon** (docs/control-protocol.md#setup-feedback): `setup_compute` (bounded per-strip audio rings armed only
  during the capture, measured on a job thread), `setup_get`, `setup_dismiss`, `setup_apply`, `setup_separate`;
  `status.setup`; events `setup_*`. Dismissals persist per console + scene.
- **GUI, Setup screen:** the reference's stem tree (which stems exist, confidence and bleed, which of your channels
  use each), one card per measured channel (role, matched stem, items grouped Tuning & damping / Gain staging /
  Channel strip / Drive / FX, each with your numbers next to the reference's, a confidence, **Apply** and
  **Dismiss**, or an **Advisory** badge with the reason), an FX section, and **Separate finely**, which re-loads the
  reference with stems when the fine profile is installed and otherwise explains the install
  (`tools/stems/install.sh --profile fine --approved`, about 1.3 GB, nothing downloaded without it).
- **CLI:** `wing-mix-cli setup-report <reference> --multitrack <dir> [--scene <snap>] [--format md|json]
  [--measurements FILE]` (`--measurements`: every measured channel's summary as JSON, the numbers behind the
  report). Strips peaking below −60 dBFS are skipped as silent. Real-fixture results: docs/milestones/setup-feedback.md.
- Applying: closed loop while autopilot runs, else one actuator move per item; EQ boosts and trims are split to the
  safety per-move limit (a +6 dB boost is two +3 dB moves), so a large correction takes two moves and a re-measure.
