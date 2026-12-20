---
id: M075
title: Setup feedback in WingMix GUI, daemon protocol and CLI
stage: S4
status: in_progress
owner: agent-M075
depends: [M074]
branch: task/M075
model: sonnet
---

## Goal
Surface M074 to the user. Daemon: control.sock commands to compute/refresh the setup report (background job with
progress, uses fine stems when available, coarse otherwise, and says so), fetch it, dismiss an item, apply an
actuatable item (goes through the actuator: ramps, journal, undo). status.json summary (counts, stem depth).
GUI: a "Setup" screen: stem tree of the reference (which fine stems exist, confidence), per-channel cards (role,
matched stem, advice items grouped tuning / gain / strip / drive / FX with ref-vs-yours numbers, confidence,
Apply / Dismiss for actuatable, "advisory" badge otherwise), and an FX section. "Separate finely" action that
explains when the fine profile is not installed (points at the install step). CLI:
`wing-mix-cli setup-report <reference> --multitrack <dir> [--scene <snap>] [--format md|json]`.

## Acceptance criteria
- Protocol documented in docs/control-protocol.md with tests; Swift tests for the view model; app builds
  (`make app`); CLI integration test with the mock sidecar. Screenshots in docs/user/. `make check` green.

## Log
- 2026-12-21 agent-M075: started. Design: per-strip mono audio rings in `Meters` (armed only during a capture, bounded 30 s),
  job thread measures (`wing_mixd::setup`), engine thread assembles the report; commands setup_compute/get/dismiss/apply/separate;
  apply = closed loop while autopilot runs, else direct actuator moves (the click is the consent). Daemon side compiles.
