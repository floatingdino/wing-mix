//! Setup feedback in the daemon (M075): turns the strip taps' audio into [`ChannelCapture`]s, runs
//! [`mix_engine::setup::report`] against the reference's stems and keeps the user's dismissals.
//!
//! The pieces are free functions so that the daemon (live strip taps, `setup_compute`) and `wing-mix-cli
//! setup-report` (offline multitrack) share one path:
//!
//! 1. [`measure`]: per strip, mix-sources picks the role (name + descriptor of the audio) and
//!    [`mix_engine::setup::capture`] measures it. This is the heavy step; the daemon runs it on a job thread.
//! 2. [`assemble`]: console state + remit + the reference's `StemTargets` → [`SetupReport`] (fast, engine thread).
//! 3. [`report_json`]: the wire form (`setup_get`), with the report's items marked dismissed/applied.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mix_core::ids::StripId;
use mix_core::StemTargets;
use mix_engine::control::remit_context;
use mix_engine::plan::{ConsoleState, Remit};
use mix_engine::setup::{
    capture, report, show_report, AdviceKind, CaptureTap, ChannelCapture, SetupConfig, SetupInput,
    SetupReport, ShowInput, ShowReport, ShowSong,
};
use mix_knowledge::KnowledgeBase;
use mix_sim::{Multitrack, SimConfig, SimSurface, Track};
use mix_sources::{Descriptor, Identifier, SourceType, StripInput};
use mix_stems::{installed_info, Profile, SidecarCommand, StemConfig};
use mix_surface::remit::{Policy, RemitSession};
use mix_surface::{Role, Surface};
use serde_json::{json, Value};

use crate::status::atomic_write;

/// Default length of a live capture (s of strip-tap audio kept for the measurement).
pub const DEFAULT_CAPTURE_S: f64 = 8.0;
/// Shortest capture worth measuring (s).
pub const MIN_CAPTURE_S: f64 = 2.0;
/// A strip whose capture peaks below this is treated as silent (not measured). -60 dBFS: an unused or muted input's
/// hiss (M076: a muted talkback mic peaking at -73 dBFS got "trim up 66 dB").
const SILENT_PEAK: f32 = 1.0e-3; // -60 dBFS
/// Persisted dismissals.
pub const DISMISSED_FILE: &str = "setup-dismissed.json";
/// The install command the GUI/CLI point at for the fine profile.
pub const FINE_INSTALL: &str = "tools/stems/install.sh --profile fine --approved";

/// The command that refreshes the installed sidecar code (M085); weights already present are not downloaded again.
pub fn update_command(profile: Profile, model: &str) -> String {
    match (profile, model) {
        (Profile::Fine, "fine") | (Profile::Coarse, "htdemucs") => {
            format!(
                "tools/stems/install.sh --profile {} --approved",
                profile_name(profile)
            )
        }
        (Profile::Fine, m) => {
            format!("tools/stems/install.sh --profile fine --cascade {m} --approved")
        }
        (Profile::Coarse, m) => {
            format!("tools/stems/install.sh --profile coarse --model {m} --approved")
        }
    }
}

fn profile_name(p: Profile) -> &'static str {
    if p == Profile::Fine {
        "fine"
    } else {
        "coarse"
    }
}

/// Test hook: when set to the `tools/stems` directory, stems run through the stdlib mock sidecar
/// (`WINGMIX_STEMS_BACKEND=mock`, the fine cascade, no weights) instead of the installed uv sidecar.
pub const MOCK_ENV: &str = "WINGMIX_STEMS_MOCK_DIR";
/// With [`MOCK_ENV`]: `coarse` runs the 4-stem mock (fast), anything else the fine cascade.
pub const MOCK_PROFILE_ENV: &str = "WINGMIX_STEMS_MOCK_PROFILE";

/// The stem separation config for `state_dir`: the installed sidecar (fine or coarse per the install marker), or
/// the mock sidecar when [`MOCK_ENV`] is set. `Err(reason)`: not installed.
pub fn stem_config(state_dir: &Path) -> Result<StemConfig, String> {
    if let Some(dir) = std::env::var_os(MOCK_ENV) {
        let cmd = SidecarCommand::custom("python3", vec!["-m".into(), "wingmix_stems".into()])
            .with_cwd(PathBuf::from(dir))
            .with_env("WINGMIX_STEMS_BACKEND", "mock");
        let cache = state_dir.join("stems-cache");
        let mut c = if std::env::var(MOCK_PROFILE_ENV).is_ok_and(|v| v == "coarse") {
            StemConfig::coarse(cmd, cache, "htdemucs", "mock-1")
        } else {
            StemConfig::fine(cmd, cache, "fine")?
        };
        c.version = "mock-1".into();
        c.timeout = Some(std::time::Duration::from_secs(120));
        return Ok(c);
    }
    StemConfig::from_state_dir(state_dir)
}

/// What stem separation the machine offers (`setup_get.stems`, `status.setup.stems`).
pub fn stems_info(state_dir: &Path) -> Value {
    if std::env::var_os(MOCK_ENV).is_some() {
        let fine = std::env::var(MOCK_PROFILE_ENV).map_or(true, |v| v != "coarse");
        return json!({"installed": true, "profile": if fine { "fine" } else { "coarse" }, "fine": fine,
            "model": "mock", "mock": true, "stale": false, "install": FINE_INSTALL});
    }
    match installed_info(state_dir) {
        Some(i) => {
            let fine = i.profile == Profile::Fine;
            let stale = i.is_stale();
            let update = update_command(i.profile, &i.model);
            let mut hint = (!fine).then(|| {
                "Only the coarse 4-stem profile is installed: drums are not split into kick/snare/toms/cymbals, \
                 vocals not into lead/backing. Install the fine profile (about 1.3 GB, see docs/research/stems-fine.md)."
                    .to_string()
            });
            if stale {
                let s = format!(
                    "The installed stem sidecar is older than this build, so separation may run old, slower code. \
                     Refresh it with `{update}` (no downloads are needed when the weights are present)."
                );
                hint = Some(hint.map_or(s.clone(), |h| format!("{s} {h}")));
            }
            json!({
                "installed": true,
                "profile": if fine { "fine" } else { "coarse" },
                "fine": fine,
                "model": i.model,
                "install": FINE_INSTALL,
                "stale": stale,
                "update": stale.then_some(update),
                "hint": hint,
            })
        }
        None => json!({
            "installed": false,
            "profile": null,
            "fine": false,
            "stale": false,
            "install": FINE_INSTALL,
            "hint": "No stem separation is installed, so a reference cannot be split into instruments. Install the fine \
                     profile with `tools/stems/install.sh --profile fine --approved` (downloads about 1.3 GB of weights, \
                     see docs/research/stems-fine.md); setup feedback is limited to gain staging until then.",
        }),
    }
}

/// The reference's stem tree for the GUI: every stem the separation kept (coarse and fine) with its parent, quality
/// and whether setup measurements exist for it; plus failed cascade passes.
pub fn stem_tree(t: &StemTargets) -> Value {
    use mix_core::StemKind;
    let mut stems = Vec::new();
    for k in StemKind::ALL {
        let coarse = t.stems.contains_key(&k);
        let fine = t.fine.contains_key(&k);
        if !coarse && !fine {
            continue;
        }
        let q = t.quality.get(&k);
        stems.push(json!({
            "stem": format!("{k:?}"),
            "path": k.path(),
            "parent": k.parent().filter(|_| fine).map(|p| format!("{p:?}")),
            "fine": fine,
            "confidence": t.confidence(k),
            "bleed_db": q.map(|q| q.bleed_db),
            "measured": t.setup.contains_key(&k),
        }));
    }
    json!({
        "model": t.model,
        "depth": if t.fine.is_empty() { "coarse" } else { "fine" },
        "stems": stems,
        "failed": t.failed,
    })
}

/// Role (mix-sources id, e.g. `kick`) of one strip from its name and, when there is audio, its descriptor (no
/// show-level decisions: [`measure`] classifies all strips together).
pub fn classify_role(
    kb: &'static KnowledgeBase,
    name: &str,
    audio: Option<(&[f32], u32)>,
) -> Option<String> {
    let mut input = StripInput::named(name);
    if let Some((a, sr)) = audio {
        if let Ok(d) = Descriptor::from_mono(a, sr) {
            input = input.with_descriptor(d);
        }
    }
    Identifier::new(kb)
        .classify(&input)
        .source()
        .map(|s| s.id().to_string())
}

/// Per-strip role overrides (mix-sources source types set by the user, M079).
pub type RoleOverrides = BTreeMap<StripId, SourceType>;

/// Measure strips' audio. `audio`: (strip, mono samples); `names`: strip → name; `overrides`: roles the user set
/// (they always win). Silent strips are skipped (and said so in the notes). The roles are decided for all strips
/// together (mix-sources `Identifier::classify_show`: name + descriptor + pitch cues of each strip, then lead vs
/// backing across the vocal channels) and carried with their confidence. `progress` gets 0..1.
#[allow(clippy::too_many_arguments)]
pub fn measure(
    kb: &'static KnowledgeBase,
    audio: &[(StripId, Vec<f32>)],
    names: &BTreeMap<StripId, String>,
    sample_rate: u32,
    tap: CaptureTap,
    tempo_bpm: Option<f32>,
    overrides: &RoleOverrides,
    mut progress: impl FnMut(f64),
) -> (Vec<ChannelCapture>, Vec<String>) {
    let mut notes = Vec::new();
    let n = audio.len().max(1) as f64;
    // pass 1: which strips are usable, and what is on each (descriptor + pitch cues: ~20 % of the work)
    let mut kept: Vec<(usize, String)> = Vec::new();
    let mut inputs: Vec<StripInput> = Vec::new();
    for (i, (id, a)) in audio.iter().enumerate() {
        progress(0.2 * i as f64 / n);
        let name = names.get(id).cloned().unwrap_or_else(|| id.to_string());
        let peak = a.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        if (a.len() as f64) < MIN_CAPTURE_S * sample_rate as f64 {
            notes.push(format!(
                "{name}: only {:.1} s captured, skipped",
                a.len() as f64 / sample_rate as f64
            ));
            continue;
        }
        if peak < SILENT_PEAK {
            notes.push(format!(
                "{name}: silent during the capture (peak {:.0} dBFS), skipped",
                20.0 * peak.max(1e-9).log10()
            ));
            continue;
        }
        let mut input = StripInput::named(name.clone());
        input.id = Some(id.clone());
        if let Ok(d) = Descriptor::from_mono(a, sample_rate) {
            input = input.with_descriptor(d);
        }
        inputs.push(input);
        kept.push((i, name));
    }
    let mut ident = Identifier::new(kb);
    ident.load_overrides(overrides.clone());
    let cls = ident.classify_show(&inputs);
    // pass 2: measure each strip as its role
    let mut out = Vec::new();
    let m = kept.len().max(1) as f64;
    for (k, (((i, name), c), input)) in kept.into_iter().zip(cls).zip(inputs).enumerate() {
        progress(0.2 + 0.8 * k as f64 / m);
        let (id, a) = &audio[i];
        let role = c.source().map(|s| s.id().to_string());
        let summary = capture(
            &[a.as_slice()],
            sample_rate as f32,
            role.as_deref().unwrap_or(&name),
            tempo_bpm,
        );
        out.push(ChannelCapture {
            strip: id.clone(),
            name,
            role_confidence: role.as_ref().map(|_| c.confidence()),
            role_overridden: c.overridden,
            role_notes: c.notes.clone(),
            source: role,
            descriptor: input.descriptor,
            tap,
            summary,
            wet: None,
            section: None,
        });
    }
    progress(1.0);
    (out, notes)
}

/// The measured roles for the wire (`setup_get.report.measured`, `setup_roles`): `{strip, name, role, confidence,
/// overridden, notes}`.
pub fn measured_roles(caps: &[ChannelCapture]) -> Vec<Value> {
    caps.iter()
        .map(|c| {
            json!({
                "strip": c.strip,
                "name": c.name,
                "role": c.source,
                "confidence": c.role_confidence,
                "confident": c.role_confident(),
                "overridden": c.role_overridden,
                "notes": c.role_notes,
            })
        })
        .collect()
}

/// Two roles measure a capture the same way (same `mix_setup` instrument, or lead ↔ backing vocal): a change
/// between them needs no new measurement.
pub fn measures_same(a: &str, b: &str) -> bool {
    use mix_setup::Instrument as I;
    let (a, b) = (I::from_role(a), I::from_role(b));
    let vocal = |i: I| matches!(i, I::LeadVocal | I::BackingVocal);
    a == b || (vocal(a) && vocal(b))
}

/// Decide the roles again over a whole show (M081): every song's channels, as measured, classified together
/// ([`Identifier::classify_shows`]: lead vs backing from every song's pitch cues pooled per strip). A role that
/// changes the measurement (not [`measures_same`]) is left as measured, with a note. Captures without a
/// descriptor (older measurements) keep their roles.
pub fn show_roles(
    kb: &'static KnowledgeBase,
    songs: &mut [Vec<ChannelCapture>],
    overrides: &RoleOverrides,
) {
    if songs.len() < 2 {
        return;
    }
    let inputs: Vec<Vec<StripInput>> = songs
        .iter()
        .map(|caps| {
            caps.iter()
                .map(|c| {
                    let mut s = StripInput::named(c.name.clone());
                    s.id = Some(c.strip.clone());
                    s.descriptor = c.descriptor.clone();
                    s
                })
                .collect()
        })
        .collect();
    let mut ident = Identifier::new(kb);
    ident.load_overrides(overrides.clone());
    let cls = ident.classify_shows(&inputs);
    for (caps, cls) in songs.iter_mut().zip(cls) {
        for (c, k) in caps.iter_mut().zip(cls) {
            if c.descriptor.is_none() {
                continue;
            }
            let role = k.source().map(|s| s.id().to_string());
            let old = c.source.clone().unwrap_or_else(|| c.name.clone());
            match &role {
                Some(r) if *r != old && !measures_same(&old, r) => {
                    c.role_notes.push(format!(
                        "over the whole show this channel reads as {r}; measured as {old} in this song"
                    ));
                }
                _ => {
                    if role.is_some() {
                        c.source = role.clone();
                    }
                    c.role_confidence = role.as_ref().map(|_| k.confidence());
                    c.role_overridden = k.overridden;
                    c.role_notes = k.notes.clone();
                }
            }
        }
    }
}

/// User-set channel roles per console + scene (`<state>/setup-roles.json`, M079): `{"<key>": {"input.28":
/// "keys_synth"}}`. Persisted with the show like the dismissals; applied at every setup measurement.
#[derive(Debug, Default)]
pub struct RoleOverrideStore {
    path: Option<PathBuf>,
    map: BTreeMap<String, BTreeMap<String, String>>,
}

/// File of [`RoleOverrideStore`].
pub const ROLES_FILE: &str = "setup-roles.json";

impl RoleOverrideStore {
    pub fn load(state_dir: &Path) -> Self {
        let path = state_dir.join(ROLES_FILE);
        let map = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        RoleOverrideStore {
            path: Some(path),
            map,
        }
    }

    /// The overrides of `key` (entries that no longer parse are skipped).
    pub fn get(&self, key: &str) -> RoleOverrides {
        self.map
            .get(key)
            .map(|m| {
                m.iter()
                    .filter_map(|(s, r)| Some((StripId::parse(s)?, SourceType::from_id(r)?)))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Set (`Some`) or clear (`None`) one strip's role; returns the previous override.
    pub fn set(
        &mut self,
        key: &str,
        strip: &StripId,
        role: Option<SourceType>,
    ) -> Option<SourceType> {
        let e = self.map.entry(key.to_string()).or_default();
        let prev = match role {
            Some(r) => e.insert(strip.to_string(), r.id().to_string()),
            None => e.remove(&strip.to_string()),
        };
        if e.is_empty() {
            self.map.remove(key);
        }
        if let (Some(p), Ok(s)) = (&self.path, serde_json::to_vec_pretty(&self.map)) {
            let _ = atomic_write(p, &s);
        }
        prev.and_then(|r| SourceType::from_id(&r))
    }
}

/// Parse a role id for an override (`keys_synth`, `lead_vocal`...; `null`/`auto` clears). The error lists the ids.
pub fn parse_role(role: Option<&str>) -> Result<Option<SourceType>, String> {
    match role {
        None | Some("auto") | Some("") => Ok(None),
        Some(r) => SourceType::from_id(r).map(Some).ok_or_else(|| {
            format!(
                "unknown role `{r}` (one of: {})",
                SourceType::ALL.map(|t| t.id()).join(", ")
            )
        }),
    }
}

/// Console + remit + reference stems → the report. `roles`: the confirmed roles of the console (remit context).
pub fn assemble(
    kb: &'static KnowledgeBase,
    reference: Option<&StemTargets>,
    channels: &[ChannelCapture],
    surface: &dyn Surface,
    policy: &Policy,
    roles: &BTreeMap<StripId, Role>,
    cfg: &SetupConfig,
) -> Result<SetupReport, String> {
    let state = ConsoleState::capture(surface).map_err(|e| format!("console state: {e}"))?;
    let ctx = remit_context(policy, surface, roles).map_err(|e| format!("remit: {e}"))?;
    let session = RemitSession::default();
    Ok(report(
        &SetupInput {
            reference,
            channels,
            state: &state,
            remit: Remit {
                policy,
                ctx: &ctx,
                session: &session,
            },
        },
        kb,
        cfg,
    ))
}

/// The planner moves for the chosen items, split within the safety per-move gain limits (the form the gate takes).
pub fn apply_moves(
    report: &SetupReport,
    ids: &[&str],
    surface: &dyn Surface,
    policy: &Policy,
    roles: &BTreeMap<StripId, Role>,
) -> Result<Vec<mix_engine::plan::PlannedMove>, String> {
    let state = ConsoleState::capture(surface).map_err(|e| format!("console state: {e}"))?;
    let ctx = remit_context(policy, surface, roles).map_err(|e| format!("remit: {e}"))?;
    let session = RemitSession::default();
    let remit = Remit {
        policy,
        ctx: &ctx,
        session: &session,
    };
    Ok(report.moves_within_limits(
        Some(ids),
        &state,
        &remit,
        &mix_actuator::SafetyConfig::default(),
    ))
}

/// One computed report plus what the user did with it.
#[derive(Clone, Debug)]
pub struct Computed {
    pub report: SetupReport,
    pub computed_unix: f64,
    /// Reference label the report compares with.
    pub reference: Option<String>,
    /// Strips measured, with their roles ([`measured_roles`]: strip, name, role, confidence, overridden, notes).
    pub measured: Vec<Value>,
    /// Notes from the capture (skipped strips).
    pub notes: Vec<String>,
    /// Ids queued through `setup_apply` since this report was computed.
    pub applied: BTreeSet<String>,
}

/// The wire form of a report: the engine's report, `counts`, and per-item `dismissed` / `applied` flags.
pub fn report_json(c: &Computed, dismissed: &BTreeSet<String>) -> Value {
    let mut rep = serde_json::to_value(&c.report).unwrap_or(Value::Null);
    let mark = |items: &mut Value| {
        if let Some(a) = items.as_array_mut() {
            for it in a {
                let id = it["id"].as_str().unwrap_or_default().to_string();
                it["dismissed"] = json!(dismissed.contains(&id));
                it["applied"] = json!(c.applied.contains(&id));
            }
        }
    };
    for sec in ["channels", "fx"] {
        if let Some(list) = rep[sec].as_array_mut() {
            for e in list {
                mark(&mut e["items"]);
            }
        }
    }
    let mut notes = c.report.notes.clone();
    notes.extend(c.notes.iter().cloned());
    rep["notes"] = json!(notes);
    rep["counts"] = counts(&c.report, dismissed);
    rep["computed_unix"] = json!(c.computed_unix);
    rep["reference"] = json!(c.reference);
    rep["measured"] = json!(c.measured);
    rep
}

/// `{items, actuatable, advisory, dismissed, channels}` (undismissed items are `open`).
pub fn counts(r: &SetupReport, dismissed: &BTreeSet<String>) -> Value {
    let items: Vec<_> = r.items().collect();
    let open: Vec<_> = items
        .iter()
        .filter(|i| !dismissed.contains(&i.id))
        .collect();
    json!({
        "items": items.len(),
        "open": open.len(),
        "actuatable": open.iter().filter(|i| i.actuation.is_actuatable()).count(),
        "advisory": open.iter().filter(|i| !i.actuation.is_actuatable()).count(),
        "dismissed": items.len() - open.len(),
        "channels": r.channels.len(),
        "fx": r.fx.len(),
    })
}

/// Dismissed item ids per console + scene (`<state>/setup-dismissed.json`).
#[derive(Debug, Default)]
pub struct DismissStore {
    path: Option<PathBuf>,
    map: BTreeMap<String, BTreeSet<String>>,
}

impl DismissStore {
    pub fn load(state_dir: &Path) -> Self {
        let path = state_dir.join(DISMISSED_FILE);
        let map = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        DismissStore {
            path: Some(path),
            map,
        }
    }

    pub fn get(&self, key: &str) -> BTreeSet<String> {
        self.map.get(key).cloned().unwrap_or_default()
    }

    pub fn set(&mut self, key: &str, id: &str, dismissed: bool) {
        let e = self.map.entry(key.to_string()).or_default();
        if dismissed {
            e.insert(id.to_string());
        } else {
            e.remove(id);
        }
        if let (Some(p), Ok(s)) = (&self.path, serde_json::to_vec_pretty(&self.map)) {
            let _ = atomic_write(p, &s);
        }
    }

    pub fn clear(&mut self, key: &str) {
        self.map.remove(key);
        if let (Some(p), Ok(s)) = (&self.path, serde_json::to_vec_pretty(&self.map)) {
            let _ = atomic_write(p, &s);
        }
    }
}

// -------------------------------------------------------------------------------------------------------------
// Offline (multitrack recording) path for the CLI

/// Load a multitrack recording: a directory of WAV files (one strip per file, mono or stereo = mono mix; names are
/// the file stems; files sorted by name) or one multichannel WAV (`CH n`).
pub fn load_multitrack(path: &Path) -> Result<(Multitrack, Vec<String>), String> {
    let read = |p: &Path| mix_capture::wav::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let mut tracks: Vec<Track> = Vec::new();
    let mut names = Vec::new();
    let mut sr = 0u32;
    if path.is_dir() {
        let mut files: Vec<PathBuf> = std::fs::read_dir(path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("wav")))
            .collect();
        files.sort();
        for f in files {
            let w = read(&f)?;
            if sr != 0 && w.sample_rate != sr {
                return Err(format!(
                    "{}: {} Hz, the others are {sr} Hz",
                    f.display(),
                    w.sample_rate
                ));
            }
            sr = w.sample_rate;
            let ch = w.channels.max(1);
            let audio: Vec<f32> = w
                .samples
                .chunks_exact(ch)
                .map(|f| f.iter().sum::<f32>() / ch as f32)
                .collect();
            let n = tracks.len() as u8 + 1;
            tracks.push(Track {
                name: format!("CH {n}"),
                channel: n,
                usb: n,
                audio,
            });
            names.push(
                f.file_stem()
                    .map_or_else(|| format!("CH {n}"), |s| s.to_string_lossy().into_owned()),
            );
        }
    } else {
        let w = read(path)?;
        sr = w.sample_rate;
        for c in 0..w.channels {
            let n = c as u8 + 1;
            tracks.push(Track {
                name: format!("CH {n}"),
                channel: n,
                usb: n,
                audio: w
                    .samples
                    .iter()
                    .skip(c)
                    .step_by(w.channels)
                    .copied()
                    .collect(),
            });
            names.push(format!("CH {n}"));
        }
    }
    if tracks.is_empty() {
        return Err(format!("{}: no WAV tracks found", path.display()));
    }
    if tracks.len() > 40 {
        return Err(format!(
            "{}: {} tracks (at most 40)",
            path.display(),
            tracks.len()
        ));
    }
    Ok((
        Multitrack {
            sample_rate: sr,
            tracks,
        },
        names,
    ))
}

/// A sim console with the multitrack's channel names and `scene` (`factory`, `reference`, `degraded` or a `.snap`
/// path) as the console state the report reads.
pub fn sim_console(
    mt: &Multitrack,
    names: &[String],
    scene: Option<&str>,
) -> Result<Arc<SimSurface>, String> {
    sim_console_named(names, mt.sample_rate, scene)
}

/// [`sim_console`] from the channel names alone (one strip per name).
pub fn sim_console_named(
    names: &[String],
    sample_rate: u32,
    scene: Option<&str>,
) -> Result<Arc<SimSurface>, String> {
    let snap = match scene {
        Some(p) if p.ends_with(".snap") => {
            Some(std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?)
        }
        _ => None,
    };
    let sim = SimSurface::new(SimConfig {
        channels: names.len() as u8,
        sample_rate,
        scene: snap,
        ..SimConfig::default()
    })?;
    for (i, n) in names.iter().enumerate() {
        sim.set_wing(&format!("ch/{}/name", i + 1), n)?;
    }
    match scene {
        None | Some("factory") => {}
        Some(p) if p.ends_with(".snap") => {}
        Some("reference") => mix_sim::scenes::apply(&sim, &mix_sim::scenes::reference_scene())
            .map_err(|e| format!("scene: {e}"))?,
        Some("degraded") => mix_sim::scenes::apply(&sim, &mix_sim::scenes::degraded_scene())
            .map_err(|e| format!("scene: {e}"))?,
        Some(o) => {
            return Err(format!(
                "unknown scene `{o}` (factory, reference, degraded or a .snap path)"
            ))
        }
    }
    Ok(Arc::new(sim))
}

/// Resolve `--role SPEC=ROLE` arguments against the strips: SPEC is a strip id (`input.13`), a strip number
/// (`13`) or a strip name (case-insensitive: `VOX 2`, or a multitrack file's name such as `28`; a name wins over a
/// number). ROLE is a mix-sources id (`keys_synth`, `lead_vocal`, `backing_vocal`...) or `auto`.
pub fn parse_role_args(
    args: &[String],
    names: &BTreeMap<StripId, String>,
) -> Result<RoleOverrides, String> {
    let mut out = RoleOverrides::new();
    for a in args {
        let (spec, role) = a
            .split_once('=')
            .ok_or_else(|| format!("--role `{a}`: expected STRIP=ROLE (e.g. 28=keys_synth)"))?;
        let spec = spec.trim();
        let by_name: Vec<&StripId> = names
            .iter()
            .filter(|(_, n)| n.eq_ignore_ascii_case(spec))
            .map(|(id, _)| id)
            .collect();
        let id = match by_name.as_slice() {
            [one] => (*one).clone(),
            [] => StripId::parse(spec)
                .or_else(|| spec.parse::<u32>().ok().map(|n| StripId::new("input", n)))
                .filter(|id| names.contains_key(id))
                .ok_or_else(|| format!("--role `{a}`: no strip `{spec}`"))?,
            _ => return Err(format!("--role `{a}`: several strips are named `{spec}`")),
        };
        match parse_role(Some(role.trim())).map_err(|e| format!("--role `{a}`: {e}"))? {
            Some(r) => {
                out.insert(id, r);
            }
            None => {
                out.remove(&id);
            }
        }
    }
    Ok(out)
}

/// Offline report: the multitrack recording (pre-processing audio, [`CaptureTap::Input`]) against a reference's
/// stems, with the console state of `scene`. `roles`: `--role SPEC=ROLE` overrides ([`parse_role_args`]). Returns
/// the measured channels (`--measurements`) and the report.
pub fn offline_report(
    kb: &'static KnowledgeBase,
    reference: Option<&StemTargets>,
    multitrack: &Path,
    scene: Option<&str>,
    scrutiny: f32,
    roles: &[String],
    mut progress: impl FnMut(f64),
) -> Result<(Vec<ChannelCapture>, Computed), String> {
    let (mt, names) = load_multitrack(multitrack)?;
    let sim = sim_console(&mt, &names, scene)?;
    let surface: Arc<dyn Surface> = sim;
    let strip_names: BTreeMap<StripId, String> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (StripId::new("input", i as u32 + 1), n.clone()))
        .collect();
    let overrides = parse_role_args(roles, &strip_names)?;
    let sample_rate = mt.sample_rate;
    // moved, not cloned: a 25-track, 5-minute recording is ~1.4 GB of f32 (M076)
    let audio: Vec<(StripId, Vec<f32>)> = mt
        .tracks
        .into_iter()
        .enumerate()
        .map(|(i, t)| (StripId::new("input", i as u32 + 1), t.audio))
        .collect();
    let (chans, notes) = measure(
        kb,
        &audio,
        &strip_names,
        sample_rate,
        CaptureTap::Input,
        None,
        &overrides,
        &mut progress,
    );
    let policy = crate::daemon::default_policy_for("sim")?;
    let cfg = SetupConfig {
        scrutiny,
        ..Default::default()
    };
    let rep = assemble(
        kb,
        reference,
        &chans,
        &*surface,
        &policy,
        &BTreeMap::new(),
        &cfg,
    )?;
    let computed = Computed {
        report: rep,
        computed_unix: crate::status::unix_now(),
        reference: None,
        measured: measured_roles(&chans),
        notes,
        applied: BTreeSet::new(),
    };
    Ok((chans, computed))
}

/// One song of an offline show: its reference's stems and the multitrack recorded while it played.
pub struct OfflineSong {
    pub label: String,
    pub reference: Option<StemTargets>,
    pub multitrack: PathBuf,
}

/// A computed show report (M081): the show's advice, each song's own report and the per-aspect spreads.
#[derive(Clone, Debug)]
pub struct ShowComputed {
    pub show: ShowReport,
    pub computed_unix: f64,
    /// Per song: (label, measured roles, capture notes), in song order.
    pub songs: Vec<(String, Vec<Value>, Vec<String>)>,
    pub applied: BTreeSet<String>,
}

/// Console + remit + every song's stems and captures → the show report ([`show_report`]).
pub fn assemble_show(
    kb: &'static KnowledgeBase,
    songs: &[(String, Option<&StemTargets>, &[ChannelCapture])],
    surface: &dyn Surface,
    policy: &Policy,
    roles: &BTreeMap<StripId, Role>,
    cfg: &SetupConfig,
) -> Result<ShowReport, String> {
    let state = ConsoleState::capture(surface).map_err(|e| format!("console state: {e}"))?;
    let ctx = remit_context(policy, surface, roles).map_err(|e| format!("remit: {e}"))?;
    let session = RemitSession::default();
    let list: Vec<ShowSong<'_>> = songs
        .iter()
        .map(|(l, r, c)| ShowSong {
            label: l,
            reference: *r,
            channels: c,
        })
        .collect();
    Ok(show_report(
        &ShowInput {
            songs: &list,
            state: &state,
            remit: Remit {
                policy,
                ctx: &ctx,
                session: &session,
            },
        },
        kb,
        cfg,
    ))
}

/// Offline show report (M081, `setup-report` with several references): each song's multitrack measured as in
/// [`offline_report`] (one recording in memory at a time), strips matched across songs by name (the first song's
/// order, new names appended), the roles decided again over the whole show ([`show_roles`]), then
/// [`assemble_show`]. Returns every song's measured channels and the show.
pub fn offline_show_report(
    kb: &'static KnowledgeBase,
    songs: &[OfflineSong],
    scene: Option<&str>,
    scrutiny: f32,
    roles: &[String],
    mut progress: impl FnMut(usize, f64),
) -> Result<(Vec<Vec<ChannelCapture>>, ShowComputed), String> {
    let mut names: Vec<String> = Vec::new();
    let mut sample_rate = 48_000;
    let mut caps: Vec<Vec<ChannelCapture>> = Vec::new();
    let mut notes: Vec<Vec<String>> = Vec::new();
    let mut overrides = RoleOverrides::new();
    for (si, song) in songs.iter().enumerate() {
        let (mt, song_names) = load_multitrack(&song.multitrack)?;
        sample_rate = mt.sample_rate;
        let ids: Vec<StripId> = song_names
            .iter()
            .map(|n| {
                let i = names.iter().position(|x| x == n).unwrap_or_else(|| {
                    names.push(n.clone());
                    names.len() - 1
                });
                StripId::new("input", i as u32 + 1)
            })
            .collect();
        if names.len() > 40 {
            return Err(format!(
                "{} different channels over the show (at most 40)",
                names.len()
            ));
        }
        let strip_names: BTreeMap<StripId, String> = names
            .iter()
            .enumerate()
            .map(|(i, n)| (StripId::new("input", i as u32 + 1), n.clone()))
            .collect();
        overrides = parse_role_args(roles, &strip_names)?;
        let audio: Vec<(StripId, Vec<f32>)> = mt
            .tracks
            .into_iter()
            .zip(ids)
            .map(|(t, id)| (id, t.audio))
            .collect();
        let (c, n) = measure(
            kb,
            &audio,
            &strip_names,
            sample_rate,
            CaptureTap::Input,
            None,
            &overrides,
            |p| progress(si, p),
        );
        caps.push(c);
        notes.push(n);
    }
    show_roles(kb, &mut caps, &overrides);
    let sim = sim_console_named(&names, sample_rate, scene)?;
    let surface: Arc<dyn Surface> = sim;
    let policy = crate::daemon::default_policy_for("sim")?;
    let cfg = SetupConfig {
        scrutiny,
        ..Default::default()
    };
    let list: Vec<(String, Option<&StemTargets>, &[ChannelCapture])> = songs
        .iter()
        .zip(&caps)
        .map(|(s, c)| (s.label.clone(), s.reference.as_ref(), c.as_slice()))
        .collect();
    let show = assemble_show(kb, &list, &*surface, &policy, &BTreeMap::new(), &cfg)?;
    let computed = ShowComputed {
        show,
        computed_unix: crate::status::unix_now(),
        songs: songs
            .iter()
            .zip(&caps)
            .zip(notes)
            .map(|((s, c), n)| (s.label.clone(), measured_roles(c), n))
            .collect(),
        applied: BTreeSet::new(),
    };
    Ok((caps, computed))
}

/// The wire form of a show (`setup_show`, `setup-report --format json` with several references): the show's
/// report as [`report_json`] (`channels`, `fx`, `notes`, `counts`, items marked dismissed/applied) plus `show:
/// {songs: [{label, report}], spreads}` (each song's own report in the same form, and the per-aspect spreads).
pub fn show_json(c: &ShowComputed, dismissed: &BTreeSet<String>) -> Value {
    let own = Computed {
        report: c.show.report.clone(),
        computed_unix: c.computed_unix,
        reference: Some(
            c.songs
                .iter()
                .map(|s| s.0.as_str())
                .collect::<Vec<_>>()
                .join(" + "),
        ),
        measured: c.songs.first().map(|s| s.1.clone()).unwrap_or_default(),
        notes: Vec::new(),
        applied: c.applied.clone(),
    };
    let mut v = report_json(&own, dismissed);
    let songs: Vec<Value> = c
        .show
        .songs
        .iter()
        .zip(&c.songs)
        .map(|(r, (label, measured, notes))| {
            let comp = Computed {
                report: r.report.clone(),
                computed_unix: c.computed_unix,
                reference: Some(label.clone()),
                measured: measured.clone(),
                notes: notes.clone(),
                applied: BTreeSet::new(),
            };
            json!({"label": label, "report": report_json(&comp, dismissed)})
        })
        .collect();
    v["show"] = json!({"songs": songs, "spreads": c.show.spreads});
    v
}

/// Markdown of a show: the show's advice ([`markdown`]) and a table of how each aspect varied over the songs.
pub fn show_markdown(c: &ShowComputed) -> String {
    use mix_engine::setup::Verdict;
    let labels: Vec<&str> = c.songs.iter().map(|s| s.0.as_str()).collect();
    let own = Computed {
        report: c.show.report.clone(),
        computed_unix: c.computed_unix,
        reference: None,
        measured: c.songs.first().map(|s| s.1.clone()).unwrap_or_default(),
        notes: Vec::new(),
        applied: c.applied.clone(),
    };
    let mut s = markdown(&own, &labels.join(" + "));
    s.push_str(
        "## Across the songs

| Channel | Aspect | ",
    );
    for l in &labels {
        s.push_str(&format!("{l} | "));
    }
    s.push_str("Show |\n|---|---|");
    for _ in &labels {
        s.push_str("---|");
    }
    s.push_str("---|\n");
    for sp in &c.show.spreads {
        let interesting = sp.verdict != Verdict::Advised
            || sp.songs.iter().any(|v| !v.advised)
            || matches!(
                sp.kind,
                AdviceKind::Trim
                    | AdviceKind::DrumDamping
                    | AdviceKind::DrumTuning
                    | AdviceKind::Drive
            );
        if !interesting {
            continue;
        }
        s.push_str(&format!("| {} | {} | ", sp.name, sp.aspect));
        for l in &labels {
            let cell = sp
                .songs
                .iter()
                .find(|v| v.song == *l)
                .map_or("-".to_string(), |v| {
                    let num = |x: Option<f64>| x.map_or("-".to_string(), |x| format!("{x:.1}"));
                    let arrow = match v.direction {
                        1 => " ↑",
                        -1 => " ↓",
                        _ => "",
                    };
                    format!(
                        "{}{}{arrow}{}",
                        v.reference
                            .map_or(String::new(), |r| format!("ref {} / ", num(Some(r)))),
                        num(v.yours),
                        if v.advised { " *" } else { "" }
                    )
                });
            s.push_str(&format!("{cell} | "));
        }
        s.push_str(&format!("{:?} |\n", sp.verdict).to_lowercase());
    }
    s.push_str("\n`*`: the song's own report advised it; ↑/↓: the way that song alone points.\n");
    s
}

/// Markdown rendering of a report (`wing-mix-cli setup-report --format md`).
pub fn markdown(c: &Computed, reference: &str) -> String {
    use mix_engine::setup::{Actuation, ReferenceDepth};
    let r = &c.report;
    let mut s = String::new();
    let depth = match r.depth {
        ReferenceDepth::Fine => "fine stems (kick / snare / toms / hi-hat / cymbals, lead / backing vocals, guitar, piano, other)",
        ReferenceDepth::Coarse => "coarse stems (drums / bass / vocals / other)",
        ReferenceDepth::None => "no stems (gain staging only)",
    };
    s.push_str(&format!(
        "# Setup feedback\n\nReference: {reference}\n\nSeparation depth: {depth}\n\n"
    ));
    let item = |s: &mut String, i: &mix_engine::setup::AdviceItem| {
        let how = match &i.actuation {
            Actuation::Actuatable {
                needs_confirmation,
                limited,
                ..
            } => {
                let mut h = "can be applied".to_string();
                if !needs_confirmation.is_empty() {
                    h.push_str(", needs confirmation");
                }
                if let Some(l) = limited {
                    h.push_str(&format!(", limited: {l}"));
                }
                h
            }
            Actuation::Advisory { reason } => format!("advisory: {reason}"),
        };
        s.push_str(&format!(
            "- **{}** ({:.0}% confident, {how})\n",
            i.title,
            i.confidence * 100.0
        ));
        if !i.detail.is_empty() {
            s.push_str(&format!("  - {}\n", i.detail));
        }
        for e in &i.evidence {
            let f = |v: Option<f64>| v.map_or("-".to_string(), |v| format!("{v:.1}"));
            s.push_str(&format!(
                "  - {}: reference {}, yours {} {}\n",
                e.what,
                e.text.clone().unwrap_or_else(|| f(e.reference)),
                f(e.yours),
                e.unit
            ));
        }
    };
    for ch in &r.channels {
        let stem = ch
            .stem
            .as_ref()
            .map_or("no matching stem".to_string(), |m| {
                format!(
                    "{:?}{}, stem confidence {:.0}%",
                    m.stem,
                    if m.fine { "" } else { " (coarse parent)" },
                    m.stem_confidence * 100.0
                )
            });
        let how_sure = c
            .measured
            .iter()
            .find(|m| m["strip"] == json!(ch.strip))
            .map_or(String::new(), |m| {
                if m["overridden"] == true {
                    ", set by you".into()
                } else {
                    m["confidence"]
                        .as_f64()
                        .map_or(String::new(), |c| format!(", {:.0}% sure", c * 100.0))
                }
            });
        s.push_str(&format!(
            "## {} ({}{how_sure}) - {}\n\n",
            ch.name,
            ch.source.as_deref().unwrap_or("unclassified"),
            stem
        ));
        for n in &ch.notes {
            s.push_str(&format!("_{n}_\n\n"));
        }
        if ch.items.is_empty() {
            s.push_str("Nothing to change.\n\n");
        }
        for i in &ch.items {
            item(&mut s, i);
        }
        s.push('\n');
    }
    if !r.fx.is_empty() {
        s.push_str("## FX\n\n");
        for f in &r.fx {
            s.push_str(&format!("### {} ({}, {:?})\n\n", f.slot, f.model, f.kind));
            for i in &f.items {
                item(&mut s, i);
            }
            s.push('\n');
        }
    }
    let mut notes = r.notes.clone();
    notes.extend(c.notes.iter().cloned());
    if !notes.is_empty() {
        s.push_str("## Notes\n\n");
        for n in notes {
            s.push_str(&format!("- {n}\n"));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dismissals_persist_per_console_key() {
        let d = std::env::temp_dir().join(format!("mixd-setup-dismiss-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let mut s = DismissStore::load(&d);
        s.set("sim|default", "setup:input.1:lowcut", true);
        s.set("sim|default", "setup:input.2:eq:lowmid", true);
        s.set("sim|default", "setup:input.2:eq:lowmid", false);
        let s2 = DismissStore::load(&d);
        assert_eq!(
            s2.get("sim|default"),
            BTreeSet::from(["setup:input.1:lowcut".to_string()])
        );
        assert!(s2.get("other").is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn noise_only_strips_are_not_measured() {
        let kb = KnowledgeBase::embedded();
        let sr = 48_000u32;
        // a muted mic's hiss at -70 dBFS peak, and a real (if quiet) source peaking at -30 dBFS
        let hiss: Vec<f32> = (0..sr * 3)
            .map(|i| 3.0e-4 * (((i as u64 * 2_654_435_761) % 1000) as f32 / 500.0 - 1.0))
            .collect();
        let tone: Vec<f32> = (0..sr * 3)
            .map(|i| 0.03 * (i as f32 * 0.05).sin())
            .collect();
        let (a, b) = (StripId::new("input", 1), StripId::new("input", 2));
        let names = BTreeMap::from([
            (a.clone(), "MD".to_string()),
            (b.clone(), "KEYS".to_string()),
        ]);
        let (chans, notes) = measure(
            kb,
            &[(a, hiss), (b.clone(), tone)],
            &names,
            sr,
            CaptureTap::Input,
            None,
            &RoleOverrides::new(),
            |_| {},
        );
        assert_eq!(chans.len(), 1);
        assert_eq!(chans[0].strip, b);
        assert!(
            notes.len() == 1 && notes[0].starts_with("MD: silent"),
            "{notes:?}"
        );
    }

    #[test]
    fn role_args_resolve_names_numbers_and_ids() {
        let names: BTreeMap<StripId, String> = [
            (13, "28"),
            (21, "38-VOX 1"),
            (22, "39-VOX 2"),
            (2, "04-Snare"),
        ]
        .into_iter()
        .map(|(n, s)| (StripId::new("input", n), s.to_string()))
        .collect();
        let args: Vec<String> = [
            "28=keys_synth",
            "39-vox 2=lead_vocal",
            "input.21=backing_vocal",
            "2=snare_top",
        ]
        .map(String::from)
        .to_vec();
        let o = parse_role_args(&args, &names).unwrap();
        // "28" is a strip *name* (the multitrack file), not strip number 28
        assert_eq!(o[&StripId::new("input", 13)], SourceType::KeysSynth);
        assert_eq!(o[&StripId::new("input", 22)], SourceType::LeadVocal);
        assert_eq!(o[&StripId::new("input", 21)], SourceType::BackingVocal);
        assert_eq!(o[&StripId::new("input", 2)], SourceType::SnareTop);
        // `auto` clears an earlier one
        let o = parse_role_args(&["28=kick".into(), "28=auto".into()], &names).unwrap();
        assert!(o.is_empty());
        for bad in ["28", "nope=kick", "28=kazoo", "99=kick"] {
            assert!(parse_role_args(&[bad.into()], &names).is_err(), "{bad}");
        }
    }

    #[test]
    fn role_overrides_persist_per_console_key() {
        let d = std::env::temp_dir().join(format!("mixd-setup-roles-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let a = StripId::new("input", 28);
        let mut s = RoleOverrideStore::load(&d);
        assert_eq!(s.set("sim|default", &a, Some(SourceType::KeysSynth)), None);
        assert_eq!(
            s.set("sim|default", &a, Some(SourceType::Piano)),
            Some(SourceType::KeysSynth)
        );
        let s2 = RoleOverrideStore::load(&d);
        assert_eq!(s2.get("sim|default")[&a], SourceType::Piano);
        assert!(s2.get("other").is_empty());
        let mut s3 = s2;
        assert_eq!(s3.set("sim|default", &a, None), Some(SourceType::Piano));
        assert!(RoleOverrideStore::load(&d).get("sim|default").is_empty());
        assert_eq!(parse_role(Some("auto")), Ok(None));
        assert!(parse_role(Some("kazoo"))
            .unwrap_err()
            .contains("keys_synth"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn stems_info_says_how_to_install() {
        let d = std::env::temp_dir().join(format!("mixd-setup-stems-{}", std::process::id()));
        std::fs::create_dir_all(d.join("stems")).unwrap();
        let none = stems_info(&d);
        assert_eq!(none["installed"], false);
        assert!(none["hint"].as_str().unwrap().contains("--profile fine"));
        std::fs::write(d.join("stems/installed.json"), r#"{"model":"htdemucs"}"#).unwrap();
        let coarse = stems_info(&d);
        assert_eq!(coarse["profile"], "coarse");
        assert_eq!(coarse["fine"], false);
        std::fs::write(
            d.join("stems/installed.json"),
            r#"{"profile":"fine","model":"fine","cascade":"fine"}"#,
        )
        .unwrap();
        assert_eq!(stems_info(&d)["fine"], true);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn stems_info_flags_a_stale_sidecar() {
        let d = std::env::temp_dir().join(format!("mixd-setup-stale-{}", std::process::id()));
        std::fs::create_dir_all(d.join("stems")).unwrap();
        let m = d.join("stems/installed.json");
        assert_eq!(stems_info(&d)["stale"], false, "not installed");
        // Marker without a hash (installed before M085), with a different hash, and with the built one.
        std::fs::write(&m, r#"{"profile":"fine","model":"fine","cascade":"fine"}"#).unwrap();
        let s = stems_info(&d);
        assert_eq!(s["stale"], true);
        assert!(s["hint"]
            .as_str()
            .unwrap()
            .contains("tools/stems/install.sh --profile fine --approved"));
        std::fs::write(
            &m,
            r#"{"model":"htdemucs","sources_hash":"deadbeefdeadbeef"}"#,
        )
        .unwrap();
        let s = stems_info(&d);
        assert_eq!(s["stale"], true);
        assert!(s["hint"]
            .as_str()
            .unwrap()
            .contains("--profile coarse --approved"));
        let built = mix_stems::srchash::BUILT_SOURCES_HASH;
        std::fs::write(
            &m,
            format!(
                r#"{{"profile":"fine","model":"fine","cascade":"fine","sources_hash":"{built}"}}"#
            ),
        )
        .unwrap();
        let s = stems_info(&d);
        assert_eq!(s["stale"], false);
        assert!(s["hint"].is_null());
        assert_eq!(
            update_command(Profile::Fine, "fine-demucs"),
            "tools/stems/install.sh --profile fine --cascade fine-demucs --approved"
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
