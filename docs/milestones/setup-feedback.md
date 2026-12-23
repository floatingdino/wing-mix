# Milestone M076: fine stems and setup feedback on the real fixtures

The fine stem cascade (M074) and the setup report (docs/setup-feedback.md) run on real material: the three
reference records in the local fixtures, and the show's 28-channel multitrack as "your" console. Numbers only: no
audio, stems, spectra or lyrics are in the repo. Fixtures are local and git-ignored (fixtures/README.md).

Measured on task/M076, 2026-12-21, release build, MacBook Pro M4 Max (128 GB), separation on MPS,
audio-separator 0.49.1, profile `fine`.

## How to run

```sh
# excerpt the multitrack section that matches a song (channel WAVs), e.g. Holy Forever
WINGMIX_FIXTURES=/path/to/fixtures wing-mix-cli fixture excerpt --start 825 --dur 335 --out in-holy
# drop channels 43 (empty), 52/53 (FOH L/R) and 55/56 (video mix) from in-holy, then:
wing-mix-cli setup-report "fixtures/mixes/Holy Forever.m4a" --multitrack in-holy \
  --state-dir STATE --cache-dir CACHE --format json --out holy.json --measurements holy.meas.json
# against the FOH recording instead: sox channels 52 and 53 of the same section into foh-holy.wav, use it as the reference
```

`STATE/stems` is the installed sidecar (`tools/stems/install.sh --profile fine`). The first run per reference
separates (cached under `STATE/stems-cache`), later runs only measure.

| Run | Reference | Multitrack section (s) |
|---|---|---|
| I Know That I Know | record, 319 s | 165 + 275 |
| Show me Your Face | record, 497 s | 1240 + 80 (drums, acoustic idle in this section) |
| Holy Forever | record, 644 s | 825 + 335 |
| FOH I Know | channels 52/53 of the section | 165 + 275 |
| FOH Show | channels 52/53 of the section | 1240 + 80 |
| FOH Holy | channels 52/53 of the section | 825 + 335 |

23 input channels per run (03 kick … 40 VOX 3; 43, 52, 53, 55, 56 excluded).

## Cascade time and memory

Wall time per pass (from the cache's meta.json) and peak resident memory of the sidecar (sampled every 1 s).

| Run | Audio (s) | Cascade (s) | root BS-Roformer-SW | drums MDX23C DrumSep | vocals karaoke | × realtime | Peak RSS (GB) |
|---|---|---|---|---|---|---|---|
| I Know That I Know | 319 | 356.8 | 68.6 | 29.3 | 259.0 | 1.12 | 3.96 |
| Show me Your Face | 497 | 553.5 | 101.0 | 53.6 | 398.9 | 1.11 | 5.45 |
| Holy Forever | 644 | 731.5 | 181.4 | 76.7 | 473.5 | 1.14 | 6.24 |
| FOH I Know | 275 | 283.2 | 56.3 | 23.9 | 203.0 | 1.03 | 3.60 |
| FOH Show | 80 | 70.6 | 24.8 | 8.8 | 37.1 | 0.88 | 2.07 |
| FOH Holy | 335 | 381.3 | 91.5 | 38.4 | 251.3 | 1.14 | 4.45 |

- The vocals pass (bs_roformer_karaoke_frazer_becruily, lead/backing) is 53–73 % of the cascade: segment 882000
  samples with overlap 4, against root's 588800 / 2. Holy Forever (10:44) is over the 10-minute target.
- Peak RSS grows with length: ~1.5 GB + ~7.4 MB per second of audio (2.07 GB at 80 s, 6.24 GB at 644 s).
- The report after separation (cached stems, 23 channels, three runs in parallel): 32–136 s, CLI peak RSS
  1.2–3.2 GB. Before M076 the CLI cloned the multitrack: 3.5 GB for I Know That I Know.

## M080: cascade speed (karaoke and drums passes)

Measured on task/M080, 2026-12-21, same machine and fixtures (`fixtures/mixes/*.m4a` as 44.1 kHz float WAV), sidecar
run directly (`python -m wingmix_stems`, request `model: fine`), `/usr/bin/time -l` for wall time and peak RSS. The
machine was busy with other builds during the runs (load average 5–65), so absolute times are inflated and noisy
(the unchanged root pass took 66–78 s on I Know in two runs, 103–142 s on Show); the M076 table above (1.03–1.14×)
was measured under a different load, so the before column here is a fresh baseline of the old settings.

Settings changed (`tools/stems/wingmix_stems/cascades.json`, per-pass `params`, applied by `separator_backend.py`):
karaoke pass `overlap` 4 → 2 and `precision: fp16` (native float16 inference); drums pass (MDX23C) `overlap` 4 → 2.
Root pass unchanged (already overlap 2; overlap 1 changed every stem by −11…−27 dB SNR vs the baseline, native fp16
saved 20 % but cost +0.7 GB RSS). Progress weights now follow the measured pass shares (0.50 / 0.12 / 0.38).

| Run | Audio (s) | Before (s) | After (s) | × realtime before → after | | Peak RSS before → after (GB) |
|---|---|---|---|---|---|
| I Know That I Know | 319 | 225 (66 / 27 / 132) | 168 (78 / 18 / 72) | 0.70 → 0.53 | 4.60 → 4.57 |
| Show me Your Face | 497 | 427 (103 / 51 / 273) | 288 (141 / 33 / 114) | 0.86 → 0.58 | 5.96 → 5.97 |
| Holy Forever | 644 | 644 (174 / 76 / 393) | 372 (174 / 47 / 150) | 1.00 → 0.58 | 7.56 → 7.61 |

Peak memory is set by the root pass (unchanged); it is the kernel's maximum RSS here, a little above the 1 s samples of M076. The karaoke pass alone: 2.4–2.6× faster (Holy 393 → 150 s). Isolated
timing on a 90 s excerpt of the vocal stem (alternating runs): baseline 41–43 s; overlap 2 24 s (30 s under heavier
load); overlap 2 + fp16 22–24 s; adding a 10 s segment (`segment_size` 1001) gains another 10 %, but it moved Show's
quiet backing stem (p50 −34.2 → −30.4 dB), so it is not used.

Lead / backing level and bleed (the same short-term-window and "siblings ≥ 10 dB louder" definitions as above, computed
by a numpy proxy on 2.9 s windows, so they differ from the Rust numbers by ~1–3 dB but compare like with like):

| Run | | Lead p50 / p90 | Backing p50 / p90 | Lead bleed | Backing bleed |
|---|---|---|---|---|
| I Know That I Know | before | −8.1 / −6.2 | −13.0 / −10.4 | −30.1 | −15.1 |
| | after | −8.1 / −6.2 | −13.1 / −10.4 | −30.1 | −15.1 |
| Show me Your Face | before | −5.6 / −1.6 | −34.2 / −17.7 | −40.8 | −5.2 |
| | after | −5.6 / −1.7 | −34.3 / −17.9 | −39.8 | −4.7 |
| Holy Forever | before | −8.3 / −3.7 | −15.1 / −7.0 | −29.8 | −10.6 |
| | after | −8.3 / −3.7 | −15.1 / −7.0 | −29.9 | −10.6 |

Levels agree within 0.2 dB, bleed within 1 dB. The stems themselves differ from the old split by an SNR of 32–37 dB
(lead) and 32–34 dB (backing) on I Know and Holy, 31 / 14 dB on Show (its backing is absent most of the time, p50 −34 dB
under the mix). The fp16 change alone is −66 dB. Drum stems versus the old split: kick 27–39 dB, snare 29–31, toms 27–35,
hi-hat 16–20, cymbals 16–27 dB (overlap 2 against 4 changes the quiet, noisy stems most); drum bleed (kick / snare /
toms / hi-hat / cymbals, dB) is unchanged to within 0.3: I Know −17.0 / −23.3 / −20.3 / −9.0 / −6.0 (before −17.0 /
−23.6 / −20.3 / −9.1 / −6.0), Show −18.2 / −25.6 / −24.3 / −10.6 / −21.4 (−18.1 / −25.6 / −24.6 / −10.8 / −21.6),
Holy −12.0 / −27.3 / −26.2 / −7.6 / −8.1 (−12.0 / −27.3 / −26.9 / −7.4 / −8.2). The Rust setup report was not re-run.

Tried and dropped: running the karaoke pass only on vocal-active regions. The root vocal stem is active (above
−60 dB under its loud level) for 93–97 % of each record, so it would skip ≤ 7 %; not worth the extra code. Segment size
only changes the chunk count (time ∝ overlap × length), so overlap is the lever.

The cascade spec is part of the stem cache key: existing cached fine stems are recomputed once.

## Drum fundamentals

Your kit, the same drums in every song (multitrack channels, whole sections, after the M076 fixes):

| Channel | I Know That I Know | Holy Forever | Show me Your Face |
|---|---|---|---|
| 03 Kick | 62.0 Hz | 63.2 Hz | idle (peak −55 dBFS) |
| 04 Snare | 173.6 Hz | 177.7 Hz | idle (−51 dBFS) |
| 06 Tom 1 | 136.7 Hz | 136.8 Hz | idle (−47 dBFS) |
| 07 Tom 2 | 120.5 Hz | 120.3 Hz | idle (−49 dBFS) |
| 08 Tom 3 (floor) | 67.5 Hz | 67.3 Hz | idle (−50 dBFS) |

Same kit, same pitch: every channel within 0.4 semitone across the two songs (regression:
`crates/mix-setup/tests/fixture_kit.rs`). The FOH mix's own stems agree: kick 62.1 / 62.3 Hz, snare 181.8 /
180.5 Hz (I Know / Holy).

Before M076: the snare read 139.5 / 138.3 Hz (the rack tom ringing in the snare mic); a 45 s window read 168 Hz in
one song and 139 Hz in the other. Tom 2 read 181 Hz over the whole of Holy Forever with a p90 loud-hit reference
(snare bleed).

Reference stems (the records):

| Record | Kick | Snare | Toms stem (median, mixes every tom) |
|---|---|---|---|
| I Know That I Know | 34.8 Hz (C#1, a sub layer: body peak 33–35 Hz after 40 ms) | 151.4 Hz | 70.0 Hz |
| Show me Your Face | 44.3 Hz | 156.2 Hz | 63.6 Hz |
| Holy Forever | 47.1 Hz | 160.2 Hz | 75.6 Hz |

All in the instrument ranges. Before the prominence fix, ripple on a broad kick hump was read at the low edge of
the range (35.9 Hz on a hump centred at 46 Hz, `broad_kick_hump_is_not_read_at_the_range_edge`); the 34.8 Hz
reading that remains for I Know That I Know is a real sub layer (body peak at 33–35 Hz after 40 ms).

Resulting advice: kick "tune down ~5 semitones or support 47 Hz with EQ" (Holy, 0.41), "10 semitones apart, too
far to retune; a different drum or a layered reference" (I Know, 0.23). Snare "tune down ~2 semitones" in both
(0.69 / 0.85); before the fixes it said "tune up 3–5 semitones" from the tom reading. Toms: no tuning items (the
stem mixes every tom), "more damping" (ring 2.0–3.1 s against the reference's 0.43–0.84 s on the records, 0.79–1.33 s on FOH;
confidence 0.20–0.40).

## Lead / backing split

Level relative to the mix, short-term windows (dB):

| Run | Lead p50 | Lead p90 | Backing p50 | Backing p90 |
|---|---|---|---|---|
| I Know That I Know | −8.1 | −5.9 | −9.6 | −7.5 |
| Show me Your Face | −5.5 | −2.2 | −31.4 | −16.0 |
| Holy Forever | −7.7 | −3.7 | −11.5 | −4.6 |
| FOH I Know | −5.7 | −3.5 | −14.3 | −10.7 |
| FOH Show | −16.0 | −1.3 | −4.6 | −0.1 |
| FOH Holy | −21.1 | −0.9 | −5.2 | −3.0 |

Records: lead above backing, backing sparse in Show me Your Face (p50 −31: absent most of the time). FOH I Know
is plausible. FOH Show and FOH Holy have the split inverted (backing p50 −5, lead −16 / −21): the live mix is three
VOX channels of similar level with no single lead, and the karaoke model puts the blend in "backing". The setup
report uses the vocal stems through stem quality only, so this does not turn into advice, but it should not be
read as a lead level.

## Stem quality (bleed dB / confidence)

Time-resolved (M076): energy in (2.9 s window, ERB band) cells where the other stems together are 10 dB louder.
The long-term metric it replaces gave I Know's toms, backing vocals, piano and cymbals confidence 0.00, bass 0.14
and hi-hat 0.05; it called a part that plays only some of the time "bleed".

| Stem | I Know | Show | Holy | FOH I Know | FOH Show | FOH Holy |
|---|---|---|---|---|---|---|
| Kick | −23 / 1.00 | −24 / 1.00 | −20 / 0.99 | −27 / 1.00 | absent | −31 / 1.00 |
| Snare | −20 / 1.00 | −24 / 1.00 | −26 / 1.00 | −19 / 0.97 | absent | −16 / 0.78 |
| Toms | −19 / 0.93 | −14 / 0.70 | −23 / 1.00 | −17 / 0.84 | absent | −11 / 0.55 |
| Hi-hat | −10 / 0.48 | −10 / 0.43 | −6 / 0.29 | −11 / 0.54 | absent | −7 / 0.23 |
| Cymbals | −6 / 0.28 | −21 / 1.00 | −8 / 0.41 | −10 / 0.50 | absent | −8 / 0.30 |
| Bass | −14 / 0.68 | −13 / 0.67 | −20 / 1.00 | −14 / 0.69 | absent | −15 / 0.75 |
| Guitar | −25 / 1.00 | −22 / 1.00 | −13 / 0.63 | −15 / 0.77 | −5 / 0.25 | −14 / 0.72 |
| Piano | −5 / 0.27 | −10 / 0.51 | −17 / 0.84 | −26 / 1.00 | −23 / 1.00 | −28 / 1.00 |
| Lead vocal | −31 / 1.00 | −47 / 1.00 | −30 / 1.00 | −36 / 1.00 | −16 / 0.82 | −16 / 0.81 |
| Backing vocal | −14 / 0.72 | −5 / 0.23 | −10 / 0.50 | −9 / 0.47 | −26 / 1.00 | −26 / 1.00 |
| Other (rest) | −14 / 0.70 | −15 / 0.74 | −16 / 0.81 | −3 / 0.17 | −15 / 0.75 | −14 / 0.72 |

Hi-hat and cymbals are the leakiest stems everywhere (0.23–0.54, except Show's cymbals), then piano in I Know
(0.27). Show's backing vocal
(0.23) is sparse and quiet, not bleed in the p50 sense; the confidence still keeps its advice weak. Stems below 0.3
are gated off by the report.

## Report items

| Run | Items | EQ | Low cut | Trim | Compressor | Reverb / delay | Drum tuning / damping | Gate | Median confidence |
|---|---|---|---|---|---|---|---|---|---|
| I Know That I Know | 75 | 47 | 7 | 7 | 3 | 5 / 0 | 2 / 4 | 0 | 0.70 |
| Show me Your Face | 40 | 13 | 3 | 15 | 3 | 3 / 3 | 0 / 0 | 0 | 0.49 |
| Holy Forever | 75 | 46 | 8 | 5 | 4 | 7 / 0 | 3 / 2 | 0 | 0.72 |
| FOH I Know | 77 | 45 | 11 | 7 | 7 | 4 / 1 | 0 / 1 | 1 | 0.67 |
| FOH Show | 29 | 14 | 0 | 15 | 0 | 0 / 0 | 0 / 0 | 0 | 0.66 |
| FOH Holy | 62 | 42 | 5 | 5 | 3 | 4 / 1 | 0 / 2 | 0 | 0.47 |

All items are advisory in an offline run (no console remit). Before M076 (same inputs): I Know 61, Show 44,
Holy 75 items, including "trim up 66 dB" on a muted talkback, "tune the kick down 10 semitones", −17 dB EQ bells,
stacked duplicate bells, drive "more distortion" on raw vocals and a clean bass DI, and kick reverb advice.

Directions, checked against the material (fixtures/README.md has no per-song listening notes):

| Advice | Runs | Plausible? |
|---|---|---|
| Vocals (VOX 1–3, 33): low cut at 84 Hz (I Know), 150 Hz (Holy), 189 Hz (Show); 9–20 dB more low end than the reference | all | yes: raw vocal mics against produced vocals |
| Vocals: compressor on, ratio 3–4 (records), 6 (FOH) | all | yes: the raw channels have no dynamics in the factory scene |
| Snare: low cut 84–94 Hz (13–16 dB more low end below 140–157 Hz) | all with drums | yes: kick and tom bleed in the snare mic |
| Snare: tune down ~2 semitones (174 → 151 Hz, 178 → 160 Hz) | I Know, Holy | plausible: records have a lower, longer snare (ring 0.43–0.87 s vs 0.33–0.38 s) |
| Toms: more damping | I Know, Holy, FOH | yes: 2.0–3.1 s ring on the floor and rack toms |
| Kick: gate (the FOH kick is gated, floor 59 dB under the hits vs 46 dB) | FOH I Know | yes: the FOH engineer gates the kick |
| Hi-hat: low cut 238–250 Hz (25–30 dB more below 0.4–1 kHz) | I Know, FOH I Know | yes |
| Reverb on vocals / snare missing (the factory scene has no sends) | records | yes; kick and bass now get no space advice ("kept dry") |
| Kick: "low cut at 20 Hz" for 24 dB more below 31 Hz | I Know | weak: see open issues |
| Idle drums / acoustic in Show me Your Face: "barely any signal" note, no comparison | Show, FOH Show | yes (peaks −43 to −56 dBFS) |
| Trim: up-trims stop 12 dB under full scale | all | yes; 7 of the 15 trim items in Show are the idle channels' advisory check |

## Thresholds changed (with tests)

| Where | Value | Was |
|---|---|---|
| Stem bleed | time-resolved, leak where siblings ≥ own + 10 dB per (window, ERB band); presence from p90 | long-term spectra |
| Setup summary cache version | 2 | 1 |
| Silent strip (offline report) | −60 dBFS peak | −80 dBFS |
| Idle input (advisory note, confidence × 0.3, no comparison) | peak < −40 dBFS at the input tap | — |
| Trim up | capped at −12 dBFS − true peak | uncapped |
| Drum peak prominence | ≥ 3 dB over its flanks within ±1 octave | — |
| Drum pitch hits | within 12 dB of the p98 hit level | every hit |
| Snare body window | 20–120 ms after the peak | 40–340 ms |
| Snare vs tom channel | within 50 cents: not compared | — |
| Drum retune limit | 6 semitones (beyond: "shape with EQ", half confidence; toms beyond the stem median: not compared) | — |
| EQ boost | ≤ +6 dB per band, peaks clamped too; same-sign peaks < ½ octave apart merged | peaks unclamped |
| EQ comparability | > 12 dB RMS apart: note, no items; confidence × (6 / RMS), 0.25–1 | — |
| Drive advice | electric guitar / bass only; bass DI only "more" | every role |
| Space advice | not for kick and bass | every role |

## Open issues

- ~~Vocal EQ fits on raw mics against produced vocals: opposing moves (−12 dB low shelf near 1 kHz plus +6 dB bells)
  and a recurring −12 dB bell at 3–4 kHz.~~ Regularised fit, M078 (below).
- ~~Low cut for a large sub excess: the corner rule (0.6 × the band edge) gives "low cut at 20 Hz" for a 24 dB excess
  below 31 Hz on the kick.~~ Corner from the excess, M078 (below).
- Unnamed channels 28 and 29 classify as `bass_di` (likely keys); every VOX channel classifies as `lead_vocal`.
  The FOH lead/backing split is inverted for a three-voice blend. (M079: roles; M081: the split over the whole show.)
- ~~The drive metric is not calibrated on real material; drive advice is now limited to guitar and bass.~~
  Calibrated, M081 (below).
- ~~Trims vary ~10 dB between songs (per-song level, not gain staging); trims should come from the whole show.~~
  Show-level trims, M081.
- ~~Snare ring in the records varies 0.42–0.87 s; damping advice per song will flip-flop.~~ Show median with
  consistency gating, M081.
- ~~Cascade slower than realtime for full songs in M076 (1.03–1.14×).~~ M080: 0.53–0.58× (see
  "M080: cascade speed"). ~~Peak RSS (root pass, ~7.5 GB for 10:44) is unchanged.~~ M086: 2.9 GB for the whole
  cascade on the 10:44 record, independent of length (see "M086: bounded separation memory").

## Proposed follow-ups

1. ~~Root-pass memory: the BS-Roformer-SW pass sets the peak RSS (1.5 GB + 7.4 MB per second of audio); chunked overlap-add buffers.~~ Done in M086.
2. ~~Per-tom matching: cluster the toms stem's hits by pitch and match each tom channel to a cluster.~~ Done in M082.
3. Regularised EQ fit for vocals (penalise opposing shelves, cap band count by comparability).
4. Low cut from the excess's slope, not only its band edge.
5. mix-sources classification: keys on unnamed channels, backing vs lead from level and activity.
6. Drive calibration on real guitars and bass.
7. Trim advice from the whole show rather than per song.

## M078: regularised EQ fit and low cut from the excess

Measured on task/M078, 2026-12-21, on the same six runs, without separating again: the report is rebuilt from the
M076 measurements (`--measurements`) and the cached reference profiles (the `--cache-dir` JSON of each reference),
by `apps/wing-mixd/tests/fixture_setup_eq.rs` (`WINGMIX_SETUP_RUNS=<dir>` with `<run>.meas.json` +
`<run>.profile.json`, or `<fixtures>/setup-runs`; skips without them). Before = main at d97413b on the same inputs
(it reproduces the M076 report item for item).

What changed (crates/mix-setup/src/eqfit.rs, crates/mix-engine/src/setup/channel.rs):

| Where | Now | Was |
|---|---|---|
| EQ target | smoothed ±1/3 octave before fitting | 1/6-octave difference as is (±5 dB ripple) |
| Bands | shelves + bells ≤ 1–3 by trust (stem/channel confidence × comparability: 1 + 2 × trust) | 3 bells + 2 shelves |
| Cut depth | 6–12 dB by trust (6 + 6 × trust) | 12 dB |
| Fit objective | weighted RMS + 1.0 × cancellation between opposite-sign bands + 1.0 × summed curve beyond the limits + 0.02 dB/dB of gain (boosts × 2) | weighted RMS |
| Shelf corners | low ≤ 500 Hz, high ≥ 1.5 kHz | low ≤ 2 kHz, high ≥ 500 Hz |
| Bell Q | 0.5–3 | 0.5–4 |
| Low-cut corner | the highest corner (24 dB/oct, or the strip's slope) taking off ≤ excess − 3 dB (≤ 1 dB where there is no excess) from half an octave below it up, in the role's range: kick 30–60, bass 25–50, toms 40–100, snare 50–120, vocals 80–200, else 20–250 Hz | 0.6 × the reference's corner, 20–250 Hz |

Vocal channels (33, VOX 1–3) and kick; "opposing" = two EQ items cancelling > 2 dB somewhere
(`eqfit::opposing_overlap_db`).

| Run | Items | EQ items | Vocal EQ items | Opposing shelf + bell (any pair) | Bells ≤ −10 dB at 2–5 kHz | Deepest vocal band | Vocal low cut | Kick low cut |
|---|---|---|---|---|---|---|---|---|
| I Know That I Know | 75 → 49 | 47 → 21 | 19 → 8 | 10 (10) → 0 (0) | 4 → 1 | −12.0 → −12.0 dB | 84 → 113–127 Hz | 20 → 32 Hz |
| Show me Your Face | 40 → 34 | 13 → 7 | 13 → 7 | 5 (8) → 0 (0) | 0 → 0 | −12.0 → −10.8 dB | 189 → 200 Hz | — |
| Holy Forever | 75 → 48 | 46 → 19 | 18 → 9 | 5 (12) → 0 (0) | 1 → 1 | −12.0 → −11.9 dB | 150 → 151–200 Hz | 24 → 40 Hz |
| FOH I Know | 77 → 51 | 45 → 19 | 19 → 8 | 6 (10) → 0 (0) | 3 → 1 | −12.0 → −11.1 dB | 84 → 113–127 Hz | — (same kick) |
| FOH Show | 29 → 19 | 14 → 4 | 14 → 4 | 4 (7) → 0 (0) | 1 → 0 | −12.0 → −9.7 dB | — | — |
| FOH Holy | 62 → 38 | 42 → 18 | 14 → 6 | 4 (7) → 0 (0) | 1 → 0 | −12.0 → −7.8 dB | 75 → 101 Hz | — (same kick) |

- Kick: "24 dB more low end below 31 Hz: low cut at 20 Hz" → 32 Hz (I Know: your kick's band power peaks at
  31 Hz where the record's sub layer starts at 35 Hz, so the cut stops just under it); Holy 24 → 40 Hz (excess up to
  44 Hz, the record's kick from 50 Hz). The kick EQ went from 2–4 items (+6 dB bells next to +6 dB shelves, −12 dB
  bells) to 1–2.
- The 3–4 kHz cut that every vocal got is left on the channels whose difference really is there: channel 33
  (−13 to −22 dB at 2–4.5 kHz against every reference, likely not a singer's mic) and FOH I Know VOX 1 (the FOH
  engineer's own presence cut, −12 dB at 3.2 kHz in the FOH stem). VOX 1–3 against the records now get −4 to −8 dB
  there, or nothing.
- Remaining vocal moves are cuts in the low mids (low shelf −10/−11 dB at 500 Hz, bells at 330–560 Hz) and, against
  thin references, a +2.5…+6 dB high shelf at 1.5–2.4 kHz: a tilt, low shelf and high shelf on opposite sides,
  not overlapping. The produced, separated reference vocal is thin; the fit matches long-term spectra, not taste.
- Vocal low cuts move up (84 → 113–127 Hz, 150 → 151–200 Hz): the excess starts at 110–140 Hz against records whose
  vocal stems have nothing below 140–315 Hz; the 200 Hz cap holds Show and Holy. Snare low cut 84–94 → 113–120 Hz
  (cap 120) for 13–16 dB more below 140–157 Hz.
- Synthetic sim test `mis_set_vocal_strip_is_flagged_with_the_right_direction`: the vocal low cut is now 160 Hz
  (was 250 Hz against the reference scene's 100 Hz); the compressor's comp_score stays saturated at 1 after one
  step, so the test checks level spread and LRA moving towards the reference instead.

## M081: show-level advice (trims, damping, drive) and the lead vocal over the show

Measured on task/M081, 2026-12-21, on the same three sections (I Know That I Know, Show me Your Face, Holy Forever)
against the records (`ref`) and the FOH recordings (`foh`), without separating again: the reference profiles cached
by M079 were re-measured from the cached stems for the new drive fields and M082's tom clusters (summary v4), the multitracks measured once
per song (`setup-report A B C --multitrack a --multitrack b --multitrack c --measurements show.meas.json`).
`apps/wing-mixd/tests/fixture_setup_show.rs` rebuilds the show from those files (`WINGMIX_SETUP_SHOW=<dir>` with
`<show>.meas.json` and one `<label>.json` profile per song; skips without them) for every subset of two or more
songs and fails if any channel's trim, damping, tuning or drive direction differs between subsets or if the lead
vocal changes between songs. Docs: docs/setup-feedback.md#show-level-advice-m081.

Per channel, before = each song's own report (M079, unchanged per song), after = the show's report (after merging
M082: a tom's reference in each song is its matched pitch cluster; the reference profiles re-measured from the cached
stems for summary v4) (identical for
`ref` and `foh` where the FOH stems agree with the records; differences named). "idle" = barely any signal in that
song (Show me Your Face has no drums and no acoustic).

| Channel | Aspect | Before: I Know / Show / Holy | After: show (ref) | After: show (foh) |
|---|---|---|---|---|
| 06-Tom 1 | trim | up 8 / idle / up 7 | up 7 (loudest: I Know) | same |
| 08-Tom 3 | trim | up 4 / idle / up 4 | up 4 | same |
| 22-AC | trim | up 3 / idle / up 3 | up 3 (loudest: Holy) | same |
| 31-TX | trim | up 8 / up 24 / up 22 | up 8 (loudest: I Know) | same |
| 33 | trim | up 22 / up 26 / up 22 | up 22 | same |
| 28 | trim | up 4 / up 11 / — | — (loudest: Holy, 0.3 dB) | same |
| 29 | trim | — / up 5 / — | — | same |
| 09-OH L | trim | — / up 24 / — | — | same |
| 38-VOX 1 | trim | up 6 / up 16 / — | — (loudest: Holy, 2.5 dB) | same |
| 39-VOX 2 | trim | — / up 5 / — | — | same |
| 40-VOX 3 | trim | — / up 14 / — | — | same |
| 04-Snare | damping | less (ref 866 vs 325 ms) / idle / — (427 vs 375 ms) | — (median 646 vs 350 ms: within 2×) | — |
| 06-Tom 1 | damping | more (431 vs 1137 ms) / idle / — | — (median 634 vs 1097 ms) | — |
| 07-Tom 2 | damping | ref: more / idle / more; foh: — / idle / more | more (634 vs 2167 ms) | more (1060 vs 2167 ms) |
| 08-Tom 3 | damping | more / idle / more | more (634 vs 3035 ms) | same direction (1060 vs 3035 ms) |
| 03-Kick | tuning | 10 st apart (35 vs 62 Hz) / idle / down 5 st (47 vs 63 Hz) | 8 st apart (40 vs 63 Hz): a different drum or a layer | — (FOH kick = yours) |
| 04-Snare | tuning | down 2 / idle / down 2 | down 2 st (156 vs 176 Hz) | — |
| 06-Tom 1 | tuning (M082 clusters) | — / idle / — | down (Holy's matched tom 111 vs 137 Hz; I Know resolves no tom for it) | — |
| 07-Tom 2 | tuning (M082 clusters) | — / idle / — | down ~4 st (matched toms 100 / 88 Hz vs 120 Hz) | — (FOH 122 vs 120 Hz) |
| 08-Tom 3 | tuning | — / idle / up 2 (stem median) | — (matched toms 69 / 61 Hz vs 67 Hz: median within) | — (FOH 67 vs 67 Hz) |
| 21-BASS, 23-BASS DRY | drive | — (old score: no item) | — (clean 0.0 vs 0.0–0.18) | same |
| 33 | drive | — (old score: both high gain 0.75) | — (the records' guitar stems are chord beds: not compared, a note) | same |

- Tom tuning: each song matches the tom to its own cluster first, the show takes the median of the matched pitches
  (`show_tom_tuning_from_each_songs_matched_cluster`). The FOH stems (the same kit) read every tom and the kick
  within a semitone of yours: a sanity check of the matching.
- Before, 10 of the 20 rows differ between the songs where the channel plays (advice in one song, none in
  another: six trims, snare and tom 1 damping, tom 3 tuning; kick tuning "too far" vs "down 5 st"), and 31-TX's trim
  is 8 vs 22–24 dB. No row points in opposite directions on this fixture, so the gating's job here is presence
  and size: one item, from the loudest song or the median, instead of three. After, every subset of two or three
  songs gives the same direction per channel (the fixture test).
- Trims now stage the loudest section: 31-TX is +8 dB (its loudest song, where it peaks −20.5 dBFS) rather than the
  +22/+24 dB that its quiet songs asked for, and VOX 1–3 get none (their loudest song is within 3 dB of the target).
- Other items need half of the songs that compared them and no opposite: 03-Kick's low-mid EQ (−4.5 dB at 133 Hz
  in I Know, +6 dB at 225 Hz in Holy) is a note, as are 28/29's low cuts that only Show asked for.
- Lead / backing over the show: per song VOX 2 was already lead in all three, but Holy's split was below the role
  gate (confidence 0.40: generic advice); over the show (VOX 2 sings 67 % of the time at +0 dB, VOX 3 59 % at
  −5 dB, VOX 1 58 % at −6 dB) the split is 0.67–0.69 in every song.

Drive calibration (crates/mix-setup/src/drive.rs; numbers in docs/setup-feedback.md#drive-calibration-m081): the old
score (slope, odd/even, crest, sustain, flatness) read every source crunch or high gain, the raw vocal mics included.
Now: single-line harmonic slope (−12..−4 dB/oct) and frame crest (7..3 dB; not for bass). Fixture: channel 33 (a
modeler) 0.50–0.64 crunch where it plays a line (Holy), 0.0 from the crest alone where it plays chords (I Know: not
compared); vocals 0.05–0.18, bass 0–0.18, acoustic and keys 0. The records' guitar stems are clean chord beds
(`line: false`), so no drive advice against them; the bass stems read clean (0.0–0.21).

Open:

- Show me Your Face's multitrack section has no drums: the show's drum advice comes from two songs.
- Drive against a reference guitar needs a single-line passage in the reference; chord beds (all three records)
  give no drive comparison.
- The GUI (WingMix SetupView) shows the per-song report; the show report is in the protocol (`setup_show`) and the
  CLI, not yet in the GUI.

## M083: low-cut ceiling, keys stem fallback, floor-tom weighting

Measured on task/M083, 2026-12-21, no separation: the six runs rebuilt from the M081 per-song measurements
(`ref-*`, `foh-*`, summary v4, keys roles `keys_synth` on 28/29) and cached profiles with `fixture_setup_eq`;
`fixture_setup_show` (M081) on the same data still passes (no direction differs between any 2-/3-song subset).

**Low cut ceiling.** The separated vocal and snare stems hold almost nothing under their "low corner" (vocals
198–354 Hz, snare 140–157 Hz), so the cut asked for the instrument's cap whatever the channel held. For vocal and
snare roles the cut is now at most the channel's own low corner × 1.12 (1/6 octave, floored at the role's
minimum), and the item's confidence × 0.85 (the reference's low band is not trusted).

| run / channel | own corner | before | after |
|---|---|---|---|
| ref-iknow VOX 1 / VOX 3 | 157 / 99 Hz | 200 / 200 Hz | 177 / 111 Hz |
| ref-show VOX 2 | 140 Hz | 200 Hz | 157 Hz |
| ref-holy VOX 2 | 157 Hz | 200 Hz | 177 Hz |
| ref-holy VOX 1 / VOX 3 | 223 / 198 Hz | 200 / 200 Hz | 200 / 200 Hz (own content up there) |
| foh-iknow VOX 1 / 2 / 3 | 157 / 157 / 99 Hz | 160 / 113 / 180 Hz | 160 / 113 / 111 Hz |
| snare, ref-iknow / ref-holy / foh-iknow / foh-holy | 79 Hz | 113 / 120 / 120 / 120 Hz | 88 Hz in all four |

Vocal low-cut range per run (before → after): ref-iknow 200 → 111–177 Hz, ref-show 200 → 157, ref-holy 200 →
177–200, foh-iknow 113–180 → 111–160 Hz. The fixture test fails any vocal/snare cut at its cap while the channel's
own corner × 1.12 is below the cap (it fails 6 cuts on the old code, none now). Kick, bass, toms and the rest keep
the M078 corner (their reference low end is the instrument's).

**Keys.** 28/29 map to the other/rest stem (confidence 0.70–0.81, FOH I Know 0.17 → "not compared"). With
other/rest below the stem-confidence floor or absent, a keys channel is compared with the piano stem (confidence
0.51–1.0 here) at match factor 0.8, with a note. The better-confidence of the two was not used: the piano stem scores
1.0 on three FOH runs on which other/rest is fine (0.72–0.75), and a piano stem is another instrument's stem.
foh-iknow 28 / 29: no comparison (1 / 0 items) → compared with the piano stem (5 / 3 items); all six runs now compare
both channels (the fixture test fails otherwise).

**Floor tom.** `match_toms_weighted`: each matched cluster earns up to 6 semitones of credit by its share of the
stem's hits (the match count still comes first; unweighted `match_toms` is the same code with no weights). Holy
Forever (clusters 61 Hz × 10 hits, 76 × 111, 88 × 15, 111 × 3; kit 67 / 120 / 137 Hz): Tom 3 (floor) matched the
61 Hz cluster (60.6 Hz: "tune down ~1.8 st") and now the 76 Hz cluster (75.6 Hz, 111 hits: "tune up ~2 st"); Tom 2 stays on 88 Hz (15 hits) and Tom 1 on 111 Hz (3 hits). The show report's Tom 3 tuning for
Holy is now "tune up" (reference 75.6 Hz vs 67.3), I Know 69.0 vs 67.5 Hz (within threshold): the songs agree
on the dominant cluster, no direction flips.

Still open: Tom 1's reference is a 3-hit cluster (110 Hz) while the kit's rack tom reads 137 Hz: sparse clusters
that do get matched still carry their low confidence.

## Final check (M084)

Measured on task/M084, 2026-12-21, MacBook Pro M4 Max, separation on MPS (audio-separator 0.49.1, profile `fine`), no
other heavy work during the runs (load average 1.4–3). Release `wing-mix-cli setup-report` (the real path: Rust CLI →
uv sidecar → stem cache → measurement → report), the six M076 runs on a **fresh** cache (M080 changed the cache key, so
every reference separated again) and then the show (`setup-report A B C --multitrack a --multitrack b --multitrack c`)
for the three records and for the three FOH sections, from cached stems. The sidecar code was the repository's
(`tools/stems`, M080 `params` in `cascades.json`; the user's installed copy predates M080, so a scratch state dir
carried the same venv and weights with the current `wingmix_stems`). Fixtures excerpted as in "How to run" above.

**Cascade time** (the cache's `meta.json`; whole `setup-report` wall time in brackets, which adds decoding and the
23-channel measurement):

| Run | Audio (s) | Cascade (s) | root / drums / vocals (s) | × realtime | M076 | Sidecar peak RSS (GB) |
|---|---|---|---|---|---|---|
| I Know That I Know | 319 | 127.1 [216] | 61.2 / 13.9 / 52.1 | 0.40 | 1.12 | — |
| Show me Your Face | 497 | 210.3 [287] | 95.0 / 21.2 / 94.2 | 0.42 | 1.11 | — |
| Holy Forever | 644 | 287.9 [415] | 129.5 / 28.9 / 129.4 | 0.45 | 1.14 | — |
| FOH I Know | 275 | 110.1 [194] | 52.0 / 12.6 / 45.5 | 0.40 | 1.03 | — |
| FOH Show | 80 | 34.0 [65] | 18.0 / 3.9 / 12.0 | 0.42 | 0.88 | 2.36 |
| FOH Holy | 335 | 138.2 [234] | 65.2 / 14.9 / 58.1 | 0.41 | 1.14 | 4.05 |

The vocals pass is 41–45 % of the cascade now (53–73 % in M076). The RSS sampler (1 s `ps`) only ran from the FOH runs
on; the root pass is unchanged, so Holy Forever's 7.6 GB from M080 still stands.

**Per-song reports** (items / EQ / low cuts; "opposing" = two EQ items cancelling > 2 dB somewhere):

| Run | Items | EQ | Low cuts | Opposing EQ pairs | Vocal EQ bells ≤ −10 dB at 2–5 kHz | Vocal low cut (Hz) | Kick low cut (Hz) |
|---|---|---|---|---|---|---|---|
| I Know That I Know | 55 | 24 | 7 | 0 | 0 | 111–177 | 32 |
| Show me Your Face | 28 | 7 | 3 | 0 | 0 | 157 | idle |
| Holy Forever | 48 | 26 | 7 | 0 | 0 | 177–200 | 40 |
| FOH I Know | 46 | 21 | 10 | 0 | 0 | 111–113 | — |
| FOH Show | 30 | 8 | 0 | 0 | 0 | — | — |
| FOH Holy | 48 | 24 | 6 | 0 | 0 | — | — |

**Show reports** (three records: 57 items; three FOH sections: 38 items). Per-channel directions match the M081/M083
tables: trims 06-Tom 1 +7, 08-Tom 3 +4, 22-AC +3, 31-TX +8, 33 +22 dB (VOX 1–3, 28, 29 none), no snare or Tom 1 damping
(show median 647 vs 350 ms, 630 vs 1097 ms: within 2×), more damping on Toms 2 and 3 (630 vs 2167 / 3035 ms on the
records, 1004 ms on FOH), kick 8 semitones apart (40 vs 63 Hz: a different drum or a layer), snare down ~2 st (156 vs
176 Hz), no drive items. `fixture_setup_show` (every 2- and 3-song subset of both shows) passes.

| Objection | Verdict | Number behind it |
|---|---|---|
| Vocal EQ: opposing shelf + bell pairs, recurring −12 dB bell at 3–4 kHz (M078) | cleared | 0 opposing pairs and 0 bells ≤ −10 dB at 2–5 kHz in all six runs (M076: 4–12 pairs, 0–4 deep bells); deepest vocal band −7.0…−11.9 dB (was −12 everywhere) |
| Kick low cut "20 Hz" for a large sub excess; kick low cut ≥ 30 Hz (M078) | cleared | 32 Hz (I Know), 40 Hz (Holy); show 32 Hz; Show me Your Face's kick is idle |
| Low cut pinned at its cap while the channel has nothing there (M083) | cleared per song; one **regression found and fixed** at show level | per song: vocals 111–177 Hz (cap 200 only where the channel's own corner is 198 Hz: Holy VOX 3), snare 88 Hz (cap 120) in all runs; the fixture test fails any capped cut under the own corner × 1.12 (passes). Show level: the median song's item was ranked by excess, not cut, so VOX 3 got 200 Hz (its corner is 99 Hz in I Know) and VOX 1 200 Hz (157 Hz in I Know). Now the show's cut is the lowest of the songs' cuts: VOX 1 177 Hz, VOX 3 111 Hz, kick 32 Hz (test `show_low_cut_stays_under_every_songs_ceiling`, failing before) |
| Ch 28/29 classified as `bass_di`; keys compared with the wrong stem (M079, M083) | cleared | `keys_synth` in all six runs (0.72 / 0.71 I Know, 0.53 / 0.49 Show, 0.48 / 0.44 Holy: the last two below the 0.5 gate, said so); compared with other/rest, FOH I Know with the piano stem (other/rest 0.17); every run compares both channels |
| Unnamed ch 33 classified as lead vocal (M079) | cleared | `electric_guitar` 0.85 / 0.84 (I Know, Holy; idle in Show), compared with the guitar stem; drive: not compared against the records' chord beds (a note), no item |
| Every VOX channel `lead_vocal`; more than one lead (M079, M081) | cleared | over the show VOX 2 is the lead (0.67; sings 67 % of the time at +0 dB, VOX 3 59 % at −5 dB, VOX 1 58 % at −6 dB) in every song, records and FOH; per song alone Holy was unclear (0.40), I Know borderline (0.65) |
| FOH lead/backing split inverted for a three-voice blend (M076) | handled, stems still inverted | FOH Show backing −3 dB vs lead −14 dB, FOH Holy −5 vs −25 dB (re the mix, median): the report says so and compares vocal channels with the whole vocals stem; the karaoke model itself is unchanged |
| Drive metric not calibrated on real material (M081) | cleared | clean bass 0.0 vs yours 0.00–0.18 (within), 33 not compared (chord beds), no drive item in either show |
| Trims vary ~10 dB between songs (M081) | cleared | one trim per channel from its loudest song: 31-TX +8 (per song +8 / +24 / +22), 33 +22, Tom 1 +7, Tom 3 +4, 22-AC +3, VOX 1–3 none |
| Snare ring varies 0.42–0.87 s; damping flips between songs (M081) | cleared | show: median 647 vs 350 ms, within 2× → no item (I Know alone: 866 vs 325 ms → "less") |
| Consistent show directions (M081) | cleared | `fixture_setup_show`: no trim / damping / tuning / drive direction differs between any 2- or 3-song subset, `ref` and `foh`, lead vocal the same channel in every song |
| Per-tom matching: the toms stem mixes every tom (M082, M083) | cleared, sparse clusters remain | fresh toms stems: I Know 70.3 Hz × 158 hits + 99.8 × 8, Show 63.0 × 208 + 94.1 × 17, Holy 60.7 × 32, 75.6 × 249, 87.1 × 42, 108.4 × 18 (FOH sections resolve three clusters at 67 / 122 / 180 Hz: the 180 Hz one is the snare's bleed); show: Tom 1 down ~4 st (111 vs 137 Hz, 0.35), Tom 2 down ~5 st (92 vs 120 Hz, 0.53), Tom 3 up ~1 st (72 vs 67 Hz, 0.26, I Know within): the floor tom follows the dominant cluster; Tom 1's reference is still a sparse cluster (≤ 18 hits) |
| Cascade slower than realtime (M076: 1.03–1.14×); target < 0.7× (M080) | cleared | 0.40–0.45× on all six runs, longest 287.9 s for the 10:44 record (M076: 731 s) |
| Root-pass peak memory (1.5 GB + 7.4 MB per second of audio) | still open | FOH Holy 4.05 GB sampled (335 s), unchanged root pass; Holy Forever 7.6 GB (M080); follow-up 1 |

Not objections of M076 but seen in this run: the hi-hat low cut stays at its role cap (250 Hz, 24–30 dB more below
0.4–1 kHz in I Know / FOH I Know; the ceiling of M083 is for vocals and snare only, a hi-hat has no content there, so
this is left as is); the show's 28/29 FOH low cut is now 24–25 Hz where it was 80 Hz (lowest of the songs' cuts: Holy
asks for 24 Hz, I Know for 80 Hz).

Harness checks pointed at these outputs: `fixture_setup_eq` (`WINGMIX_SETUP_RUNS`), `fixture_setup_show`
(`WINGMIX_SETUP_SHOW`), `toms_stem` (`WINGMIX_TOMS_STEMS`), `fixture_kit` and mix-sources `real_fixture` (the
multitrack fixtures) all pass.

## M086: bounded separation memory

Measured on task/M086, 2026-12-22, MacBook Pro M4 Max, MPS, audio-separator 0.49.1, `fixtures/mixes/*.m4a` decoded to
44.1 kHz float WAV, sidecar run directly (`python -m wingmix_stems` with the installed venv and weights, request
`model: fine` with the cascade inline; "root" = a spec with only the root pass), `/usr/bin/time -l` for wall time and
the kernel's maximum RSS. Runs one at a time; other work on the machine (load average 1–6), so times are noisy.

**What changed.** Every pass now separates inputs longer than its chunk in chunks (`cascades.json` `chunk`: 120 s,
the karaoke pass 240 s) and streams its stems to disk; the least-squares gain and the coarse groups are applied block
by block (`tools/stems/wingmix_stems/cascade.py`). The chunks are aligned to the model's own overlap-add grid
(audio-separator's Roformer / MDX23C windows: BS-Roformer-SW 9.3 s windows every 4.6 s, karaoke 23.2 s / 11.6 s,
DrumSep 3.0 s / 1.5 s, read from the loaded model) and overlap by three grid steps (13.9 s root, 34.8 s karaoke,
7.4 s drums). Outside one step at each end of an overlap a chunk sees exactly the windows the whole song would, so the
raised-cosine crossfade over the middle step joins two copies of the unchunked output: the stems are the unchunked
ones up to float rounding, not just within tolerance. Inputs up to the chunk length are separated in one piece, as
before (byte-identical in the tests). audio-separator's own `chunk_duration` was not used: it cuts without overlap,
concatenates the pieces through pydub and would leave a seam every chunk.

| Run | Audio (s) | Chunks | Peak RSS before → after (GB) | Wall time before → after (s) |
|---|---|---|---|---|
| I Know That I Know, root | 319 | 3 | 3.79 → 2.56 | 65.5 → 78.7 (back to back at low load: 60.2 → 68.8) |
| Show me Your Face, root | 497 | 5 | 5.54 → 2.43 | 98.4 → 125.2 |
| Holy Forever, root | 644 | 7 | 6.80 → 2.35 | 135.9 → 161.3 |
| Holy Forever, whole cascade | 644 | 7 / 6 / 4 | 7.57 → 2.87 | 307.8 → 370.8 (root 148 → 174, drums 31 → 42, vocals 128 → 155) |

Peak memory is now ~2.4–2.9 GB whatever the length (the root pass on a 116 s chunk, ~1.5 GB of model and runtime
plus ~7.4 MB per second of chunk); before it was 1.5 GB + 7.4 MB per second of song. The cost is the overlaps, which
are separated twice: +9 % audio for I Know, +13 % for Holy Forever (6 × 13.9 s), +14–27 % wall time measured. Longer
chunks trade memory for time (180 s chunks: an estimated ~2.9 GB for the root pass and ~8 % extra audio; not measured).

**Stems against the unchunked run** (the M080 numpy proxy: level relative to the mix on 2.9 s windows, p50 / p90 dB;
bleed = energy share in (window, band) cells where the siblings are ≥ 10 dB louder; SNR of the chunked stem against
the unchunked one):

| Run | Stems | Max level change p50 / p90 (dB) | Max bleed change (dB) | SNR (dB) |
|---|---|---|---|---|
| I Know That I Know, root | vocals, drums, bass, other, guitar, piano, rest | 0.00 / 0.00 | 0.00 | 166–170 |
| Show me Your Face, root | same | 0.00 / 0.00 | 0.00 | 164–166 |
| Holy Forever, root | same | 0.00 / 0.00 | 0.00 | 163–167 |
| Holy Forever, whole cascade | + kick, snare, toms, hi-hat, cymbals | 0.00 / 0.00 | 0.00 | 133–159 |
| | + lead, backing (karaoke, fp16) | 0.00 / 0.00 | 0.00 | 73 / 71 |

Well inside the M080 tolerances (levels 0.5 dB, bleed 1 dB). The karaoke pass runs in native fp16, so its rounding
noise is larger (−71 dB), still 40 dB below the M080 fp16 change itself. For comparison, a first version with 90 s
chunks, a 6 s overlap and no grid alignment (the model's windows then fall elsewhere in every chunk) changed every
stem by an SNR of only 9–27 dB, with level changes up to 0.57 dB (I Know's quiet piano, p50 −29 dB), at 2.2 GB.

The `chunk` spec is part of the stem cache key, so cached fine stems are separated once more after this change.
~~(M087: no longer; the key drops `chunk` and `memory`.)~~ See M087.

## M087: memory-aware chunk length

Measured on task/M087, 2026-12-23, same machine and method as M086 (MacBook Pro M4 Max, 128 GB, MPS, audio-separator
0.49.1, the installed fine venv running the worktree's sidecar directly, `/usr/bin/time -l`), Holy Forever decoded to
16-bit 44.1 kHz WAV (`afconvert -d LEI16@44100`). Load average 1.7–3 during the runs, so times are ±10 %.

**What changed.** A pass no longer uses a fixed 120 s (karaoke 240 s) chunk. At the start of each pass the sidecar
reads the memory the machine can spare (`tools/stems/wingmix_stems/memory.py`, stdlib only: macOS `sysctl -n
hw.memsize` + `vm_stat` free + inactive + speculative + purgeable pages; Linux `/proc/meminfo` `MemAvailable`; an
assumed 8 GB elsewhere), takes a budget of 0.6 × available capped at 0.5 × physical memory, and sizes the chunk from
the pass's memory model in `cascades.json` (`memory: {base_gb, mb_per_s}`): chunk = (budget − base) / slope, at least
`min_s` (60 s; karaoke 240 s, where 3 grid steps of overlap are 35 s), and the whole song when it fits. Chunks stay
aligned to the model's grid (M086), so the root's 60 s floor becomes 55.7 s (12 steps of 4.64 s). Overrides: the
request's `max_memory_gb` beats the env `WINGMIX_STEMS_MAX_MEMORY_GB`, which beats the probe; a fixed
`chunk.seconds` in a spec still chunks at that length (tests, and fine-demucs' two Demucs passes, which have no
grid and no memory model). Each pass reports `chunks`, `chunk_s`, `budget_gb`, `available_gb`, `budget_source` and
`estimate_gb` (sidecar `passes[]`, `mix_stems::PassReport`, the cache entry's meta). `mix_stems::StemConfig` gained
`max_memory_gb` (sent per request); the daemon has no setting for it yet: the env variable it passes to the sidecar
works.

**Memory model.** RSS misses the MPS (Metal) buffers, which on unified memory come out of the same RAM, so the model
uses the kernel's peak memory footprint (`/usr/bin/time -l` on the venv's python itself). One pass alone, unchunked, on
60 s and 180 s excerpts of the song:

| Pass (model) | Footprint 60 s / 180 s (GB) | Fit | RSS 60 s / 180 s (GB) | In cascades.json (+ margin) |
|---|---|---|---|---|
| root (BS-Roformer-SW) | 5.04 / 6.51 | 4.30 GB + 12.2 MB/s | 1.82 / 2.68 (1.39 GB + 7.2 MB/s) | 4.7 GB + 14.0 MB/s |
| drums (MDX23C DrumSep, overlap 2) | 3.69 / 4.35 | 3.36 GB + 5.5 MB/s | 1.45 / 2.11 | 3.7 GB + 6.3 MB/s |
| vocals (karaoke BS-Roformer, overlap 2, fp16) | 4.53 / 4.98 | 4.30 GB + 3.8 MB/s | 1.23 / 1.61 | 4.7 GB + 4.3 MB/s |

Margin: ~10 % on the base, ~15 % on the slope. The model is conservative at full length: the root on the whole
644 s song is estimated at 13.7 GB and the whole cascade peaked at 10.2 GB (growth flattens above 180 s); at the 4 GB
budget the estimates (5.5 / 4.1 / 5.7 GB) bound the measured 5.3 GB. The constants are measured on MPS; on CPU the
Metal share is absent, so they over-estimate there too.

**Holy Forever (644 s), whole fine cascade:**

| Run | Budget | Chunks root / drums / vocals (chunk s) | Peak RSS (GB) | Peak footprint (GB) | Wall time (s): total (root / drums / vocals) |
|---|---|---|---|---|---|
| pre-M086 (M080) | — | 1 / 1 / 1 | 7.57 | — | 308 |
| M086 | fixed 120 / 240 s | 7 / 6 / 4 | 2.87 | — | 371 (174 / 42 / 155) |
| (a) M087 default | 57.0 GB (0.6 × 95 GB available, cap 68.7) | 1 / 1 / 1 (644) | 6.74 | 10.20 | 298 (125 / 30 / 143) |
| (b) M087 `max_memory_gb` 4 | 4.0 GB (request) | 16 / 13 / 4 (55.7 / 59.2 / 232.2) | 2.67 | 5.26 | 381 (162 / 47 / 172) |

On a machine with room the song runs in one piece again (M080 speed, nothing separated twice: −20 % wall time
against M086). With 4 GB, below every model's base, each pass falls back to its floor: peak RSS slightly under M086
(2.67 vs 2.87 GB) at about M086's time (the root's 30 % overlap work at 55.7 s chunks offset by load differences).
A machine with 8 GB free gets a 4.8 GB budget: root at the floor, drums ≈ 175 s chunks, karaoke 240 s.

**Stems, (b) against (a)** (M086's numpy proxy: level rel. mix on 2.9 s windows p50 / p90, bleed in (window,
1/3-octave band) cells where the siblings are ≥ 10 dB louder, SNR of (b) against (a)): every one of the 14 stems
(vocals, drums, bass, other; kick, snare, toms, hi-hat, cymbals; guitar, piano, rest; lead, backing) has the same
p50, p90 and bleed to 0.00 dB (tolerances 0.5 / 1 dB). SNR: drums 162, drum children 128–146, bass 100, other / vocals
86, guitar / piano / rest 77–93, lead / backing 75 / 68 dB (fp16 karaoke).

**Cache key.** The memory-derived chunk length never enters the key: it is not in the spec (the sidecar computes it,
the spec object is untouched). `StemConfig::cache_model` now hashes `cache_spec(spec)`, the spec without the `chunk`
and `memory` settings of the spec and its passes. Reasons: chunking does not change the stems (above; M086 showed the
same for the fixed chunks), the chunk length now depends on the machine, and the memory constants are tuning that
should not throw stems away. Stripped, the `fine` / `fine-demucs` specs equal the M080 specs, so the key is M080's
again: stems cached before M086 are hits, stems cached by M086 are separated once more. The Demucs passes of
`fine-demucs` are not grid-aligned (their fixed 120 s chunks change the stems slightly, as in M086); that is the
accepted cost for the fallback.

Proposed follow-ups: a daemon / GUI setting for `max_memory_gb` (today only the env variable); refit the memory model
with a third length (360 s) so the full-length estimate is less conservative.
