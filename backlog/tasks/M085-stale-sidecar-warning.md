---
id: M085
title: Warn when the installed stem sidecar is older than the repo's
stage: S4
status: todo
owner: -
depends: []
branch: -
model: sonnet
---

## Goal
M084 found the installed sidecar (<state>/stems/wingmix_stems) predated M080, so the daemon silently ran the old,
slow cascade. Record a content hash of wingmix_stems + cascades.json in installed.json at install time; the daemon
compares it with the hash compiled into the binary (build.rs over tools/stems/wingmix_stems) and reports
`stems.stale: true` in status.json plus a GUI/CLI hint to re-run `tools/stems/install.sh --profile <p> --approved`
(no downloads needed when weights are present).

## Acceptance criteria
- Unit test for the hash and the stale flag; docs/control-protocol.md updated; `make check` green.

## Log
- 2026-12-21 coordinator: created from M084.
