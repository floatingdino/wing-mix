---
id: M085
title: Warn when the installed stem sidecar is older than the repo's
stage: S4
status: review
owner: task-agent
depends: []
branch: task/M085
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
- 2026-12-22 task agent: done. Hash = FNV-1a 64 over `relpath NUL bytes NUL` per `*.py`/`cascades.json` under
  tools/stems/wingmix_stems (sorted, __pycache__ skipped), 16 hex digits. Python: `tools/stems/srchash.py` (install.sh
  records it as `sources_hash` in installed.json). Rust: `crates/mix-stems/src/srchash_algo.rs` (shared with new
  `crates/mix-stems/build.rs` via #[path]; compiled in as `mix_stems::srchash::BUILT_SOURCES_HASH`, "unknown" if the
  sources are absent = never stale). `InstallInfo.sources_hash` + `is_stale()`. `setup::stems_info` gains `stale` and
  `update` (the refresh command for the installed profile/model/cascade) and a hint; CLI prints the hint on reference
  load; GUI Setup tab shows `InstallHelp` (StemsInfo.stale/update, `SetupLogic.staleAdvice`). docs/control-protocol.md updated.
  Files: tools/stems/{install.sh,srchash.py}, crates/mix-stems/{build.rs,src/{install,lib,srchash,srchash_algo}.rs},
  apps/wing-mixd/src/setup.rs, apps/wing-mix-cli/src/setup_cmd.rs, apps/WingMix/Sources/{WingMixCore/Setup.swift,WingMix/SetupView.swift},
  apps/WingMix/Tests/.../WingMixCoreTests.swift, docs/control-protocol.md.
  Test: `cargo test -p mix-stems --lib` (hash incl. Python agreement), `cargo test -p wing-mixd stems_info`,
  `cd apps/WingMix && swift test --filter WingMixCoreTests`. install.sh itself was not run (would download); only `bash -n`.
  Note: the installed sidecar on this machine has no hash, so it reports stale until install.sh is re-run.
