# Fine stem separation cascade (M072)

Status: M072 output, 2026-12-20. Extends docs/research/analysis.md §6 (M023, coarse Demucs sidecar). Feeds M073/M074
(per-instrument setup analysis and feedback). Nothing here was downloaded: sizes come from HTTP `HEAD` requests on
the release URLs, scores from published leaderboards. Quality and the < 10 min target must be measured once the
user approves the download (see "Open / to measure").

## 1. Goal and shape

Split a reference as finely as an engineer's channel list: kick, snare, toms, hi-hat, cymbals, lead vs backing
vocals, bass, guitar, piano, other. No single open model does all of that well, so the sidecar runs a
**hierarchical cascade**:

```
mix ──root (6-stem)──► vocals ──karaoke──► vocals/lead, vocals/backing
                       drums  ──drumsep──► drums/kick, drums/snare, drums/toms, drums/hihat, drums/cymbals (ride+crash)
                       bass
                       other = other/guitar + other/piano + other/rest   (6-stem root, regrouped)
```

Each child pass splits a coarse stem, so its errors stay inside that family (a kick never leaks into the lead
vocal), and children of a pass sum to their parent (least-squares level fix in the sidecar). A failed child pass
keeps the coarse stem (reported as `StemsStatus::Partial`).

## 2. Runner: python-audio-separator (reuse)

[python-audio-separator](https://github.com/nomadkaraoke/python-audio-separator) (PyPI `audio-separator`,
**MIT**, 0.49.1 at the time of writing, Python ≥ 3.10) wraps every relevant architecture (Demucs, MDX-Net, MDX23C,
VR, BS-/Mel-Roformer) behind one API (`Separator(model_file_dir=…, output_dir=…).load_model(model_filename=…)`,
`separate(path) → [files]`) with a model downloader that fetches from its own GitHub release mirror (falls back to
the original UVR/Meta URLs) and verifies SHA-256 checksums (`model-checksums.json`). That covers all three
child problems with one dependency, versus three separate research codebases (drumsep, LarsNet, a karaoke repo)
with Google-Drive weights. Requirements to note: `numpy>=2` (conflicts with the coarse profile's `demucs==4.1.0` /
`numpy<2` pin, hence a separate uv extra with `[tool.uv] conflicts`); on Apple Silicon it requires
`torch>=2.13`; `normalization_threshold` ≤ 1 rescales any stem whose peak exceeds it, so the cascade pre-scales
every pass input to a 0.5 peak and undoes it afterwards (stem levels relative to the mix are what we measure).

## 3. Candidates and choice per level

Scores are SDR in dB (higher is better) from MVSEP's leaderboards (vendor-run, one dataset each; treat as
rankings, not absolute truth).

### Root (mix → stems)

| Model | Stems | SDR (MVSEP / audio-separator scores) | Weights | Licence (weights) |
|---|---|---|---|---|
| **BS-Roformer-SW** (jarredou) — **chosen** | vocals, drums, bass, guitar, piano, other | vocals 11.30, drums 14.11, bass 14.62, guitar 9.05, piano 7.83, other 8.71 ([MVSEP news 64](https://mvsep.com/news/64?lang=en)) | `BS-Roformer-SW.ckpt` **699.4 MB** + yaml | Not stated by the author; one third-party summary lists CC BY-NC-SA 4.0 (non-commercial) |
| htdemucs_ft (Meta) | vocals, drums, bass, other | vocals 10.79, drums 10.02, bass 12.02 (audio-separator `models-scores.json`) | 4 × 84.1 MB = **336.6 MB** | code MIT; weights "licence unclear" (analysis.md §6) |
| htdemucs_6s (Meta) | + guitar, piano | vocals 9.57, drums 8.47, bass 10.10; guitar 5.22 (MVSEP) | 55.0 MB | as above |

BS-Roformer-SW wins every stem by 2–4 dB and gives guitar/piano directly; the sidecar regroups its
guitar/piano/other into the coarse `other` so the coarse layer stays the familiar 4 stems.

### Drums → kit pieces

| Model | Stems | SDR (MVSEP DrumSep table) | Weights | Licence |
|---|---|---|---|---|
| **MDX23C DrumSep** (aufr33 & jarredou) — **chosen** | kick, snare, toms, hh, ride, crash | kick 18.32, snare 13.60, toms 13.25, hh 6.71, ride 5.38, crash 7.56 | `MDX23C-DrumSep-aufr33-jarredou.ckpt` **437.7 MB** (in audio-separator) | Not stated |
| drumsep (inagoy, HDemucs) | kick, snare, toms, cymbals | kick 14.13, snare 8.42, toms 5.67, cymbals 5.63 | Google Drive (size not stated) | code MIT |
| LarsNet (polimi-ispl) | kick, snare, toms, hi-hat, cymbals | not published on the repo | Google Drive, 562 MB | weights **CC BY-NC 4.0**; code licence not stated |
| SCNet XL / Mel-Roformer DrumSep (MVSEP) | 4–6 | up to kick 22.2, snare 17.1 | MVSEP service only (no open weights found) | n/a |

MDX23C is the best open model by 4–8 dB over inagoy's drumsep, is reachable by an automated, checksum-verified
download (no Google Drive), and splits ride/crash (summed to `drums/cymbals`; `drums/hihat` separate). Hi-hat and
cymbals are the weak stems everywhere (5–8 dB): downstream code should rely on their quality estimate.

Source: [MVSEP DrumSep algorithm page](https://mirror.mvsep.com/algorithms/29?lang=en),
[inagoy/drumsep](https://github.com/inagoy/drumsep), [polimi-ispl/larsnet](https://github.com/polimi-ispl/larsnet).

### Vocals → lead / backing

Karaoke models are trained to pull the lead vocal out of a full mix ("instrumental" = everything else). Run on the
already separated vocals stem, "instrumental" is the backing vocals (MVSEP's "extract vocals first" mode does the
same: becruily Mel karaoke scores lead 8.98, back 4.98 that way).

| Model | Weights | Notes | Licence |
|---|---|---|---|
| **BS-Roformer karaoke (frazer & becruily)** — **chosen** | `bs_roformer_karaoke_frazer_becruily.ckpt` **204.4 MB** | newest (2025) karaoke Roformer in audio-separator; 4–8× smaller than the Mel karaoke models | Not stated (HF card empty) |
| Mel-Roformer karaoke (becruily) | 1719 MB | MVSEP: lead 9.61 / back+inst 15.00 | Not stated |
| Mel-Roformer karaoke (aufr33 & viperx) | 913 MB | audio-separator score vocals 8.45 (MUSDB proxy) | Not stated |
| UVR-MDX-NET Karaoke 2 / 5_HP / 6_HP-Karaoke (UVR) | 50–60 MB | older; vocals 5.4 / 5.2 / 4.6 | UVR public models |

The pick is a size/recency trade-off: no head-to-head lead/backing SDR for the frazer-becruily BS model was found.
Swapping to the becruily Mel model is a one-line change in `cascades.json` (the cache key follows the spec). To be
re-checked on real material after install.

### Other → guitar / piano / rest

Covered by the BS-Roformer-SW root (guitar 9.05 vs 5.22 for htdemucs_6s). Electric vs acoustic guitar and
synth/organ "keys" have no open model of usable quality, so `StemKind` has `Guitar`, `Piano` and `OtherRest`
(synths, organ, strings, FX) but no `AcousticGuitar`/`Keys` (proposed follow-up if a model appears).

## 4. Fallback cascade `fine-demucs`

All root/other weights from Meta's CDN (htdemucs_ft 336.6 MB root, htdemucs_6s 55.0 MB pass on `other`, its leaked
vocals/drums/bass summed into `other/rest`), plus the same drum and karaoke passes: ~1.0 GB total. Use when
BS-Roformer-SW's weights are unwanted (licence) or unavailable: `install.sh --profile fine --cascade fine-demucs`.

## 5. Sizes and install

| Cascade | Weights | Packages |
|---|---|---|
| `fine` (default) | 699.4 + 437.7 + 204.4 MB + configs ≈ **1.34 GB** | `audio-separator[cpu]==0.49.1` + torch ≈ 1 GB |
| `fine-demucs` | 336.6 + 55.0 + 437.7 + 204.4 MB ≈ **1.03 GB** | same |

`tools/stems/install.sh --profile fine --dry-run` prints every URL and size (from `cascades.json`, no network).
`--approved` runs `uv sync --extra fine` and `python -m wingmix_stems --fetch-weights fine` (audio-separator's
checksum-verified downloader into `<state>/stems/cache/audio-separator-models`, including UVR's
`download_checks.json` model list so runtime stays offline). `--check` prints the installed profile.

## 6. Protocol and data

- Sidecar protocol 2 (protocol-1 requests unchanged): `{"model": "fine", "cascade": {…spec…}}` →
  `{stems: {"drums/kick": wav, …}, tree: {"": […], "drums": […]}, models: {pass: {model, version}}, failed: {pass:
  msg}, passes: [{id, elapsed_s, device, gain, ok, chunks, chunk_s, budget_gb, available_gb, budget_source,
  estimate_gb}]}`. Passes run one at a time (one model + one chunk in memory); progress is weighted across passes.
- Chunking (M086, M087; `cascade.py`, `memory.py`): each pass separates its input in grid-aligned overlapping chunks
  (crossfaded where both chunks see the whole song's model windows, so the stems equal the one-piece ones up to float
  rounding) whose length comes from the memory free at the start of the pass: budget = request `max_memory_gb`, else
  env `WINGMIX_STEMS_MAX_MEMORY_GB`, else 0.6 × available (macOS `vm_stat` free + inactive + speculative + purgeable,
  Linux `MemAvailable`, 8 GB assumed elsewhere) capped at 0.5 × physical memory; chunk = (budget − base) / slope
  of the pass's `memory` model, at least `min_s` (60 s; karaoke 240 s). A song that fits runs in one piece. The memory
  models are peak memory footprints measured on MPS (BS-Roformer-SW 4.3 GB + 12.2 MB/s, DrumSep 3.4 GB + 5.5 MB/s,
  karaoke 4.3 GB + 3.8 MB/s) plus ~10 % / ~15 % margin; see docs/milestones/setup-feedback.md "M087".
- Rust (`mix-stems`): `StemConfig { depth: StemDepth::Fine, cascade: Some(spec), max_memory_gb }`; cache key
  `blake3(file)-<cascade>+<blake3(cache_spec(spec))[..12]>@<version>`, so any model change is a miss; `cache_spec`
  drops the `chunk` / `memory` settings (M087: chunking does not change the stems, and tuning the memory models
  keeps the cache); every pass must report the pinned version.
- `mix-core`: `StemKind` gains `Kick, Snare, Toms, HiHat, Cymbals, LeadVocal, BackingVocal, OtherRest` with
  `parent()`/`path()`; `StemTargets` gains `fine`, `tree`, `quality` and `failed` (all `serde(default)`, omitted when
  empty: older cached profiles load unchanged, no schema bump). Masking and diagnosis keep using the coarse
  `stems`.
- Bleed estimate (`StemQuality`): share of a stem's long-term ERB energy that lies in bands where its siblings are
  louder (`bleed_db` ≤ 0); confidence = clean (−20 dB bleed → 1, 0 dB → 0) × present (≥ −30 dB rel. mix → 1,
  ≤ −50 → 0). It is a spectral-overlap proxy, not a measured SDR: two instruments sharing a band (snare and toms)
  read as bleed even when well separated, so use it to rank and gate, not as an absolute.
  M076 replaced the long-term comparison with a time-resolved one (per 3 s window and ERB band, leakage = cells
  where the siblings are >= 10 dB louder; presence from the p90 level): on real songs the long-term version gave
  toms, backing vocals, bass and cymbals confidence 0 because a sibling was louder on average.

## 7. Licences summary

Code: audio-separator MIT; Demucs MIT; our sidecar MIT-compatible stdlib + MIT deps. Weights: BS-Roformer-SW,
MDX23C DrumSep and the karaoke Roformers are community-trained with **no licence stated by their authors** (one
third-party summary lists BS-Roformer-SW as CC BY-NC-SA 4.0); Demucs weights "licence unclear" per Meta. All are
fine for the intended use (local analysis of a user's reference on their own machine, never redistributed, never
shipped with the app); the installer downloads them on the user's machine only after approval. Do not bundle them.

## 8. Open / to measure (needs the approved download)

Measured in M076 (docs/milestones/setup-feedback.md): wall time, peak memory and per-pass times on three songs; M080 tuned
the karaoke and drums passes (per-pass `params` in cascades.json: overlap 2, fp16 on the karaoke pass), 0.53–0.58× realtime.

- Wall time of the `fine` cascade on a 4-min song on an M1 (MPS and CPU); target < 10 min. Estimate from vendor
  figures: BS-Roformer-SW is the heavy pass (~2–4 min on MPS); MDX23C and the karaoke pass run on one stem each.
  If over target, `fine-demucs` or a lighter root is the fallback.
- That audio-separator 0.49.1 names output files `<input>_(<Stem>)_<model>.wav` for these three models (the sidecar
  parses the stem from the parentheses) and that MPS works for the Roformers (else it falls back to CPU itself).
- Lead/backing quality of the frazer-becruily BS karaoke model on real material vs the becruily Mel model.
- Peak RSS during the root pass (Roformer chunking: `chunk_size` 588800 samples ≈ 13 s).
