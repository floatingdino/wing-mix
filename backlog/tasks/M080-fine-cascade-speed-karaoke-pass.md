---
id: M080
title: Fine cascade speed (karaoke pass)
stage: S4
status: review
owner: claude (sonnet)
depends: [M076]
branch: task/M080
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
- 2026-12-21 M080 agent: done. Per-pass `params` (overlap, segment_size, batch_size, precision) in cascades.json, applied
  by separator_backend.mdxc_params/_separator. Karaoke pass: overlap 4 -> 2 + fp16; drums pass: overlap 4 -> 2; root
  unchanged. Cascade 0.70/0.86/1.00x -> 0.53/0.58/0.58x realtime (I Know / Show / Holy, machine under heavy load),
  lead/backing levels within 0.2 dB, bleed within 1 dB, peak RSS unchanged (root pass). Table + method in
  docs/milestones/setup-feedback.md "M080: cascade speed". Dropped: silence skipping on the vocal stem (<= 7 % skippable),
  smaller segment (moved Show's quiet backing 4 dB), root overlap 1 / fp16 (quality / +0.7 GB).
  Files: tools/stems/wingmix_stems/{cascades.json,separator_backend.py}, tools/stems/tests/test_cascade.py,
  docs/milestones/setup-feedback.md, docs/research/stems-fine.md. Test: `cd tools/stems && python3 -m unittest discover -s tests`,
  `make check`. Note: the cascade spec is in the stem cache key, so cached fine stems are recomputed once.
  Proposed follow-up: root-pass memory (RSS 1.5 GB + 7.4 MB/s of audio).
