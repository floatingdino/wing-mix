---
id: M077
title: Flaky mix-wing inproc test (params remap race on Linux CI)
stage: S4
status: todo
owner: -
depends: []
branch: -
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
