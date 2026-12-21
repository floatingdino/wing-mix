---
id: M079
title: Channel role classification for setup (keys, lead vs backing vocals)
stage: S4
status: review
owner: agent-M079
depends: [M076]
branch: task/M079
model: opus
---

## Goal
In M076 unnamed channels 28/29 of the fixture multitrack were classed as bass DI (probably keys), every VOX channel
as lead vocal, and the FOH Show/Holy lead/backing split came out inverted (three similar vocal channels, no clear
lead). Improve role classification used by setup (mix-sources / mix-engine setup roles): spectral/pitch-range cues
for keys vs bass DI, lead vs backing from relative level, activity and spectral centroid across the song, and a
confidence so low-confidence roles produce a note rather than lead-specific advice. Add a per-channel role override
(control.sock + CLI flag; GUI picker if cheap) persisted with the show. When the reference's lead/backing split looks
inverted (backing much louder than lead), flag low confidence rather than comparing.

## Acceptance criteria
- Unit tests for the new cues; on the local fixtures (ignored test, skips without fixtures) ch 28/29 are not bass DI
  and at most one or two VOX channels are lead; override round-trips through the protocol.
- docs/control-protocol.md and docs/setup-feedback.md updated; `make check` green.

## Log
- 2026-12-21 coordinator: created from M076 objections (docs/milestones/setup-feedback.md).
- 2026-12-21 agent-M079: started. mix-sources: `pitch` (YIN voicing/f0/sung share), pitch cue bass→keys in the
  feature classifier, `guitar/driven` prototype (ch 33: crest 7 dB), `ensemble` lead/backing split
  (`Identifier::classify_show`). Next: role confidence in setup (mix-engine), overrides (daemon/CLI/GUI), docs.
- 2026-12-21 agent-M079: done, ready for review.
  - mix-sources: `pitch.rs` (YIN on the capture decimated to ~6 kHz: voiced share, aperiodicity, f0 p10/50/90,
    active / sung share, window levels; `Descriptor.pitch`, filled by `from_mono`); `features.rs`: pitch cue (Bass
    probability × monophony, moved to Keys; f0 > 180 Hz is not a bass line) and the `guitar/driven` prototype
    (crest 7.5 dB); `ensemble.rs`: lead vs backing across the vocal channels (sung share + 0.015/dB input level;
    clear lead at ≥ 20 % score margin, else "unclear" at 0.4), `Identifier::classify_show`, `Classification.notes`,
    `Evidence::VocalSplit`, `ROLE_CONFIDENT` = 0.5.
  - mix-engine setup: `ChannelCapture.role_confidence / role_overridden / role_notes`; below 0.5 a lead/backing
    vocal is compared as `vocal` (whole vocals stem, 0.6) with a note, other roles keep their stem at × conf/0.5;
    `inverted_vocal_split` (reference backing > lead + 6 dB, p50 re mix) → vocals stem + report note.
  - wing-mixd: `measure` classifies all strips together (two passes) with overrides; `RoleOverrideStore`
    (`setup-roles.json`, per console + scene); `setup_roles`, `setup_set_role` (re-assembles now when the
    measurement is unchanged, else `next_compute` + `roles_stale`); event `setup_role_set`; `measured` carries
    confidence/overridden/notes. CLI `setup-report --role STRIP=ROLE` (repeatable). GUI: role menu on each Setup
    channel card ("(40% sure)" / "(set)"), roles-stale banner.
  - Docs: docs/setup-feedback.md "Channel roles (M079)", docs/control-protocol.md (commands, files, events, CLI).
  - Fixtures (six M076 runs, cached profiles, `--format json`): ch 28/29 bass_di → keys_synth (0.71-0.72 I Know,
    0.44-0.53 Holy/Show: gated with a note); ch 33 lead_vocal → electric_guitar (0.84-0.85; crest 7-8 dB, not
    verified by ear); VOX 1-3 all lead → one lead (VOX 2: I Know 0.65, Show 0.82; Holy unclear 0.40 → whole vocals
    stem); FOH Show/Holy flagged inverted → whole vocals stem. Item counts (before → after): I Know 75→78, Show
    40→33, Holy 75→78, FOH I Know 77→68, FOH Show 29→43, FOH Holy 62→79.
  - Tests: pitch (5), features pitch cue + driven guitar, ensemble (4), engine `role_confidence_gates_part_specific_advice`,
    wing-mixd role args/store units, protocol round trip, `setup_sim.rs` roles flow through the socket, Swift role
    picker test, ignored `real_fixture_show_roles_keys_and_lead_vocal` (passes, ~60 s release).
  - Proposed follow-ups: keys role → Piano stem when the reference's OtherRest stem is weak (FOH I Know: OtherRest
    0.17, so ch 28/29 get no comparison); I Know's lead split is borderline (score margin ~0.2; a 4 s shift of the
    window turns it unclear) — consider deciding the split over the whole show rather than per song; a setup
    override in the daemon cannot re-run the vocal split for the other channels without a new capture.
