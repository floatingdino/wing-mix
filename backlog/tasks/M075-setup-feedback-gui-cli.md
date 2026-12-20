---
id: M075
title: Setup feedback in WingMix GUI, daemon protocol and CLI
stage: S4
status: review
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
- 2026-12-21 agent-M075: done, status review.
  **Protocol** (docs/control-protocol.md "Setup feedback"): `setup_compute {capture_s,tempo_bpm,wait}`, `setup_get`
  (state/progress/stems/stem_tree/report), `setup_dismiss {item,dismissed}` (persisted `setup-dismissed.json`),
  `setup_apply {ids,confirm}` (closed loop while autopilot runs, else direct actuator moves; split to the safety
  per-move limit via new `SetupReport::moves_within_limits`), `setup_separate`; `status.setup`; events `setup_*`.
  Capture = bounded per-strip mono rings armed only during the job (`Meters::arm_capture`, <=30 s), measured on a job thread.
  **GUI**: Setup screen (stem tree, channel cards grouped tuning/gain/strip/drive/FX with ref-vs-yours evidence,
  Apply/Dismiss/Advisory badge, FX section, Separate finely with install explanation). **CLI**: `setup-report`.
  **Files**: apps/wing-mixd/src/{setup.rs,daemon/setup_cmds.rs,analysis.rs,protocol.rs,status.rs,daemon.rs,lib.rs},
  tests/setup_sim.rs; apps/wing-mix-cli/src/setup_cmd.rs, tests/setup_report_cli.rs; crates/mix-engine/src/{plan/mod.rs,setup/mod.rs};
  apps/WingMix (Setup.swift, SetupView.swift, AppModel, Screenshots, tests + fixture); docs; docs/user/setup*.png (mock stems, made via ImageRenderer, no Screen Recording).
  **Test**: `make check` green; `make app` green (39 Swift tests incl. real-daemon setup flow); fine-cascade mock test
  `cargo test -p wing-mixd --test setup_sim -- --ignored` (~16 s dev).
  **Follow-ups**: live solo-sweep / pre-processing tap capture; section-tagged live captures; `wet` captures for send advice;
  setup moves in suggest mode could be shown as suggestions in the Live screen; setup items for X32.
