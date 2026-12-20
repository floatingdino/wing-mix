---
id: M077
title: Flaky mix-wing inproc test (params remap race on Linux CI)
stage: S4
status: review
owner: agent-M077
depends: []
branch: task/M077
model: sonnet
---

## Goal
Main CI run 50626843242 (linux) failed `crates/mix-wing/tests/inproc.rs:77` in
`console_side_changes_arrive_as_external_events`: `assert_ne!(before, after)` after waiting for
`SurfaceEvent::ParamsRemapped`. Likely the event is emitted before the adapter's param map is updated (or `params()`
reads a cache that is refreshed after the event). Find the root cause in mix-wing (not just the test): subscribers
that see ParamsRemapped must observe the new params. Make the test deterministic; loop it 200× locally
(`cargo test -p mix-wing --test inproc console_side -- --test-threads=1` in a loop) without a failure.

## Acceptance criteria
- Root cause fixed in the adapter, with a comment; 200 local loops pass; `make check` green; branch CI green.

## Log
- 2026-12-20 root cause: mirror store's change hook (client.rs) fires inside wing-model `store_raw`, before `activate_model` re-points slot descriptors at the new model. The dispatcher emitted ParamsRemapped on that hook message while the reader thread was still mid-apply, so `params()` could still show the old layout (CI left==right = COMP layout). Fix: surface.rs dispatch takes (and releases) the client apply lock (`write_guard`, held by the reader across the whole apply) before emitting ParamsRemapped. Added stress test `params_remapped_is_emitted_after_the_params_follow_the_model` (40 toggles). Could not reproduce the original flake locally (400 runs under load); 200 loops of console_side+new test pass. Next: make check, push, CI.
- 2026-12-20 review: files: crates/mix-wing/src/surface.rs, crates/mix-wing/tests/inproc.rs. Test: cargo test -p mix-wing --test inproc. make check green; 200 loops (console_side + new test) 0 failures; branch CI run 50632343743 green on linux and macos.
