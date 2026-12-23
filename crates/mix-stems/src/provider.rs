//! [`StemSeparator`]: runs the sidecar (or hits the stem cache) and turns the separated stems into
//! [`StemTargets`] for `mix-reference`'s [`StemTargetProvider`] hook.
//!
//! [`StemDepth::Fine`] (M072) runs the hierarchical cascade of `tools/stems/wingmix_stems/cascades.json` (embedded
//! here at build time and sent inline, so the spec is part of the cache key): coarse stems land in
//! `StemTargets.stems`, their children (kick, snare, lead vocal, guitar...) in `StemTargets.fine`, with the tree,
//! failed child passes and a per-stem bleed/confidence estimate ([`stem_quality`]).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use mix_analysis::{
    analyse_buffer, stat_of, stem_masking, AnalyserConfig, OfflineAnalysis, OfflineOptions,
    ProfileBuilder,
};
use mix_core::bands::{N_BROAD, N_ERB};
use mix_core::{Stat, StemKind, StemProfile, StemQuality, StemTargets, DB_FLOOR};
use mix_reference::{
    decode_bytes, resample, DecodedAudio, StemInput, StemTargetProvider, ANALYSIS_RATE,
};
use serde_json::Value;

use crate::cache::{Entry, StemCache};
use crate::client::{run_sidecar, timeout_for, Request, SidecarCommand, StemsError};
use crate::install::{installed_info, Profile};

/// Demucs' native sample rate; the sidecar input is written at this rate.
pub const SIDECAR_RATE: u32 = 44_100;
/// Stem level relative to the mix is clamped to this floor (silent stems), dB.
const LEVEL_FLOOR_DB: f32 = -60.0;

/// The pinned model version for a model name (part of the cache key).
pub fn default_version(model: &str) -> &'static str {
    if model == "umxhq" {
        "1.3.0"
    } else {
        "4.1.0"
    }
}

/// `tools/stems/wingmix_stems/cascades.json`, the cascade specs shared with the sidecar and install.sh.
pub const CASCADES_JSON: &str = include_str!("../../../tools/stems/wingmix_stems/cascades.json");

/// The named cascade spec from [`CASCADES_JSON`] (`"fine"`, `"fine-demucs"`).
pub fn cascade_spec(name: &str) -> Option<Value> {
    let all: Value = serde_json::from_str(CASCADES_JSON).ok()?;
    (!name.starts_with('_'))
        .then(|| all.get(name).cloned())
        .flatten()
}

/// Names of the cascades in [`CASCADES_JSON`].
pub fn cascade_names() -> Vec<String> {
    serde_json::from_str::<serde_json::Map<String, Value>>(CASCADES_JSON)
        .map(|m| m.keys().filter(|k| !k.starts_with('_')).cloned().collect())
        .unwrap_or_default()
}

/// The part of a cascade spec that decides the stems, hashed into the cache key: the spec without the `chunk` and
/// `memory` settings of the spec and its passes (M087). How a pass is chunked is an execution detail like the
/// device: on the models whose overlap-add grid the sidecar knows (every pass of `fine`) chunked stems equal the
/// one-piece ones up to float rounding (M086), and the chunk length now depends on the machine's free memory, so
/// it must not split the cache. The memory models are tuning constants; changing them keeps the cache.
pub fn cache_spec(spec: &Value) -> Value {
    const RUNTIME: [&str; 2] = ["chunk", "memory"];
    let mut s = spec.clone();
    if let Some(o) = s.as_object_mut() {
        o.retain(|k, _| !RUNTIME.contains(&k.as_str()));
        if let Some(passes) = o.get_mut("passes").and_then(Value::as_array_mut) {
            for p in passes.iter_mut().filter_map(Value::as_object_mut) {
                p.retain(|k, _| !RUNTIME.contains(&k.as_str()));
            }
        }
    }
    s
}

/// How finely to separate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StemDepth {
    /// One model pass: vocals/drums/bass/other (or 6 stems).
    #[default]
    Coarse,
    /// The hierarchical cascade (M072): coarse stems plus their children.
    Fine,
}

#[derive(Clone, Debug)]
pub struct StemConfig {
    pub command: SidecarCommand,
    /// Stem cache directory (e.g. `<state>/stems-cache`).
    pub cache_dir: std::path::PathBuf,
    /// Coarse: the model ("htdemucs"...). Fine: the cascade name ("fine").
    pub model: String,
    /// Version the sidecar must report (fine: for every pass); part of the cache key.
    pub version: String,
    /// "auto" | "cpu" | "mps".
    pub device: String,
    /// Overrides the default `3 × duration + 60 s` (fine: `6 × duration + 120 s`).
    pub timeout: Option<Duration>,
    pub depth: StemDepth,
    /// Fine: the cascade spec sent to the sidecar (hashed into the cache key). None for coarse.
    pub cascade: Option<Value>,
    /// M074: measure every stem for setup feedback (`StemTargets.setup`; part of the provider id).
    pub setup: bool,
    /// M087: memory budget per cascade pass, GB (sent as the request's `max_memory_gb`; None = the sidecar's
    /// own budget). Not part of the cache key: it only changes how the passes are chunked.
    pub max_memory_gb: Option<f64>,
}

impl StemConfig {
    /// A coarse single-model config.
    pub fn coarse(
        command: SidecarCommand,
        cache_dir: impl Into<std::path::PathBuf>,
        model: &str,
        version: &str,
    ) -> Self {
        StemConfig {
            command,
            cache_dir: cache_dir.into(),
            model: model.into(),
            version: version.into(),
            device: "auto".into(),
            timeout: None,
            depth: StemDepth::Coarse,
            cascade: None,
            setup: true,
            max_memory_gb: None,
        }
    }

    /// A fine-cascade config for a cascade of `cascades.json`; the pinned version is the spec's `version`.
    pub fn fine(
        command: SidecarCommand,
        cache_dir: impl Into<std::path::PathBuf>,
        cascade: &str,
    ) -> Result<Self, String> {
        let spec = cascade_spec(cascade).ok_or_else(|| {
            format!(
                "unknown cascade '{cascade}' (have: {})",
                cascade_names().join(", ")
            )
        })?;
        let version = spec
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        Ok(StemConfig {
            depth: StemDepth::Fine,
            cascade: Some(spec),
            ..StemConfig::coarse(command, cache_dir, cascade, &version)
        })
    }

    /// The real uv sidecar for an installed state dir (coarse or fine per the installed profile); `Err(reason)`
    /// when it is not installed (the caller then proceeds without stems).
    pub fn from_state_dir(state_dir: &Path) -> Result<Self, String> {
        let info = installed_info(state_dir).ok_or_else(|| {
            format!(
                "stems sidecar not installed in {} (run tools/stems/install.sh --approved)",
                state_dir.display()
            )
        })?;
        let cmd = SidecarCommand::uv(state_dir);
        let cache = state_dir.join("stems-cache");
        match info.profile {
            Profile::Fine => StemConfig::fine(cmd, cache, &info.model),
            Profile::Coarse => Ok(StemConfig::coarse(
                cmd,
                cache,
                &info.model,
                default_version(&info.model),
            )),
        }
    }

    /// The model component of the cache key: the model, or `<cascade>+<blake3(spec)[..12]>` where the spec is
    /// hashed without its `chunk` / `memory` settings ([`cache_spec`]).
    pub fn cache_model(&self) -> String {
        match &self.cascade {
            Some(spec) if self.depth == StemDepth::Fine => {
                let h = blake3::hash(cache_spec(spec).to_string().as_bytes()).to_hex();
                format!("{}+{}", self.model, &h[..12])
            }
            _ => self.model.clone(),
        }
    }

    /// The sidecar timeout for a track of `duration_s`.
    pub fn timeout_for(&self, duration_s: f64) -> Duration {
        self.timeout.unwrap_or_else(|| match self.depth {
            StemDepth::Coarse => timeout_for(duration_s),
            StemDepth::Fine => Duration::from_secs_f64(6.0 * duration_s.max(0.0) + 120.0),
        })
    }
}

type ProgressFn = Arc<dyn Fn(f32) + Send + Sync>;

/// Stem-target provider backed by the sidecar. Cheap to clone-share via `Arc`.
pub struct StemSeparator {
    cfg: StemConfig,
    progress: Option<ProgressFn>,
    cancel: Arc<AtomicBool>,
}

impl StemSeparator {
    pub fn new(cfg: StemConfig) -> Self {
        StemSeparator {
            cfg,
            progress: None,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Progress callback (0..=1; only fires on a cache miss).
    pub fn with_progress(mut self, f: impl Fn(f32) + Send + Sync + 'static) -> Self {
        self.progress = Some(Arc::new(f));
        self
    }

    /// Setting this to true kills the running sidecar (process group) and fails the run with `Cancelled`.
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    pub fn config(&self) -> &StemConfig {
        &self.cfg
    }

    /// Separates `audio` (any rate; resampled to 44.1 kHz for the sidecar) or returns the cached stems.
    pub fn separate(&self, audio: &DecodedAudio, blake3: &str) -> Result<Entry, StemsError> {
        let cache = StemCache::new(&self.cfg.cache_dir);
        let key = StemCache::key(blake3, &self.cfg.cache_model(), &self.cfg.version);
        if let Some(e) = cache.get(&key) {
            return Ok(e);
        }
        let scratch = cache.scratch(&key)?;
        let r = self.run(audio, &scratch);
        match r {
            Ok(result) => {
                let bad = std::iter::once(("result", &result.version))
                    .chain(result.models.iter().map(|(k, m)| (k.as_str(), &m.version)))
                    .find(|(_, v)| **v != self.cfg.version);
                if let Some((what, v)) = bad {
                    let _ = std::fs::remove_dir_all(&scratch);
                    return Err(StemsError::Protocol(format!(
                        "sidecar reports version {v} ({what}) but {} is pinned",
                        self.cfg.version
                    )));
                }
                if self.cfg.depth == StemDepth::Fine && result.tree.is_empty() {
                    let _ = std::fs::remove_dir_all(&scratch);
                    return Err(StemsError::Protocol(
                        "fine cascade requested but the sidecar returned no tree (protocol 1 sidecar?)".into(),
                    ));
                }
                let e = cache.commit(&key, &scratch, &result);
                if e.is_err() {
                    let _ = std::fs::remove_dir_all(&scratch);
                }
                e
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&scratch);
                Err(e)
            }
        }
    }

    fn run(
        &self,
        audio: &DecodedAudio,
        scratch: &Path,
    ) -> Result<crate::client::SepResult, StemsError> {
        let input = resample(audio, SIDECAR_RATE).map_err(|e| StemsError::Io(e.to_string()))?;
        let wav = scratch.join("input.wav");
        write_f32_wav(&wav, &input)
            .map_err(|e| StemsError::Io(format!("{}: {e}", wav.display())))?;
        let out_dir = scratch.join("out");
        let req = Request {
            input_wav: wav,
            out_dir: out_dir.clone(),
            model: self.cfg.model.clone(),
            device: self.cfg.device.clone(),
            cascade: match self.cfg.depth {
                StemDepth::Fine => self.cfg.cascade.clone(),
                StemDepth::Coarse => None,
            },
            max_memory_gb: self.cfg.max_memory_gb,
        };
        let timeout = self.cfg.timeout_for(audio.duration_s());
        let mut report = |p: f32| {
            if let Some(f) = &self.progress {
                f(p)
            }
        };
        let mut r = run_sidecar(&self.cfg.command, &req, timeout, &mut report, &self.cancel)?;
        // Stems live under scratch/out; hoist them next to meta.json via commit().
        for p in r.stems.values_mut() {
            if p.is_relative() {
                *p = out_dir.join(&p);
            }
        }
        Ok(r)
    }
}

fn write_f32_wav(path: &Path, a: &DecodedAudio) -> Result<(), hound::Error> {
    let spec = hound::WavSpec {
        channels: a.channels as u16,
        sample_rate: a.sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(path, spec)?;
    for s in &a.samples {
        w.write_sample(*s)?;
    }
    w.finalize()
}

/// A sidecar stem name / tree path → (kind, is_fine). Coarse names have no '/'.
fn stem_kind(name: &str) -> Option<(StemKind, bool)> {
    Some((StemKind::from_path(name)?, name.contains('/')))
}

/// Bleed below which a stem counts as clean, and the presence range (level rel. mix) for [`stem_quality`].
const CLEAN_BLEED_DB: f32 = -20.0;
const PRESENT_DB: f32 = -30.0;
const ABSENT_DB: f32 = -50.0;
/// [`stem_quality_frames`]: a (window, band) cell of a stem counts as leakage when its siblings are at least this
/// much louder there (M076). Separator leakage sits 15-30 dB under its source; a genuine part that is merely
/// quieter than a sibling (backing under lead vocals, toms under kick and snare) sits within a few dB of it.
const LEAK_MARGIN_DB: f64 = 10.0;

/// Long-term ERB band powers of a stem relative to the mix loudness (linear).
fn band_power(p: &StemProfile) -> Vec<f64> {
    p.erb_rel_db
        .iter()
        .map(|s| 10f64.powf(f64::from(s.p50 + p.level_rel_mix_db.p50) / 10.0))
        .collect()
}

/// Presence of a stem from its level relative to the mix: the loud windows (p90) count, so a part that plays only
/// now and then (toms, crashes, backing vocals in the choruses) is present.
fn presence(stem: &StemProfile) -> f32 {
    ((stem.level_rel_mix_db.p90 - ABSENT_DB) / (PRESENT_DB - ABSENT_DB)).clamp(0.0, 1.0)
}

fn quality_of(bleed_db: f32, present: f32) -> StemQuality {
    let clean = (bleed_db / CLEAN_BLEED_DB).clamp(0.0, 1.0);
    StemQuality {
        bleed_db,
        confidence: clean * present,
    }
}

/// Bleed / confidence of `stem` given its siblings from long-term spectra only (see [`StemQuality`]). Coarse: a
/// quieter sibling sharing its bands (toms under kick and snare) reads as all bleed; [`stem_quality_frames`] is
/// what the provider uses.
pub fn stem_quality(stem: &StemProfile, siblings: &[&StemProfile]) -> StemQuality {
    let own = band_power(stem);
    let others: Vec<Vec<f64>> = siblings.iter().map(|s| band_power(s)).collect();
    let total: f64 = own.iter().sum();
    let dominated: f64 = own
        .iter()
        .enumerate()
        .filter(|&(b, &p)| others.iter().map(|o| o[b]).sum::<f64>() > p)
        .map(|(_, p)| p)
        .sum();
    let bleed_db = if total > 0.0 && dominated > 0.0 {
        ((10.0 * (dominated / total).log10()) as f32).max(LEVEL_FLOOR_DB)
    } else {
        LEVEL_FLOOR_DB
    };
    quality_of(bleed_db, presence(stem))
}

/// Per analysis window (the mix's gated ShortTerm windows), the stem's ERB band powers (linear, absolute).
pub type BandFrames = Vec<[f64; N_ERB]>;

/// Time-resolved bleed (M076): the share of the stem's energy in (window, ERB band) cells where its siblings
/// together are [`LEAK_MARGIN_DB`] louder, i.e. where the stem holds only a faint copy of them. Judging per window
/// keeps parts that play now and then (toms, backing vocals) from reading as bleed because a sibling is louder on
/// average. `frames` of the stem and of every sibling must cover the same windows.
pub fn stem_quality_frames(
    stem: &StemProfile,
    frames: &BandFrames,
    siblings: &[&BandFrames],
) -> StemQuality {
    let margin = 10f64.powf(LEAK_MARGIN_DB / 10.0);
    let (mut total, mut leak) = (0.0f64, 0.0f64);
    for (w, own) in frames.iter().enumerate() {
        for (b, &p) in own.iter().enumerate() {
            let others: f64 = siblings.iter().filter_map(|s| s.get(w)).map(|f| f[b]).sum();
            total += p;
            if others > p * margin {
                leak += p;
            }
        }
    }
    let bleed_db = if total > 0.0 && leak > 0.0 {
        ((10.0 * (leak / total).log10()) as f32).max(LEVEL_FLOOR_DB)
    } else {
        LEVEL_FLOOR_DB
    };
    quality_of(bleed_db, presence(stem))
}

/// Fills `quality` for every coarse and fine stem: coarse stems against the other coarse stems, fine stems against
/// their siblings under the same parent. With `frames` (per-window band powers of every stem) the time-resolved
/// [`stem_quality_frames`] is used, else the long-term [`stem_quality`].
pub fn fill_quality(t: &mut StemTargets, frames: Option<&BTreeMap<StemKind, BandFrames>>) {
    let mut q = BTreeMap::new();
    let mut one = |k: StemKind, p: &StemProfile, sib: Vec<(StemKind, &StemProfile)>| {
        let tf = frames.and_then(|f| {
            let own = f.get(&k)?;
            let s: Option<Vec<&BandFrames>> = sib.iter().map(|(o, _)| f.get(o)).collect();
            Some(stem_quality_frames(p, own, &s?))
        });
        let ps: Vec<&StemProfile> = sib.iter().map(|(_, p)| *p).collect();
        q.insert(k, tf.unwrap_or_else(|| stem_quality(p, &ps)));
    };
    for (k, p) in &t.stems {
        let sib = t
            .stems
            .iter()
            .filter(|(o, _)| *o != k)
            .map(|(o, p)| (*o, p))
            .collect();
        one(*k, p, sib);
    }
    for (k, p) in &t.fine {
        let sib = t
            .fine
            .iter()
            .filter(|(o, _)| *o != k && o.parent() == k.parent())
            .map(|(o, p)| (*o, p))
            .collect();
        one(*k, p, sib);
    }
    t.quality = q;
}

/// Loads a stem WAV at the analysis rate with the mix's channel count and length.
fn load_stem(path: &Path, like: &DecodedAudio) -> Result<DecodedAudio, StemsError> {
    let bytes =
        std::fs::read(path).map_err(|e| StemsError::Io(format!("{}: {e}", path.display())))?;
    let d = decode_bytes(bytes, Some("wav"))
        .map_err(|e| StemsError::Io(format!("{}: {e}", path.display())))?;
    let mut d = resample(&d, ANALYSIS_RATE).map_err(|e| StemsError::Io(e.to_string()))?;
    if d.channels != like.channels {
        d.samples = if like.channels == 1 {
            d.samples
                .chunks(d.channels)
                .map(|f| f.iter().sum::<f32>() / d.channels as f32)
                .collect()
        } else {
            d.samples.iter().flat_map(|&x| [x, x]).collect() // mono stem, stereo mix
        };
        d.channels = like.channels;
    }
    d.samples.resize(like.samples.len(), 0.0); // equal length so windows line up
    Ok(d)
}

/// The stem's analysis windows paired with the mix's gated windows in `range` (what [`stem_profile`] and
/// [`band_frames`] summarise).
fn paired<'a>(
    mix: &'a OfflineAnalysis,
    stem: &'a OfflineAnalysis,
    range: Option<(f64, f64)>,
) -> Vec<(&'a mix_core::Features, &'a mix_core::Features)> {
    let (s, e) = range.unwrap_or((0.0, mix.duration_s + 1.0));
    ProfileBuilder::new(mix)
        .windows(s, e)
        .into_iter()
        .filter_map(|m| {
            let i = stem
                .short_term
                .partition_point(|g| g.t_end_s < m.t_end_s - 1e-6);
            let g = stem
                .short_term
                .get(i)
                .filter(|g| (g.t_end_s - m.t_end_s).abs() < 1e-6)?;
            Some((m, g))
        })
        .collect()
}

/// The stem's absolute ERB band powers per mix window (for [`stem_quality_frames`]).
pub fn band_frames(
    mix: &OfflineAnalysis,
    stem: &OfflineAnalysis,
    range: Option<(f64, f64)>,
) -> BandFrames {
    paired(mix, stem, range)
        .into_iter()
        .map(|(_, g)| {
            let level = f64::from(g.loudness.short_term_lufs.max(DB_FLOOR));
            std::array::from_fn(|b| {
                let rel = g
                    .spectrum
                    .erb_mid_rel_db
                    .get(b)
                    .copied()
                    .unwrap_or(DB_FLOOR);
                10f64.powf((f64::from(rel) + level) / 10.0)
            })
        })
        .collect()
}

/// Per-stem statistics over the mix's gated windows in `range`.
pub fn stem_profile(
    mix: &OfflineAnalysis,
    stem: &OfflineAnalysis,
    range: Option<(f64, f64)>,
) -> Option<StemProfile> {
    let pairs = paired(mix, stem, range);
    if pairs.is_empty() {
        return None;
    }
    let st = |f: &dyn Fn(&mix_core::Features, &mix_core::Features) -> f32| {
        stat_of(pairs.iter().map(|(m, g)| f(m, g)))
    };
    let stereo = mix.channels == 2;
    Some(StemProfile {
        level_rel_mix_db: st(&|m, g| {
            (g.loudness.short_term_lufs - m.loudness.short_term_lufs).max(LEVEL_FLOOR_DB)
        }),
        erb_rel_db: (0..N_ERB)
            .map(|b| st(&|_, g| g.spectrum.erb_mid_rel_db[b]))
            .collect(),
        crest_db: std::array::from_fn::<Stat, N_BROAD, _>(|b| st(&|_, g| g.dynamics.crest_db[b])),
        width_db: if stereo {
            st(&|_, g| g.stereo.as_ref().map_or(DB_FLOOR, |x| x.width_db))
        } else {
            Stat::constant(DB_FLOOR)
        },
        onset_rate_hz: st(&|_, g| g.transients.onset_rate_hz),
    })
}

impl StemTargetProvider for StemSeparator {
    fn id(&self) -> String {
        let setup = if self.cfg.setup {
            format!("+setup{}", mix_core::setup::SETUP_SUMMARY_VERSION)
        } else {
            String::new()
        };
        format!(
            "stems-{}@{}{setup}",
            self.cfg.cache_model(),
            self.cfg.version
        )
    }

    fn stem_targets(&self, input: &StemInput<'_>) -> Result<Option<StemTargets>, String> {
        let entry = self
            .separate(input.audio, input.blake3)
            .map_err(|e| e.to_string())?;
        let cfg = AnalyserConfig::new(ANALYSIS_RATE, input.audio.channels);
        let range = input.focus.map(|s| (s.start_s, s.end_s));
        let mut stems = BTreeMap::new();
        let mut fine = BTreeMap::new();
        let mut setup = BTreeMap::new();
        let mut frames = BTreeMap::new();
        // M074: one tempo for every stem's delay note values (the mix has the clearest beat)
        let tempo = if self.cfg.setup {
            let ch: Vec<Vec<f32>> = (0..input.audio.channels.max(1))
                .map(|c| {
                    input
                        .audio
                        .samples
                        .iter()
                        .skip(c)
                        .step_by(input.audio.channels.max(1))
                        .copied()
                        .collect()
                })
                .collect();
            let r: Vec<&[f32]> = ch.iter().map(Vec::as_slice).collect();
            mix_setup::tempo::estimate(&mix_setup::util::mono(&r), ANALYSIS_RATE as f32)
                .map(|t| t.bpm)
        } else {
            None
        };
        for (name, path) in entry.stem_paths() {
            let Some((kind, is_fine)) = stem_kind(&name) else {
                continue;
            };
            // Stems are loaded and analysed one at a time (bounded memory with ~15 fine stems).
            let audio = load_stem(&path, input.audio).map_err(|e| e.to_string())?;
            let a = analyse_buffer(&audio.samples, &cfg, &OfflineOptions::default())
                .map_err(|e| e.to_string())?;
            if self.cfg.setup {
                setup.insert(
                    kind,
                    crate::setup::stem_setup(
                        &audio.samples,
                        audio.channels,
                        ANALYSIS_RATE as f32,
                        kind,
                        tempo,
                        input.sections,
                    ),
                );
            }
            if let Some(p) = stem_profile(input.analysis, &a, range) {
                frames.insert(kind, band_frames(input.analysis, &a, range));
                if is_fine {
                    fine.insert(kind, p);
                } else {
                    stems.insert(kind, p);
                }
            }
        }
        if stems.is_empty() {
            return Ok(None);
        }
        let mut tree: BTreeMap<StemKind, Vec<StemKind>> = BTreeMap::new();
        for (parent, kids) in &entry.meta.tree {
            let Some(pk) = StemKind::from_path(parent) else {
                continue; // the root ("") lists the coarse stems, already in `stems`
            };
            let mut ks: Vec<StemKind> = kids
                .iter()
                .filter_map(|c| StemKind::from_path(c))
                .filter(|k| fine.contains_key(k))
                .collect();
            ks.sort();
            ks.dedup();
            if !ks.is_empty() {
                tree.insert(pk, ks);
            }
        }
        let mut targets = StemTargets {
            model: format!("{}@{}", entry.meta.model, entry.meta.version),
            stems,
            masking: Vec::new(),
            fine,
            tree,
            quality: BTreeMap::new(),
            failed: entry.meta.failed.clone(),
            setup,
        };
        targets.masking = stem_masking(&targets);
        if !targets.fine.is_empty() || self.cfg.depth == StemDepth::Fine {
            fill_quality(&mut targets, Some(&frames));
        }
        // only stems that made it into the targets; confidences scaled by their bleed
        let keep: Vec<StemKind> = targets
            .stems
            .keys()
            .chain(targets.fine.keys())
            .copied()
            .collect();
        targets.setup.retain(|k, _| keep.contains(k));
        crate::setup::apply_bleed(&mut targets.setup, &targets.quality);
        Ok(Some(targets))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stem profile with a flat long-term spectrum at `level` (dB rel. mix) and `p90` loud windows.
    fn profile(level: f32, p90: f32) -> StemProfile {
        StemProfile {
            level_rel_mix_db: Stat {
                p10: level - 10.0,
                p50: level,
                p90,
            },
            erb_rel_db: vec![Stat::constant(-16.0); N_ERB],
            crest_db: [Stat::constant(12.0); N_BROAD],
            width_db: Stat::constant(DB_FLOOR),
            onset_rate_hz: Stat::constant(2.0),
        }
    }

    /// M076 (real stems): toms that play in 2 windows of 10, under a kick that is louder on average, were read as
    /// all bleed (confidence 0) from the long-term spectra; per window they own their fills. A stem that is only a
    /// faint copy of its sibling everywhere still reads as bleed.
    #[test]
    fn sparse_quieter_part_is_not_bleed_but_a_faint_copy_is() {
        let kick: BandFrames = (0..10).map(|_| [1.0; N_ERB]).collect();
        let toms: BandFrames = (0..10)
            .map(|w| {
                if w == 3 || w == 7 {
                    [2.0; N_ERB]
                } else {
                    [0.005; N_ERB]
                }
            })
            .collect();
        let copy: BandFrames = kick.iter().map(|f| f.map(|p| p * 0.01)).collect();
        let (tp, kp) = (profile(-18.0, -10.0), profile(-8.0, -6.0));
        // the long-term view: kick louder in every band → all bleed
        assert!(stem_quality(&tp, &[&kp]).confidence < 0.05);
        let q = stem_quality_frames(&tp, &toms, &[&kick]);
        assert!(q.bleed_db < -15.0 && q.confidence > 0.7, "{q:?}");
        let c = stem_quality_frames(&tp, &copy, &[&kick]);
        assert!(c.bleed_db > -1.0 && c.confidence < 0.05, "{c:?}");
        // a part within a few dB of its sibling (backing under lead vocals) is not leakage
        let backing: BandFrames = kick.iter().map(|f| f.map(|p| p * 0.5)).collect();
        assert!(stem_quality_frames(&tp, &backing, &[&kick]).confidence > 0.9);
    }

    /// Presence uses the loud windows: a crash stem that is quiet at the median but clear when it plays is present.
    #[test]
    fn presence_from_loud_windows() {
        assert!(presence(&profile(-39.0, -23.0)) > 0.99);
        assert!(presence(&profile(-60.0, -55.0)) == 0.0);
    }
}
