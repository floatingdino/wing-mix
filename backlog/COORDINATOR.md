# Coordinator state (resume from here)

Loop: on each wake, (1) read this file, (2) check in-flight branches (`git -C /Users/sam/code/wing-mix branch -a`,
task file on each branch), (3) review + merge `review` tasks into main (`git merge --no-ff task/<ID>`, run
`make check`, set status done on main, remove worktree), (4) unblock/answer `blocked`, (5) dispatch ready tasks
(`python3 tools/backlog.py --ready`) up to 4 concurrent agents, Opus for design/DSP/reasoning, Sonnet for
scaffolding/IO/GUI (see `model:` in each task), (6) update this file.

## In flight
| Task | Agent | Model | Branch | Started |
|---|---|---|---|---|

## Decisions log
- 2026-10-30: Rust workspace + SwiftUI app + daemon/control.sock, mirroring wing-simulator. Reuse wing-simulator
  crates as git deps. Closed-loop testing via in-process wing-engine (mix-sim). LLM only via Claude Code CLI.
- If agents are lost (new session), resume each in-flight task from its branch + Log with a fresh agent.
- 2026-10-30: mix-core analysis types (bands/features/profile) owned by M020; surface/unit types by M010 (separate files).
- 2026-10-30: main history rewritten (user approved) to drop fixture peaks/RPP, pushed to origin. Branches task/M011, M012, M016, M023, M040 are based on the OLD history (which contains the files): integrate them with `git cherry-pick $(git merge-base task/<ID> pre-rewrite-main)..task/<ID>` on main (local tag pre-rewrite-main = a6fa319b7c07184e975dc342eb7a6f010f6b9091, the old main tip; never push that tag), never a normal or squash merge (squash gives spurious conflicts), then verify `git ls-tree -r --name-only HEAD | grep fixtures/` shows only README.md before pushing. Push main after each merge.
- 2026-10-30: M031 (diagnosis) and M025 (source ID) held back to cap concurrency at 5; dispatch next.
- 2026-10-30: M060 (second surface) deferred until the core loop (M032/M033/M050) lands.
- 2026-10-30: rule: chain merge → `make check && git push` (never push on a failing check; M019 was pushed with a flaky failure once).
- 2026-10-31: decision — stereo pairs may spread to full L/R within the remit envelope (mono keeps ±50); implemented in M039.
- 2026-10-31: rule: after each push check `gh run list -L 1` on the next tick; CI was red for 55 runs unnoticed (M066).
- 2026-10-31: rule: require a green CI run on the task branch before merging (M071 was merged untested on Linux).
- 2026-12-20: user asked for fine stems (drumsep etc.) + per-channel setup feedback: M072-M076. Weight downloads for the fine cascade need the user's go-ahead (asked once M072 lists sources/sizes).
- 2026-12-20: M072 merged. Fine cascade = audio-separator: BS-Roformer-SW root, MDX23C DrumSep, bs_roformer karaoke (~2.3 GB total). Weights' licences unstated/NC: personal use only, never redistributed. Download awaits user approval.
- 2026-12-20: M073 merged (crate mix-setup). Follow-ups for M074: tone targets from ref stems, pass bleed_db, prefer-cuts EQ cost, blind RT60 for dense material, drive calibration on real stems.
- 2026-12-20: M077 merged (dispatcher waits on apply lock before ParamsRemapped). Upstream follow-up: wing-model set_with fires the change hook before activate_model.
- 2026-12-21: M074 merged (mix_engine::setup, mix_core::setup). M076 blocked on fine-weights approval. Follow-ups: EQ prefer-cuts, per-tom pitch split, WING delay FACTOR, FX decay vs RT60 calibration, fine_cascade mock test ~8.7 s.
- 2026-12-21: M075 merged. Follow-ups: solo-sweep/pre-processing/wet/section captures for setup, keep/revert for direct apply, role override, X32 setup items. Only M076 left (blocked on weights approval).
- 2026-12-21: M076 merged (real fixtures: same-kit drum pitches within 0.4 st across songs; 8 real-audio bug fixes; follow-ups in the M076 task log). Fine-profile install fixed (audioread, numpy 2, uv run --no-sync).
- 2026-12-21: M078 (regularised EQ fit, slope low cut) and M079 (setup roles + override) merged; conflict in setup/tests.rs (both appended) resolved by keeping both. Whole-show lead/backing folded into M081; M083 added (low-cut ceiling, keys fallback).
- 2026-12-21: M080-M084 merged. Final check (M084): 11/14 objections cleared, show-level low-cut regression fixed; open: root-pass memory (M086), karaoke model inverts three-voice FOH blends (handled by a note). Installed sidecar refreshed to M080 code (no downloads). M085 queued (stale sidecar warning).
