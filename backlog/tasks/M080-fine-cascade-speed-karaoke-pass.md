---
id: M080
title: Fine cascade speed (karaoke pass)
stage: S4
status: todo
owner: -
depends: [M076]
branch: -
model: sonnet
---

## Goal
The fine cascade runs at 1.03-1.14x realtime on MPS (M4 Max); the lead/backing (karaoke) pass is 53-73 % of the time.
Get the whole cascade under ~0.7x realtime without materially degrading the split: tune overlap / segment size /
batch for the karaoke and root passes in tools/stems/wingmix_stems/cascades.json / separator_backend.py, consider
running the karaoke pass only on vocal-active regions. Measure on the three fixtures/mixes songs (absolute paths in
the main checkout; outputs to a temp dir, never commit audio) against the M076 lead/backing levels and bleed numbers.
No new model downloads.

## Acceptance criteria
- Before/after time, memory and lead/backing level/bleed table in docs/milestones/setup-feedback.md; changes covered
  by the Python tests; `make check` green.

## Log
- 2026-12-21 coordinator: created from M076 objections (docs/milestones/setup-feedback.md).
