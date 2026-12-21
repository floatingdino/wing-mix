//! M074: per-channel setup feedback: the user's channels against the reference's (fine) stems.
//!
//! Every channel the user can measure in isolation (a multitrack tap or direct out, or a solo capture: M062) is
//! matched to the reference stem that holds the same source (its mix-sources role → [`stem_for_role`]: fine stem
//! first, the coarse parent as a lower-confidence fallback), both sides are measured with `mix_setup`
//! ([`capture`] for the user's audio; the reference side comes precomputed in `StemTargets.setup`, M074 in
//! mix-stems), and the differences become engineer-facing [`AdviceItem`]s with evidence (reference vs yours),
//! a confidence and an [`Actuation`]:
//!
//! | kind | measured | actuation |
//! |---|---|---|
//! | [`AdviceKind::DrumTuning`] / [`AdviceKind::DrumDamping`] | fundamental (note), ring time | advisory |
//! | [`AdviceKind::Trim`] | input level vs the preamp targets, clipping (input taps; reference-free) | `in/trim` |
//! | [`AdviceKind::LowCut`] | energy below the reference's low corner | `filter/lowcut.*` |
//! | [`AdviceKind::Eq`] | 1/6-oct LTAS difference fitted as shelves/peaks | `eq/*` bands |
//! | [`AdviceKind::Compressor`] | compression score, gain-reduction proxy, crest; transient-to-body (attack) | `dyn/*` |
//! | [`AdviceKind::Gate`] | floor between hits, truncated tails | `gate/*` |
//! | [`AdviceKind::Drive`] | drive class / score (guitar, bass, keys, vocals) | advisory |
//! | [`AdviceKind::Reverb`] | RT60, pre-delay, HF decay ratio, direct-to-reverb | FOH FX slot params, sends |
//! | [`AdviceKind::Delay`] | delay time (note value at the live tempo), feedback, repeat filtering | FOH FX slot params, sends |
//!
//! **Actuatable vs advisory.** Drum tuning, drum damping, drive and "add a reverb/delay" with no FX to send to are
//! always advisory (a human changes the instrument, amp or patch). Everything else is a console change: it is
//! built as a set of generic param changes and checked against the remit exactly like a planner candidate
//! (`plan::check_remit`: forbidden → the item becomes advisory with the reason, conditional → actuatable with the
//! confirmation keys it needs, envelope-clamped values kept). A missing param (no standard EQ/compressor model, no
//! free EQ band) also makes the item advisory. Actuatable items become optional planner moves ([`SetupReport::moves`];
//! `Controller::queue_setup` runs them through the normal closed loop, safety gate and change budget); advisory
//! items never write to the console.
//!
//! **Trust.** Thresholds scale with the M070 scrutiny ([`SetupConfig::scrutiny`]). A reference stem below
//! [`SetupConfig::min_stem_confidence`] (M072 bleed/presence) is never advised from; item confidence is the
//! product of both measurements' confidences and the stem match quality (fine stem 1, coarse parent less and only
//! for the kinds a mixture supports, multi-source channels such as overheads/room: space only). Without stems only
//! the reference-free gain-staging items are produced, and the report says so ([`SetupReport::notes`]).
//!
//! **Section-aware.** A capture tagged with a reference section label ([`ChannelCapture::section`]) compares its
//! dynamics with the stem's measurement in that section (verse vs chorus vocal compression).
//!
//! **Stable ids.** `setup:<strip>:<aspect>` (`setup:input.13:lowcut`, `setup:input.13:eq:lowmid`,
//! `setup:fx.2:reverb.decay`): the same finding on the same strip keeps its id across reports, so a GUI can
//! dismiss or apply it.

mod channel;
mod fx;
pub mod show;
#[cfg(test)]
mod tests;
mod toms;

use mix_core::action::{Action, ParamChange};
use mix_core::ids::{ParamId, StripId};
use mix_core::setup::{SetupSummary, StemSetup, SETUP_SUMMARY_VERSION};
use mix_core::value::Value;
use mix_core::{StemKind, StemTargets};
use mix_knowledge::KnowledgeBase;
use mix_setup::Instrument;
use serde::{Deserialize, Serialize};

pub use show::{
    show_report, AspectSpread, ShowInput, ShowReport, ShowSong, SongReport, SongValue, Verdict,
};

use crate::plan::candidates::{Candidate, PHASES};
use crate::plan::{
    check_remit, ConsoleState, PlanConfig, PlannedMove, PredictedEffect, Remit, StripSettings,
};

/// Measure a captured channel (`channels`: 1 = mono, 2 = stereo, same length) for setup feedback. `source` is the
/// mix-sources role (`kick`, `lead_vocal`...) or any strip name; `tempo_bpm` the live tempo when known.
pub fn capture(
    channels: &[&[f32]],
    sample_rate: f32,
    source: &str,
    tempo_bpm: Option<f32>,
) -> SetupSummary {
    let opts = mix_setup::SetupOptions {
        tempo_bpm,
        ..Default::default()
    };
    mix_setup::summary::summarise(channels, sample_rate, Instrument::from_role(source), &opts)
}

/// Where the user's channel audio was captured.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureTap {
    /// Before the strip's processing (multitrack recording, pre-processing direct out): gain staging is judged
    /// here, the strip's current filter/EQ is added to the measured tone, and dynamics are judged only while the
    /// strip's compressor/gate are off.
    Input,
    /// After the strip's processing (solo / post-fader capture): tone and dynamics are what the strip makes.
    Processed,
}

/// One of the user's channels, measured.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelCapture {
    pub strip: StripId,
    pub name: String,
    /// sources.toml role from mix-sources (`kick`, `snare_top`, `lead_vocal`...).
    pub source: Option<String>,
    pub tap: CaptureTap,
    pub summary: SetupSummary,
    /// The channel with its FX (e.g. solo-in-place incl. the FX returns): direct-to-reverb and echo level for send
    /// advice. `None`: send levels are not judged.
    #[serde(default)]
    pub wet: Option<SetupSummary>,
    /// Reference section label the capture was taken in (dynamics compare with the stem in that section).
    #[serde(default)]
    pub section: Option<String>,
    /// Confidence of `source` (mix-sources, 0..1; M079). Below [`mix_sources::ROLE_CONFIDENT`] the role is a guess:
    /// lead/backing vocals are compared with the whole vocals stem, other roles at lower confidence, with a note.
    /// `None`: unknown (treated as confident).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_confidence: Option<f32>,
    /// The user set the role (an override always counts as confident).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub role_overridden: bool,
    /// Why the role was chosen across the show (lead/backing split), shown with the channel's advice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub role_notes: Vec<String>,
    /// The mix-sources descriptor the role was classified from (incl. pitch cues), kept so the roles can be decided
    /// again over a whole show (M081: lead vs backing over every song). `None`: not kept (no audio, old captures).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub descriptor: Option<mix_sources::Descriptor>,
}

impl ChannelCapture {
    /// The role is trusted for role-specific advice (set by the user, unknown confidence, or ≥
    /// [`mix_sources::ROLE_CONFIDENT`]).
    pub fn role_confident(&self) -> bool {
        self.role_overridden
            || self
                .role_confidence
                .is_none_or(|c| c >= mix_sources::ROLE_CONFIDENT)
    }
}

/// Tunables.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SetupConfig {
    /// M070 scrutiny: every threshold is multiplied by this (0.5 strict .. 1.5 forgiving).
    pub scrutiny: f32,
    /// Items below this confidence are dropped.
    pub min_confidence: f32,
    /// Reference stems below this confidence (M072 bleed/presence) are never advised from.
    pub min_stem_confidence: f32,
    /// Live tempo (delay note values are re-timed to it); `None`: the capture's detected tempo, else the
    /// reference's delay time as is.
    pub tempo_bpm: Option<f32>,
}

impl Default for SetupConfig {
    fn default() -> Self {
        SetupConfig {
            scrutiny: 1.0,
            min_confidence: 0.2,
            min_stem_confidence: 0.3,
            tempo_bpm: None,
        }
    }
}

/// Inputs of [`report`].
#[derive(Clone, Copy)]
pub struct SetupInput<'a> {
    /// The reference's stems (`None`: no stems; only reference-free items).
    pub reference: Option<&'a StemTargets>,
    pub channels: &'a [ChannelCapture],
    pub state: &'a ConsoleState,
    pub remit: Remit<'a>,
}

/// What an item is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdviceKind {
    DrumTuning,
    DrumDamping,
    Trim,
    LowCut,
    Eq,
    Compressor,
    Gate,
    Drive,
    Reverb,
    Delay,
}

impl AdviceKind {
    /// Workflow phase (index into the planner's `PHASES`) of an actuatable item.
    fn phase(self) -> usize {
        match self {
            AdviceKind::Trim => 0,
            AdviceKind::LowCut => 1,
            AdviceKind::Gate => 2,
            AdviceKind::Eq => 5,
            AdviceKind::Compressor => 4,
            AdviceKind::Reverb | AdviceKind::Delay => 7,
            AdviceKind::DrumTuning | AdviceKind::DrumDamping | AdviceKind::Drive => 0,
        }
    }
}

/// One measured number behind an item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub what: String,
    pub reference: Option<f64>,
    pub yours: Option<f64>,
    pub unit: String,
    /// Display form ("52 Hz (G#1)").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl Evidence {
    fn num(what: &str, reference: Option<f64>, yours: Option<f64>, unit: &str) -> Self {
        Evidence {
            what: what.into(),
            reference,
            yours,
            unit: unit.into(),
            text: None,
        }
    }

    fn with_text(mut self, t: String) -> Self {
        self.text = Some(t);
        self
    }
}

/// Whether an item can be applied on the console.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Actuation {
    /// Within the remit: these changes (remit-checked, envelope-clamped) apply it.
    Actuatable {
        action: Action,
        /// Planner phase name.
        phase: String,
        /// Remit confirmation keys needed first (empty = allowed now).
        needs_confirmation: Vec<String>,
        /// The remit envelope limits this step short of the recommendation (apply again once it has settled).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limited: Option<String>,
    },
    /// Needs a human (instrument, amp, mic, patch) or is outside the remit.
    Advisory { reason: String },
}

impl Actuation {
    pub fn is_actuatable(&self) -> bool {
        matches!(self, Actuation::Actuatable { .. })
    }
}

/// One piece of setup feedback.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdviceItem {
    /// Stable id (`setup:<strip>:<aspect>`).
    pub id: String,
    pub kind: AdviceKind,
    /// The strip the advice is about (input strip, or the FX slot for FX params).
    pub strip: StripId,
    /// One line ("Kick: tune down ~3 semitones (61 Hz A#1 → 52 Hz G#1) or support 52 Hz").
    pub title: String,
    /// Reasoning ("don't fix this with EQ", what was compared).
    pub detail: String,
    pub evidence: Vec<Evidence>,
    /// 0..1.
    pub confidence: f32,
    pub actuation: Actuation,
    /// Reference section compared (section-aware items).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
}

/// How a channel was matched to the reference.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StemMatch {
    pub stem: StemKind,
    /// The stem is the channel's own fine stem (`false`: a coarse parent / mixture fallback).
    pub fine: bool,
    /// Match quality multiplier (1 = the channel's own isolated stem).
    pub factor: f32,
    /// Stem confidence (M072 bleed/presence).
    pub stem_confidence: f32,
}

/// Feedback for one channel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelAdvice {
    pub strip: StripId,
    pub name: String,
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stem: Option<StemMatch>,
    /// Why some kinds were not compared (coarse stem, multi-source, low confidence...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    pub items: Vec<AdviceItem>,
}

/// Kind of time effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FxKind {
    Reverb,
    Delay,
}

/// Feedback for one FOH FX slot (shared by the channels that send to it).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FxAdvice {
    pub slot: StripId,
    pub model: String,
    pub kind: FxKind,
    /// Channels whose reference stems the advice is built from.
    pub channels: Vec<StripId>,
    pub items: Vec<AdviceItem>,
}

/// How deep the reference separation was.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceDepth {
    /// No stems (or no setup measurements in them): reference-free items only.
    None,
    Coarse,
    Fine,
}

/// The setup feedback report.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SetupReport {
    pub depth: ReferenceDepth,
    pub channels: Vec<ChannelAdvice>,
    pub fx: Vec<FxAdvice>,
    pub notes: Vec<String>,
}

impl SetupReport {
    /// Every item (channels, then FX).
    pub fn items(&self) -> impl Iterator<Item = &AdviceItem> {
        self.channels
            .iter()
            .flat_map(|c| c.items.iter())
            .chain(self.fx.iter().flat_map(|f| f.items.iter()))
    }

    pub fn item(&self, id: &str) -> Option<&AdviceItem> {
        self.items().find(|i| i.id == id)
    }

    /// The actuatable items with these ids (all actuatable items when `ids` is `None`) as optional planner moves,
    /// in workflow order (gain staging, filters, gates, dynamics, tonal EQ, FX).
    pub fn moves(&self, ids: Option<&[&str]>) -> Vec<PlannedMove> {
        let mut out: Vec<(usize, PlannedMove)> = self
            .items()
            .filter(|i| ids.is_none_or(|ids| ids.contains(&i.id.as_str())))
            .filter_map(|i| {
                let Actuation::Actuatable {
                    action,
                    phase,
                    needs_confirmation,
                    ..
                } = &i.actuation
                else {
                    return None;
                };
                let ph = PHASES.iter().position(|p| p == phase).unwrap_or(7);
                Some((
                    ph,
                    PlannedMove {
                        action: action.clone(),
                        strip: action
                            .changes
                            .first()
                            .and_then(|c| c.param.strip())
                            .unwrap_or_else(|| i.strip.clone()),
                        phase: phase.clone(),
                        problem: i.id.clone(),
                        rules: vec!["setup feedback (M074)".into()],
                        why: i.title.clone(),
                        explanation: format!("{}: {} [{}]", action.label, i.title, i.id),
                        predicted: PredictedEffect::default(),
                        cost: 0.0,
                        benefit: f64::from(i.confidence.max(0.01)),
                        needs_confirmation: needs_confirmation.clone(),
                        refinement: false,
                    },
                ))
            })
            .collect();
        out.sort_by_key(|(p, _)| *p);
        out.into_iter().map(|x| x.1).collect()
    }
}

impl SetupReport {
    /// [`Self::moves`], each split into consecutive moves within the safety per-move gain limits (M036), the form
    /// the actuator's gate accepts (a +6 dB EQ boost becomes two +3 dB moves).
    pub fn moves_within_limits(
        &self,
        ids: Option<&[&str]>,
        state: &ConsoleState,
        remit: &Remit<'_>,
        safety: &mix_actuator::SafetyConfig,
    ) -> Vec<PlannedMove> {
        let moves: Vec<(usize, PlannedMove)> = self.moves(ids).into_iter().enumerate().collect();
        crate::plan::split_moves_in(moves, state, remit, Some(safety))
            .into_iter()
            .map(|x| x.1)
            .collect()
    }
}

/// Which reference stem holds a role's source: (fine stem, coarse parent, match factor of the parent, kinds a
/// coarse parent supports). `None` for roles without a stem (speech, brass, playback...).
pub fn stem_for_role(role: &str) -> Option<(Option<StemKind>, StemKind)> {
    use StemKind::*;
    Some(match role {
        "kick" => (Some(Kick), Drums),
        "snare_top" | "snare_bottom" | "snare" => (Some(Snare), Drums),
        "tom_rack" | "tom_floor" | "tom" => (Some(Toms), Drums),
        "hihat" => (Some(HiHat), Drums),
        "overheads" | "room" => (None, Drums),
        "bass_di" | "bass_amp" | "bass" => (None, Bass),
        "electric_guitar" | "acoustic_guitar" | "guitar" => (Some(Guitar), Other),
        "piano" => (Some(Piano), Other),
        "keys_synth" | "keys" => (Some(OtherRest), Other),
        "lead_vocal" => (Some(LeadVocal), Vocals),
        "backing_vocal" => (Some(BackingVocal), Vocals),
        // a vocal whose part (lead or backing) is unclear, or a reference whose split is not trusted (M079)
        "vocal" => (None, Vocals),
        _ => return None,
    })
}

/// Which advice kinds a reference stem match supports.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Allowed {
    pub tone: bool,
    pub dynamics: bool,
    pub drum: bool,
    pub drive: bool,
    pub space: bool,
}

impl Allowed {
    const ALL: Allowed = Allowed {
        tone: true,
        dynamics: true,
        drum: true,
        drive: true,
        space: true,
    };
    const SPACE: Allowed = Allowed {
        tone: false,
        dynamics: false,
        drum: false,
        drive: false,
        space: true,
    };
}

/// Match factor of a keys channel compared with the piano stem (M083): another instrument's stem stands in.
pub(crate) const KEYS_PIANO_FACTOR: f32 = 0.8;

/// The stem a channel is compared with, what it supports, and notes on the choice.
pub(crate) fn match_stem<'t>(
    role: &str,
    t: &'t StemTargets,
    cfg: &SetupConfig,
    notes: &mut Vec<String>,
) -> Option<(StemMatch, &'t StemSetup, Allowed)> {
    let (fine, coarse) = stem_for_role(role)?;
    let usable = |k: StemKind| -> Option<(&'t StemSetup, f32)> {
        let s = t.setup.get(&k)?;
        (s.summary.version == SETUP_SUMMARY_VERSION).then_some(())?;
        Some((s, t.quality.get(&k).map_or(1.0, |q| q.confidence)))
    };
    let pick =
        |k: StemKind, is_fine: bool, factor: f32, allowed: Allowed, notes: &mut Vec<String>| {
            let (s, c) = usable(k)?;
            if c < cfg.min_stem_confidence {
                notes.push(format!(
                "reference {} stem confidence {c:.2} is below {:.2} (bleed/absent): not compared",
                k.path(),
                cfg.min_stem_confidence
            ));
                return None;
            }
            Some((
                StemMatch {
                    stem: k,
                    fine: is_fine,
                    factor,
                    stem_confidence: c,
                },
                s,
                allowed,
            ))
        };
    // M083: keys map to the rest-of-the-band stem, which is the unreliable one when the band has no other
    // instrument to speak of (FOH I Know: confidence 0.17); the piano stem then stands in
    if matches!(role, "keys_synth" | "keys") {
        let ok = |k: StemKind| usable(k).is_some_and(|(_, c)| c >= cfg.min_stem_confidence);
        if !ok(StemKind::OtherRest) && ok(StemKind::Piano) {
            let c = usable(StemKind::OtherRest).map(|x| x.1);
            notes.push(match c {
                Some(c) => format!(
                    "reference other/rest stem confidence {c:.2} is below {:.2}: compared with the piano stem \
                     instead",
                    cfg.min_stem_confidence
                ),
                None => "no other/rest reference stem: compared with the piano stem instead".into(),
            });
            return pick(
                StemKind::Piano,
                true,
                KEYS_PIANO_FACTOR,
                Allowed::ALL,
                notes,
            );
        }
    }
    if let Some(f) = fine {
        if t.setup.contains_key(&f) {
            // a stem below the confidence floor is not replaced by its noisier parent
            return pick(
                f,
                true,
                if role == "snare_bottom" { 0.7 } else { 1.0 },
                Allowed::ALL,
                notes,
            );
        }
    }
    // coarse fallback
    let (factor, allowed, why) = match (role, coarse) {
        (_, StemKind::Bass) => (1.0, Allowed::ALL, None),
        // the caller said why (unclear part / inverted reference split)
        ("vocal", StemKind::Vocals) => (
            0.6,
            Allowed {
                drum: false,
                ..Allowed::ALL
            },
            None,
        ),
        ("lead_vocal", StemKind::Vocals) => (
            0.7,
            Allowed {
                drum: false,
                ..Allowed::ALL
            },
            Some("coarse vocals stem (lead + backing): lower confidence"),
        ),
        ("overheads" | "room", _) => (
            0.5,
            Allowed::SPACE,
            Some("overheads/room hold the whole kit: compared with the drums stem for space only"),
        ),
        (_, StemKind::Vocals) => (
            0.5,
            Allowed {
                drum: false,
                ..Allowed::ALL
            },
            Some("coarse vocals stem is mostly lead: backing vocals compared at low confidence"),
        ),
        _ => (
            0.4,
            Allowed::SPACE,
            Some("no fine stem (coarse separation): only space compared against the mixture stem"),
        ),
    };
    if let Some(w) = why {
        notes.push(w.into());
    }
    pick(coarse, false, factor, allowed, notes)
}

/// The reference's lead stem must not sit this far (dB, p50 level re the mix) under its backing stem: beyond it
/// the karaoke split is not trusted (M076: FOH Show / Holy, a blend of three similar voices, put the blend in
/// "backing" at −5 dB and left "lead" at −16 / −21 dB).
pub const INVERTED_SPLIT_DB: f32 = 6.0;

/// Why the reference's lead/backing split is not trusted, if it is not: the backing stem is much louder than the
/// lead (median level re the mix).
pub fn inverted_vocal_split(t: &StemTargets) -> Option<String> {
    let lead = t.get(StemKind::LeadVocal)?.level_rel_mix_db.p50;
    let backing = t.get(StemKind::BackingVocal)?.level_rel_mix_db.p50;
    (backing - lead > INVERTED_SPLIT_DB).then(|| {
        format!(
            "the reference's lead/backing split looks inverted (backing {backing:.0} dB vs lead {lead:.0} dB re the \
             mix, median): probably a blend of similar voices; vocal channels are compared with the whole vocals stem"
        )
    })
}

/// Thresholds (before scrutiny).
pub(crate) mod th {
    /// Drum tuning: semitones (kick, toms) / snare.
    pub const TUNE_ST: f32 = 1.0;
    pub const TUNE_SNARE_ST: f32 = 1.5;
    /// Beyond this (semitones, not scaled) a drum cannot be retuned to the reference: advice says EQ, confidence /2.
    pub const MAX_RETUNE_ST: f32 = 6.0;
    /// Ring-time ratio.
    pub const RING_RATIO: f32 = 2.0;
    /// Trim (dB) off the preamp target.
    pub const TRIM_DB: f32 = 3.0;
    /// Low-end excess (dB) below the reference's low corner.
    pub const LOW_EXCESS_DB: f32 = 6.0;
    /// EQ: weighted RMS tonal difference (dB) worth a move, and the smallest band gain (dB).
    pub const EQ_RMS_DB: f32 = 1.5;
    pub const EQ_BAND_DB: f32 = 2.0;
    /// EQ (not scaled): above this RMS difference (dB) no EQ is advised; above `EQ_TRUST_RMS_DB` the items'
    /// confidence falls as `EQ_TRUST_RMS_DB / rms` (M076).
    pub const EQ_MAX_RMS_DB: f32 = 12.0;
    pub const EQ_TRUST_RMS_DB: f32 = 6.0;
    /// Compression score difference.
    pub const COMP_SCORE: f32 = 0.25;
    /// Transient-to-body difference (dB) for attack advice.
    pub const ATTACK_DB: f32 = 3.0;
    /// Gate floor difference (dB).
    pub const GATE_FLOOR_DB: f32 = 10.0;
    /// Drive score difference.
    pub const DRIVE_SCORE: f32 = 0.2;
    /// Reverb decay ratio, pre-delay (ms), damping (octaves), D/R (dB).
    pub const DECAY_RATIO: f32 = 1.3;
    pub const PREDELAY_MS: f32 = 15.0;
    pub const DAMP_OCT: f32 = 1.0;
    pub const DR_DB: f32 = 3.0;
    /// Delay time (fraction), feedback (%), repeat HF (dB).
    pub const DELAY_TIME_FRAC: f32 = 0.03;
    pub const FEEDBACK_PCT: f32 = 15.0;
}

/// Builder state shared by the channel and FX passes.
pub(crate) struct Ctx<'a> {
    pub input: SetupInput<'a>,
    pub cfg: &'a SetupConfig,
    pub plan_cfg: PlanConfig,
}

impl Ctx<'_> {
    pub fn s(&self) -> f32 {
        self.cfg.scrutiny.max(0.05)
    }

    pub fn settings(&self, strip: &StripId) -> StripSettings {
        self.input.state.settings(strip)
    }

    /// Coerce a value to the param's spec (`None` when the strip has no such param).
    pub fn value(&self, strip: &StripId, rest: &str, v: Value) -> Option<ParamChange> {
        let id = ParamId::of(strip, rest);
        let to = self.input.state.coerce(&id, v)?;
        Some(ParamChange {
            from: self.input.state.get(&id).cloned(),
            param: id,
            to,
        })
    }

    /// The remit verdict for an actuatable item: changes kept (clamped) or the reason it is advisory.
    pub fn actuation(
        &self,
        kind: AdviceKind,
        strip: &StripId,
        label: &str,
        changes: Vec<ParamChange>,
    ) -> Actuation {
        // drop no-op changes (already at the value)
        let changes: Vec<ParamChange> = changes
            .into_iter()
            .filter(|c| c.from.as_ref() != Some(&c.to))
            .collect();
        if changes.is_empty() {
            return Actuation::Advisory {
                reason: "already set: nothing to change on the console".into(),
            };
        }
        let requested: Vec<(ParamId, Value)> = changes
            .iter()
            .map(|c| (c.param.clone(), c.to.clone()))
            .collect();
        let cand = Candidate {
            phase: kind.phase(),
            strip: strip.clone(),
            label: label.into(),
            changes,
            problem: String::new(),
            rules: Vec::new(),
            why: String::new(),
            cost: 0.0,
            assume: Vec::new(),
        };
        match check_remit(
            &self.input.remit,
            self.input.state,
            self.input.state,
            cand,
            &self.plan_cfg,
        ) {
            Ok(crate::plan::Checked { cand, confirm }) => {
                let short: Vec<String> = requested
                    .iter()
                    .filter_map(|(p, v)| {
                        let got = cand.changes.iter().find(|c| &c.param == p)?;
                        (got.to != *v).then(|| format!("{p} {} instead of {}", got.to, v))
                    })
                    .collect();
                Actuation::Actuatable {
                    action: Action {
                        label: cand.label,
                        changes: cand.changes,
                    },
                    phase: PHASES[kind.phase()].into(),
                    needs_confirmation: confirm,
                    limited: (!short.is_empty()).then(|| {
                        format!(
                            "the remit envelope limits this step ({}); apply again once it has settled",
                            short.join(", ")
                        )
                    }),
                }
            }
            Err(e) => Actuation::Advisory {
                reason: format!("outside the remit: {e}"),
            },
        }
    }
}

/// Build the setup feedback report.
pub fn report(input: &SetupInput<'_>, kb: &KnowledgeBase, cfg: &SetupConfig) -> SetupReport {
    let ctx = Ctx {
        input: *input,
        cfg,
        plan_cfg: PlanConfig::from_kb(kb),
    };
    let reference = input.reference.filter(|t| !t.setup.is_empty());
    let depth = match reference {
        None => ReferenceDepth::None,
        Some(t) if t.setup.keys().any(|k| k.parent().is_some()) => ReferenceDepth::Fine,
        Some(_) => ReferenceDepth::Coarse,
    };
    let mut notes = Vec::new();
    match depth {
        ReferenceDepth::None => notes.push(
            "no reference stem measurements (stems not installed / not separated): only gain staging is checked"
                .into(),
        ),
        ReferenceDepth::Coarse => notes.push(
            "coarse stems only (vocals/drums/bass/other): drum tuning and per-instrument tone/dynamics need the fine \
             cascade; fewer, lower-confidence items"
                .into(),
        ),
        ReferenceDepth::Fine => {
            if let Some(why) = reference.and_then(inverted_vocal_split) {
                notes.push(why);
            }
        }
    }
    let mut channels = Vec::new();
    let mut fx_wants: Vec<fx::Want> = Vec::new();
    for c in input.channels {
        let (adv, wants) = channel::advise(&ctx, c, reference);
        channels.push(adv);
        fx_wants.extend(wants);
    }
    let fx = fx::advise(&ctx, &fx_wants, &mut channels);
    for c in &mut channels {
        c.items.retain(|i| i.confidence >= cfg.min_confidence);
        c.items
            .sort_by(|a, b| a.kind.cmp(&b.kind).then(a.id.cmp(&b.id)));
    }
    let fx = fx
        .into_iter()
        .map(|mut f| {
            f.items.retain(|i| i.confidence >= cfg.min_confidence);
            f
        })
        .filter(|f| !f.items.is_empty())
        .collect();
    SetupReport {
        depth,
        channels,
        fx,
        notes,
    }
}

/// `setup:<strip>:<aspect>`.
pub(crate) fn item_id(strip: &StripId, aspect: &str) -> String {
    format!("setup:{strip}:{aspect}")
}

/// Short frequency text ("52 Hz", "3.2 kHz").
pub(crate) fn hz(f: f32) -> String {
    if f >= 1000.0 {
        format!("{:.1} kHz", f / 1000.0)
    } else {
        format!("{f:.0} Hz")
    }
}
