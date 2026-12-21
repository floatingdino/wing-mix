---
id: M079
title: Channel role classification for setup (keys, lead vs backing vocals)
stage: S4
status: in_progress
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
