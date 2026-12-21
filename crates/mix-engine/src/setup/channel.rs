//! Per-channel items: gain staging, drum tuning/damping, low cut, EQ, compressor, gate, drive.

use mix_core::action::ParamChange;
use mix_core::setup::{DynamicsSummary, SetupSummary, StemSetup};
use mix_core::value::Value;
use mix_core::StemTargets;
use mix_setup::eqfit::{self, Band, EqFitOptions};
use mix_setup::tone::ltas_centres;
use mix_setup::Instrument;

use super::fx::Want;
use super::toms;
use super::{
    hz, item_id, match_stem, th, Actuation, AdviceItem, AdviceKind, CaptureTap, ChannelAdvice,
    ChannelCapture, Ctx, Evidence,
};
use crate::plan::state::{BandKind, BandSlot, EqSettings};
use crate::plan::StripSettings;

/// Sample rate of the analytic EQ curves.
const FS: f32 = 48_000.0;
/// A snare pitch within this of a tom channel's (cents) is that tom's sympathetic ring.
const SYMPATHETIC_CENTS: f32 = 50.0;
/// Largest EQ boost advised (dB): cut before boost.
const MAX_BOOST_DB: f32 = 6.0;

/// Geometric mean of two confidences × the match factor.
fn conf(a: f32, b: f32, factor: f32) -> f32 {
    ((a.max(0.0) * b.max(0.0)).sqrt() * factor).clamp(0.0, 1.0)
}

/// The role the channel is compared as (M079), and the match-factor scale for a role that is only a guess. A
/// lead/backing vocal whose part is unclear, or against a reference whose lead/backing split is not trusted, is
/// compared as `vocal` (the whole vocals stem); another low-confidence role keeps its stem at lower confidence.
fn effective_role(
    c: &ChannelCapture,
    reference: Option<&StemTargets>,
    notes: &mut Vec<String>,
) -> (String, f32) {
    let role = c.source.clone().unwrap_or_else(|| c.name.clone());
    let conf = c.role_confidence.unwrap_or(1.0);
    if matches!(role.as_str(), "lead_vocal" | "backing_vocal") {
        if !c.role_confident() {
            notes.push(format!(
                "lead or backing unclear (role confidence {conf:.2}): compared with the whole vocals stem (lead + \
                 backing) rather than the {} stem; set the role for part-specific advice",
                if role == "lead_vocal" { "lead" } else { "backing" }
            ));
            return ("vocal".into(), 1.0);
        }
        if let Some(why) = reference.and_then(super::inverted_vocal_split) {
            notes.push(why);
            return ("vocal".into(), 1.0);
        }
        return (role, 1.0);
    }
    if !c.role_confident() && c.source.is_some() {
        let scale = (conf / mix_sources::ROLE_CONFIDENT).clamp(0.3, 1.0);
        notes.push(format!(
            "role '{role}' is a guess from the audio (confidence {conf:.2}): advice confidence × {scale:.2}; set the \
             role if it is wrong"
        ));
        return (role, scale);
    }
    (role, 1.0)
}

pub(super) fn advise(
    ctx: &Ctx<'_>,
    c: &ChannelCapture,
    reference: Option<&StemTargets>,
) -> (ChannelAdvice, Vec<Want>) {
    let set = ctx.settings(&c.strip);
    let mut adv = ChannelAdvice {
        strip: c.strip.clone(),
        name: c.name.clone(),
        source: c.source.clone(),
        stem: None,
        notes: c.role_notes.clone(),
        items: Vec::new(),
    };
    let (role, role_scale) = effective_role(c, reference, &mut adv.notes);
    let mut wants = Vec::new();
    trim(ctx, c, &set, &mut adv);
    if idle(c) {
        adv.notes.push(format!(
            "barely any signal (peaks {:.0} dBFS at the input): idle during the capture, only bleed; not compared \
             with the reference",
            c.summary.gain.peak_dbfs
        ));
        return (adv, wants);
    }
    let Some(t) = reference else {
        return (adv, wants);
    };
    let n_notes = adv.notes.len();
    let Some((mut m, stem, allowed)) = match_stem(&role, t, ctx.cfg, &mut adv.notes) else {
        if adv.notes.len() == n_notes {
            adv.notes
                .push(format!("no reference stem for role '{role}'"));
        }
        return (adv, wants);
    };
    m.factor *= role_scale;
    let factor = m.factor;
    adv.stem = Some(m);
    let inst = Instrument::from_name(&c.summary.instrument);
    if allowed.drum && inst.is_drum() {
        drum(ctx, c, t, stem, factor, &mut adv);
    }
    if allowed.tone {
        tone(ctx, c, &set, stem, factor, &mut adv);
    }
    if allowed.dynamics {
        compressor(ctx, c, &set, stem, factor, &mut adv);
        if inst.is_drum() {
            gate(ctx, c, &set, stem, factor, &mut adv);
        }
    }
    if allowed.drive && inst.has_drive() {
        drive(c, &role, stem, factor, &mut adv);
    }
    // a compressor change reshapes the long-term spectrum (heavy compression lifts quiet notes and the body):
    // EQ items are judged with today's dynamics, so they count for less until it has been applied
    if adv.items.iter().any(|i| i.kind == AdviceKind::Compressor) {
        for i in adv.items.iter_mut().filter(|i| i.kind == AdviceKind::Eq) {
            i.confidence *= 0.7;
            i.detail.push_str(
                "; measured with the current compression: re-check after the compressor change",
            );
        }
    }
    // kick and bass are kept dry live (a reverb on them clouds the low end), and a "tail" measured on a kick or
    // bass stem is mostly the instrument's own sustain / sub (M076: a 1.2 s "reverb" on a reference kick stem)
    if allowed.space
        && matches!(
            Instrument::from_role(&role),
            Instrument::Kick | Instrument::Bass
        )
    {
        adv.notes
            .push("kick and bass are kept dry: reverb/delay not compared".into());
    } else if allowed.space {
        wants.push(Want {
            strip: c.strip.clone(),
            name: c.name.clone(),
            reverb: stem.summary.reverb.clone(),
            delay: stem.summary.delay.clone(),
            factor,
            wet: c.wet.clone(),
            tempo_bpm: ctx.cfg.tempo_bpm.or(c.summary.tempo_bpm),
        });
    }
    (adv, wants)
}

/// Level (dBFS) the capture's level corresponds to at the strip's processing (gate/compressor detectors).
fn level_offset_db(c: &ChannelCapture, set: &StripSettings) -> f32 {
    match c.tap {
        CaptureTap::Input => 0.0,
        CaptureTap::Processed => {
            let makeup = set.dynamics.filter(|d| d.on).map_or(0.0, |d| d.makeup_db);
            (set.fader_db.unwrap_or(0.0) + makeup) as f32
        }
    }
}

// ---------------------------------------------------------------------------------------------- gain staging

/// An input capture peaking below this is a source that did not play (only bleed: M076, the drum mics through a
/// song without drums peaked at -43..-56 dBFS against -10..-20 when played), or one so far down that its gain
/// needs checking by hand. Its spectrum, tuning and dynamics are the bleed's: nothing is compared.
pub(super) const IDLE_PEAK_DBFS: f32 = -40.0;
/// Trim up only as far as input peaks at this level (headroom for louder passages than the capture).
const TRIM_UP_PEAK_DBFS: f32 = -12.0;

pub(super) fn idle(c: &ChannelCapture) -> bool {
    c.tap == CaptureTap::Input && c.summary.gain.peak_dbfs < IDLE_PEAK_DBFS
}

/// The input trim advised for a gain measurement: up only as far as peaks at [`TRIM_UP_PEAK_DBFS`], down to the
/// peak target.
pub(super) fn trim_rec(g: &mix_core::setup::GainSummary) -> f32 {
    if g.recommended_trim_db > 0.0 {
        g.recommended_trim_db
            .min(TRIM_UP_PEAK_DBFS - g.true_peak_dbtp)
            .max(0.0)
    } else {
        g.recommended_trim_db
    }
}

pub(super) fn trim(
    ctx: &Ctx<'_>,
    c: &ChannelCapture,
    set: &StripSettings,
    adv: &mut ChannelAdvice,
) {
    let g = &c.summary.gain;
    let s = ctx.s();
    match c.tap {
        CaptureTap::Input => {
            // up only as far as peaks at -12 dBFS: one capture (a song, a verse) is rarely the loudest moment of
            // the show (M076: a vocal peaking at -28 dBFS in a quiet song peaked at -18 in a loud one, so "trim up
            // to -6 dBFS peaks" from the quiet song would clip in the loud one); down to the -6 dBFS target
            let rec = trim_rec(g);
            if !idle(c) && (rec.abs() <= th::TRIM_DB * s || !rec.is_finite()) {
                return;
            }
            if idle(c) {
                adv.items.push(AdviceItem {
                    id: item_id(&c.strip, "trim"),
                    kind: AdviceKind::Trim,
                    strip: c.strip.clone(),
                    title: format!(
                        "{}: barely any signal (peaks {:.1} dBFS): idle during the capture, or the gain is far too \
                         low ({:+.0} dB to the preamp target): check it while it plays",
                        c.name, g.peak_dbfs, g.recommended_trim_db
                    ),
                    detail: "a source that did not play only shows bleed; trim it from a capture where it plays"
                        .into(),
                    evidence: vec![Evidence::num("peak", None, Some(g.peak_dbfs as f64), "dBFS")],
                    confidence: (g.confidence * 0.3).clamp(0.0, 1.0),
                    actuation: Actuation::Advisory {
                        reason: "no usable signal in the capture".into(),
                    },
                    section: None,
                });
                return;
            }
            let dir = if rec > 0.0 { "up" } else { "down" };
            let title = format!(
                "{}: trim {dir} {:.0} dB (peaks {:.1} dBFS, average {:.1} dBFS at the input)",
                c.name,
                rec.abs(),
                g.peak_dbfs,
                g.active_rms_dbfs
            );
            let actuation = match set.trim_db {
                Some(cur) => {
                    let ch = ctx.value(&c.strip, "in/trim", Value::Float(cur + rec as f64));
                    ctx.actuation(
                        AdviceKind::Trim,
                        &c.strip,
                        &format!("trim {:+.1} dB on {}", rec, c.strip),
                        ch.into_iter().collect(),
                    )
                }
                None => Actuation::Advisory {
                    reason: "no trim on this strip: set the preamp gain".into(),
                },
            };
            adv.items.push(AdviceItem {
                id: item_id(&c.strip, "trim"),
                kind: AdviceKind::Trim,
                strip: c.strip.clone(),
                title,
                detail: "gain staging is reference-free: the preamp/trim should put the source near -18 dBFS \
                         average and below -6 dBFS peak before any processing; trimming up stops at -12 dBFS \
                         peaks (headroom for louder passages than the capture)"
                    .into(),
                evidence: vec![
                    Evidence::num("peak", None, Some(g.peak_dbfs as f64), "dBFS"),
                    Evidence::num("active rms", None, Some(g.active_rms_dbfs as f64), "dBFS"),
                    Evidence::num(
                        "recommended trim",
                        None,
                        Some(rec as f64),
                        "dB",
                    ),
                ],
                confidence: g.confidence.clamp(0.0, 1.0),
                actuation,
                section: None,
            });
        }
        CaptureTap::Processed => {
            if g.true_peak_dbtp > -0.5 {
                adv.items.push(AdviceItem {
                    id: item_id(&c.strip, "trim"),
                    kind: AdviceKind::Trim,
                    strip: c.strip.clone(),
                    title: format!(
                        "{}: clipping risk (true peak {:+.1} dBTP after processing)",
                        c.name, g.true_peak_dbtp
                    ),
                    detail: "lower the trim or makeup gain; a post-fader capture cannot judge the preamp".into(),
                    evidence: vec![Evidence::num(
                        "true peak",
                        None,
                        Some(g.true_peak_dbtp as f64),
                        "dBTP",
                    )],
                    confidence: g.confidence.clamp(0.0, 1.0),
                    actuation: Actuation::Advisory {
                        reason: "post-processing capture: check the input level with a pre-fader listen".into(),
                    },
                    section: None,
                });
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------- drums

pub(super) fn drum(
    ctx: &Ctx<'_>,
    c: &ChannelCapture,
    t: &StemTargets,
    stem: &StemSetup,
    factor: f32,
    adv: &mut ChannelAdvice,
) {
    let (Some(r), Some(y)) = (&stem.summary.drum, &c.summary.drum) else {
        return;
    };
    let s = ctx.s();
    let inst = Instrument::from_name(&c.summary.instrument);
    let toms = matches!(inst, Instrument::Tom | Instrument::FloorTom);
    // M082: the toms stem mixes every tom; each tom channel is compared with its own pitch cluster
    let tom_ref = if toms {
        toms::reference(ctx, c, t, r)
    } else {
        toms::TomRef::Stem
    };
    let (rf, rnote, tom_conf) = match &tom_ref {
        toms::TomRef::Cluster { tom, .. } => (tom.fundamental_hz, tom.note.clone(), tom.confidence),
        _ => (r.fundamental_hz, r.note.clone(), 1.0),
    };
    let f = match tom_ref {
        toms::TomRef::Cluster { .. } => factor * 0.85,
        _ if toms => factor * 0.6,
        _ => factor,
    };
    let cf = conf(r.confidence, y.confidence, f);
    let cf_tune = cf * tom_conf;
    let st = 12.0 * (rf / y.fundamental_hz).log2();
    let lim = if inst == Instrument::Snare {
        th::TUNE_SNARE_ST
    } else {
        th::TUNE_ST
    } * s;
    let ev_pitch = Evidence::num(
        "fundamental",
        Some(rf as f64),
        Some(y.fundamental_hz as f64),
        "Hz",
    )
    .with_text(format!(
        "ref {:.0} Hz ({}), yours {:.0} Hz ({})",
        rf, rnote, y.fundamental_hz, y.note
    ));
    let tom_far = toms && st.abs() > th::MAX_RETUNE_ST;
    let unmatched = matches!(tom_ref, toms::TomRef::Unmatched { .. });
    if let toms::TomRef::Unmatched { resolves } = tom_ref {
        adv.notes.push(format!(
            "the reference toms stem resolves {resolves} tom{}, fewer than your kit's: no reference pitch for this \
             tom ({:.0} Hz); tuning not compared",
            if resolves == 1 { "" } else { "s" },
            y.fundamental_hz
        ));
    }
    // M076 (real multitrack): the snare mic read 139 Hz, the rack tom next to it 136 Hz; the FOH snare (the same
    // drum) read 181 Hz. A snare pitch on top of a tom's is the tom ringing in sympathy in the snare mic.
    let sympathetic = (inst == Instrument::Snare)
        .then(|| {
            ctx.input.channels.iter().find_map(|o| {
                let d = o.summary.drum.as_ref()?;
                let ti = Instrument::from_name(&o.summary.instrument);
                (matches!(ti, Instrument::Tom | Instrument::FloorTom)
                    && (1200.0 * (y.fundamental_hz / d.fundamental_hz).log2()).abs()
                        < SYMPATHETIC_CENTS)
                    .then(|| (o.name.clone(), d.fundamental_hz))
            })
        })
        .flatten();
    if let Some((tom, f)) = &sympathetic {
        adv.notes.push(format!(
            "snare pitch reading ({:.0} Hz) sits on {tom}'s ({f:.0} Hz): likely that tom ringing in the snare mic; \
             tuning not compared",
            y.fundamental_hz
        ));
    }
    if tom_far && !unmatched {
        if let toms::TomRef::Cluster { rank, of, .. } = &tom_ref {
            adv.notes.push(format!(
                "the nearest reference tom (#{rank} of {of}, {rf:.0} Hz) is too far from this tom ({:.0} Hz) to \
                 compare its tuning",
                y.fundamental_hz
            ));
        } else {
            // the toms stem holds every tom (its median pitch): a rack tom an octave above it is not out of tune
            adv.notes.push(format!(
                "the reference toms stem (median {:.0} Hz) mixes every tom; this tom ({:.0} Hz) is too far from it \
                 to compare its tuning",
                r.fundamental_hz, y.fundamental_hz
            ));
        }
    }
    if st.abs() > lim && st.is_finite() && !tom_far && !unmatched && sympathetic.is_none() {
        let dir = if st < 0.0 { "down" } else { "up" };
        // beyond a few semitones a head cannot get there (slack or choked): a different drum, or a layered /
        // sampled reference; say so rather than "tune down 10 semitones", and trust it less (M076)
        let far = st.abs() > th::MAX_RETUNE_ST;
        let title = if far {
            format!(
                "{}: ref fundamental {:.0} Hz ({}), yours {:.0} Hz ({}): {:.0} semitones apart, too far to retune; \
                 a different drum or a layered reference: shape around {:.0} Hz with EQ",
                c.name, rf, rnote, y.fundamental_hz, y.note, st.abs(), rf
            )
        } else {
            format!(
                "{}: ref fundamental {:.0} Hz ({}), yours {:.0} Hz ({}): tune {dir} ~{:.0} semitone{} or support {:.0} Hz with EQ",
                c.name,
                rf,
                rnote,
                y.fundamental_hz,
                y.note,
                st.abs(),
                if st.abs().round() == 1.0 { "" } else { "s" },
                rf
            )
        };
        adv.items.push(AdviceItem {
            id: item_id(&c.strip, "drum.tuning"),
            kind: AdviceKind::DrumTuning,
            strip: c.strip.clone(),
            title,
            detail: if let toms::TomRef::Cluster { tom, rank, of } = &tom_ref {
                format!(
                    "compared with reference tom #{rank} of {of} (lowest = 1): the toms stem's pitch cluster of \
                     {} hits, spread {:.0} cents; matched to your toms by pitch order and distance",
                    tom.n_hits, tom.spread_cents
                )
            } else if toms {
                "the reference toms stem mixes every tom: compared with its median pitch; keep your toms' \
                 intervals and move the set"
                    .into()
            } else {
                "the drum's pitch is set with the drum key (batter/resonant head tension); an EQ boost at the \
                 reference pitch only helps when your drum is close to it"
                    .into()
            },
            evidence: vec![
                ev_pitch.clone(),
                Evidence::num("interval", Some(0.0), Some(-st as f64), "semitones"),
            ],
            confidence: if far { cf_tune * 0.5 } else { cf_tune },
            actuation: Actuation::Advisory {
                reason: "drum tuning is done on the instrument".into(),
            },
            section: None,
        });
    }
    if r.ring_t60_ms > 0.0 && y.ring_t60_ms > 0.0 {
        let ratio = r.ring_t60_ms / y.ring_t60_ms;
        let lim = th::RING_RATIO.powf(s);
        if ratio > lim || ratio < 1.0 / lim {
            let (what, how) = if ratio < 1.0 {
                (
                    "shorter",
                    "more damping (gel / O-ring / a muffled reso head)",
                )
            } else {
                (
                    "longer",
                    "less damping (remove gel / muffling) or open the gate later",
                )
            };
            adv.items.push(AdviceItem {
                id: item_id(&c.strip, "drum.damping"),
                kind: AdviceKind::DrumDamping,
                strip: c.strip.clone(),
                title: format!(
                    "{}: the reference rings {what} ({:.0} ms vs your {:.0} ms): {how}",
                    c.name, r.ring_t60_ms, y.ring_t60_ms
                ),
                detail: "ring time of the dominant resonance (T60)".into(),
                evidence: vec![Evidence::num(
                    "ring T60",
                    Some(r.ring_t60_ms as f64),
                    Some(y.ring_t60_ms as f64),
                    "ms",
                )],
                confidence: cf * 0.8,
                actuation: Actuation::Advisory {
                    reason: "drum damping is done on the instrument".into(),
                },
                section: None,
            });
        }
    }
}

// ---------------------------------------------------------------------------------------------- tone

/// Magnitude (dB) of the strip's current low cut and EQ at `freqs`.
pub(crate) fn strip_curve(set: &StripSettings, freqs: &[f32]) -> Vec<f32> {
    let mut bands: Vec<Band> = Vec::new();
    if let Some(lc) = set.lowcut.filter(|l| l.on) {
        bands.push(Band::LowCut {
            freq: lc.freq_hz as f32,
            slope: lc.slope.min(255) as u8,
        });
    }
    if let Some(eq) = set.eq.as_ref().filter(|e| e.on) {
        let scale = (eq.mix_pct / 100.0) as f32;
        for (slot, b) in &eq.bands {
            let g = b.gain_db as f32 * scale;
            if g.abs() < 0.05 {
                continue;
            }
            let f = b.freq_hz as f32;
            bands.push(match (b.kind, slot) {
                (BandKind::LowShelf, _) | (BandKind::Shelf, BandSlot::Low) => Band::LowShelf {
                    freq: f,
                    gain_db: g,
                },
                (BandKind::HighShelf, _) | (BandKind::Shelf, BandSlot::High) => Band::HighShelf {
                    freq: f,
                    gain_db: g,
                },
                (BandKind::Peq, _) | (BandKind::Shelf, _) => Band::Peak {
                    freq: f,
                    gain_db: g,
                    q: b.q as f32,
                },
                _ => continue,
            });
        }
    }
    freqs
        .iter()
        .map(|&f| bands.iter().map(|b| b.mag_db(FS, f)).sum())
        .collect()
}

/// Band power (dB, ∝ density × bandwidth) of an LTAS.
fn band_power(ltas: &[f32], centres: &[f32]) -> Vec<f32> {
    ltas.iter()
        .zip(centres)
        .map(|(l, f)| l + 10.0 * f.log10())
        .collect()
}

/// Lowest frequency where the (3-band smoothed) band power comes within 15 dB of its maximum.
pub(crate) fn low_corner(ltas: &[f32]) -> Option<f32> {
    let c = ltas_centres();
    let bp = band_power(ltas, &c);
    let sm: Vec<f32> = (0..bp.len())
        .map(|i| {
            let a = i.saturating_sub(1);
            let b = (i + 1).min(bp.len() - 1);
            let lin: f32 = bp[a..=b].iter().map(|v| 10f32.powf(v / 10.0)).sum();
            10.0 * (lin / (b - a + 1) as f32).max(1e-30).log10()
        })
        .collect();
    let m = sm
        .iter()
        .zip(&c)
        .filter(|(_, f)| (30.0..=16_000.0).contains(*f))
        .map(|(v, _)| *v)
        .fold(f32::MIN, f32::max);
    if m == f32::MIN {
        return None;
    }
    sm.iter()
        .zip(&c)
        .find(|(v, f)| **f >= 25.0 && **v >= m - 15.0)
        .map(|(_, f)| *f)
}

/// Energy below `fc` relative to the energy above it (dB).
pub(crate) fn low_share_db(ltas: &[f32], fc: f32) -> f32 {
    let c = ltas_centres();
    let bp = band_power(ltas, &c);
    let (mut lo, mut hi) = (1e-30f64, 1e-30f64);
    for (v, f) in bp.iter().zip(&c) {
        let p = 10f64.powf(*v as f64 / 10.0);
        if (25.0..fc).contains(f) {
            lo += p;
        } else if (fc..=16_000.0).contains(f) {
            hi += p;
        }
    }
    (10.0 * (lo / hi).log10()) as f32
}

/// Octave region name of a frequency (stable EQ item ids).
fn region(f: f32) -> &'static str {
    match f {
        f if f < 60.0 => "sub",
        f if f < 250.0 => "low",
        f if f < 800.0 => "lowmid",
        f if f < 2500.0 => "mid",
        f if f < 6000.0 => "highmid",
        _ => "high",
    }
}

fn tone(
    ctx: &Ctx<'_>,
    c: &ChannelCapture,
    set: &StripSettings,
    stem: &StemSetup,
    factor: f32,
    adv: &mut ChannelAdvice,
) {
    let r = &stem.summary.tone;
    let y0 = &c.summary.tone;
    let n = mix_setup::tone::N_LTAS;
    if r.ltas_db.len() != n || y0.ltas_db.len() != n {
        return;
    }
    let s = ctx.s();
    let freqs = ltas_centres();
    // what the strip makes of the capture
    let mut y = y0.ltas_db.clone();
    if c.tap == CaptureTap::Input {
        for (v, d) in y.iter_mut().zip(strip_curve(set, &freqs)) {
            *v += d;
        }
    }
    let cf = conf(r.confidence, y0.confidence, factor);
    // ---- low cut
    let fc = low_corner(&r.ltas_db).filter(|f| *f > 30.0);
    let mut proposed_cut: Option<Band> = None;
    if let Some(fc) = fc {
        let excess = low_share_db(&y, fc) - low_share_db(&r.ltas_db, fc);
        let cur = set.lowcut;
        let slope = cur.map_or(24, |l| l.slope.min(255) as u8);
        let range = low_cut_range(c.source.as_deref().unwrap_or(&c.name));
        let rec = if excess > 0.0 {
            // M078: from where your excess over the reference starts and how steeply it rises (a 24 dB excess
            // below 31 Hz on a kick is a cut at ~33 Hz, not at 0.6 × the corner = 20 Hz)
            low_cut_corner(&r.ltas_db, &y, fc, slope)
        } else {
            // thinner than the reference: well below its corner (where its content starts, not where its
            // filter sat)
            fc * 0.6
        }
        .clamp(range.0, range.1);
        // M083: where the reference's low end is a separation artefact, never cut above the channel's own
        // low corner plus a margin (nothing of the channel to remove up there)
        let role = c.source.as_deref().unwrap_or(&c.name);
        let own_corner = low_corner(&y0.ltas_db);
        let reliable = low_band_trust(role);
        let rec = match (reliable < 1.0, own_corner) {
            (true, Some(own)) => rec.min((own * LOW_CUT_MARGIN).max(range.0)),
            _ => rec,
        };
        let cf = cf * reliable;
        let ev = vec![
            Evidence::num(
                "low corner",
                Some(fc as f64),
                low_corner(&y).map(f64::from),
                "Hz",
            ),
            Evidence::num(
                "energy below the corner",
                Some(low_share_db(&r.ltas_db, fc) as f64),
                Some(low_share_db(&y, fc) as f64),
                "dB re body",
            ),
        ];
        let lim = th::LOW_EXCESS_DB * s;
        let item = if excess > lim && cur.is_none_or(|l| !l.on || l.freq_hz < rec as f64 * 0.85) {
            proposed_cut = Some(Band::LowCut { freq: rec, slope });
            let mut changes: Vec<ParamChange> = Vec::new();
            changes.extend(ctx.value(&c.strip, "filter/lowcut.freq", Value::Float(rec as f64)));
            changes.extend(ctx.value(&c.strip, "filter/lowcut.on", Value::Bool(true)));
            let title = format!(
                "{}: {:.0} dB more low end below {} than the reference: low cut at {}",
                c.name,
                excess,
                hz(fc),
                hz(rec)
            );
            Some((title, changes))
        } else if excess < -lim {
            match cur.filter(|l| l.on && l.freq_hz > fc as f64 * 1.2) {
                Some(l) => {
                    let title = format!(
                        "{}: {:.0} dB thinner below {} than the reference: lower the low cut ({} → {})",
                        c.name,
                        -excess,
                        hz(fc),
                        hz(l.freq_hz as f32),
                        hz(rec)
                    );
                    let changes = ctx
                        .value(&c.strip, "filter/lowcut.freq", Value::Float(rec as f64))
                        .into_iter()
                        .collect();
                    Some((title, changes))
                }
                None => None,
            }
        } else {
            None
        };
        if let Some((title, changes)) = item {
            let actuation = if set.lowcut.is_none() {
                Actuation::Advisory {
                    reason: "this strip has no low cut".into(),
                }
            } else {
                ctx.actuation(
                    AdviceKind::LowCut,
                    &c.strip,
                    &format!("low cut {} on {}", hz(rec), c.strip),
                    changes,
                )
            };
            adv.items.push(AdviceItem {
                id: item_id(&c.strip, "lowcut"),
                kind: AdviceKind::LowCut,
                strip: c.strip.clone(),
                title,
                detail: "compares the energy below the reference stem's low corner (where its band power comes \
                         within 15 dB of its maximum) relative to the body; the cut sits where your excess over \
                         the reference starts, within the instrument's range"
                    .into(),
                evidence: ev,
                confidence: cf,
                actuation,
                section: None,
            });
        }
    }
    // ---- EQ
    if let Some(cut) = proposed_cut {
        for (v, f) in y.iter_mut().zip(&freqs) {
            *v += cut.mag_db(FS, *f);
        }
    }
    let mut lo_f = fc.unwrap_or(30.0).max(30.0) * 1.1;
    // a drum tuned differently from the reference shows up as a spectral peak in the wrong place: that is tuning
    // advice (the drum key), not an EQ move, so the fit starts above the region around both fundamentals
    if adv.items.iter().any(|i| i.kind == AdviceKind::DrumTuning) {
        let f0 = |s: &SetupSummary| s.drum.as_ref().map_or(0.0f32, |d| d.fundamental_hz);
        lo_f = lo_f.max(f0(&c.summary).max(f0(&stem.summary)) * 2.0);
    }
    let my = y.iter().cloned().fold(f32::MIN, f32::max);
    let mr = r.ltas_db.iter().cloned().fold(f32::MIN, f32::max);
    let w: Vec<f32> = freqs
        .iter()
        .enumerate()
        .map(|(i, &f)| {
            ((lo_f..=16_000.0).contains(&f) && y[i] > my - 50.0 && r.ltas_db[i] > mr - 50.0) as u8
                as f32
        })
        .collect();
    // level-match over the compared range (fader, makeup and energy outside the range, e.g. rumble, drop out)
    let raw: Vec<f32> = r.ltas_db.iter().zip(&y).map(|(a, b)| a - b).collect();
    let wsum: f32 = w.iter().sum();
    if wsum < 6.0 {
        return;
    }
    let off = raw.iter().zip(&w).map(|(d, w)| d * w).sum::<f32>() / wsum;
    let diff: Vec<f32> = raw.iter().map(|d| d - off).collect();
    // M078: how far apart the spectra are and how much the stem is trusted set how much EQ the fit may use: on raw
    // vocal mics against produced vocals the plain fit paired −12 dB shelves with +6 dB bells and cut −12 dB at
    // 3-4 kHz on every voice
    let spread = eqfit::spread_db(&diff, &w);
    let trust = cf * (th::EQ_TRUST_RMS_DB / spread.max(1e-3)).clamp(0.25, 1.0);
    let opts = EqFitOptions {
        fs: FS,
        max_peaks: 3,
        allow_low_cut: false,
        allow_shelves: true,
        min_gain_db: 1.5 * s,
        max_gain_db: eq_max_cut_db(trust),
        // cut before boost, inside the fit (M076): the other bands must not lean on a boost that gets capped
        max_boost_db: Some(MAX_BOOST_DB),
        q_min: 0.5,
        q_max: 3.0,
        target_rms_db: 0.75 * s,
        max_bands: eq_max_bands(trust),
        low_shelf_max_hz: 500.0,
        high_shelf_min_hz: 1500.0,
        opposition_weight: 1.0,
        overshoot_weight: 1.0,
        gain_weight: 0.02,
        boost_weight: 2.0,
        smooth_oct: 1.0 / 3.0,
    };
    let fit = eqfit::fit(&freqs, &diff, Some(&w), &opts);
    if fit.initial_rms_db < th::EQ_RMS_DB * s {
        return;
    }
    // M076 (real multitrack vs separated stems): differences of 15-25 dB RMS (tom mics full of cymbals against a
    // toms stem) are different content, not an EQ; above ~6 dB the match is increasingly about bleed and
    // separation artefacts, so the EQ items count for less
    if fit.initial_rms_db > th::EQ_MAX_RMS_DB {
        adv.notes.push(format!(
            "spectrum {:.0} dB RMS from the reference stem: too different to match with EQ (bleed in the channel, \
             another source or a separation artefact)",
            fit.initial_rms_db
        ));
        return;
    }
    let cf = cf * (th::EQ_TRUST_RMS_DB / fit.initial_rms_db).clamp(0.25, 1.0);
    let mut used: Vec<BandSlot> = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    let mut bands: Vec<Band> = fit
        .bands
        .iter()
        .copied()
        .filter(|b| band_gain(b).abs() >= th::EQ_BAND_DB * s)
        .collect();
    bands.sort_by(|a, b| band_freq(a).total_cmp(&band_freq(b)));
    for b in bands {
        let (f, g) = (band_freq(&b), band_gain(&b));
        let mut aspect = format!("eq:{}", region(f));
        while ids.contains(&aspect) {
            aspect.push('+');
        }
        ids.push(aspect.clone());
        // cut before boost: the fit kept boosts at or under +6 dB
        let g_app = g.min(MAX_BOOST_DB);
        let shape = match b {
            Band::LowShelf { .. } => "low shelf",
            Band::HighShelf { .. } => "high shelf",
            _ => "bell",
        };
        let title = format!(
            "{}: {} {:+.1} dB at {} vs the reference{}",
            c.name,
            shape,
            g_app,
            hz(f),
            if g >= MAX_BOOST_DB - 0.05 {
                " (boost capped: cut elsewhere first)"
            } else {
                ""
            }
        );
        let actuation = match set.eq.as_ref() {
            None => Actuation::Advisory {
                reason: "no standard EQ on this strip (other model or none)".into(),
            },
            Some(eq) => match eq_changes(ctx, c, eq, b, g_app, &mut used) {
                Some(changes) => ctx.actuation(
                    AdviceKind::Eq,
                    &c.strip,
                    &format!("EQ {shape} {:+.1} dB at {} on {}", g_app, hz(f), c.strip),
                    changes,
                ),
                None => Actuation::Advisory {
                    reason: "no free EQ band near this frequency".into(),
                },
            },
        };
        adv.items.push(AdviceItem {
            id: item_id(&c.strip, &aspect),
            kind: AdviceKind::Eq,
            strip: c.strip.clone(),
            title,
            detail: format!(
                "1/6-octave long-term spectra (level-matched) differ by {:.1} dB RMS; fitted as up to {} bands (fit \
                 leaves {:.1} dB)",
                fit.initial_rms_db, opts.max_bands, fit.rms_error_db
            ),
            evidence: vec![Evidence::num(
                "spectrum difference at band",
                None,
                Some(g as f64),
                "dB (ref - yours)",
            )],
            confidence: cf,
            actuation,
            section: None,
        });
    }
}

/// Most EQ bands for a match trusted `trust` (stem/channel confidence × comparability, 0..1): 1 to 3.
pub(crate) fn eq_max_bands(trust: f32) -> usize {
    (1.0 + 2.0 * trust.clamp(0.0, 1.0)).round() as usize
}

/// Deepest EQ cut (dB) for a match trusted `trust`: 6 dB (barely trusted) to 12 dB.
pub(crate) fn eq_max_cut_db(trust: f32) -> f32 {
    6.0 + 6.0 * trust.clamp(0.0, 1.0)
}

/// Instrument-sane low-cut range (Hz) for a role (or strip name).
pub(crate) fn low_cut_range(role: &str) -> (f32, f32) {
    let r = role.to_ascii_lowercase();
    if r.contains("kick") {
        (30.0, 60.0)
    } else if r.contains("bass") {
        (25.0, 50.0)
    } else if r.contains("vocal") || r.contains("vox") {
        (80.0, 200.0)
    } else if r.contains("tom") {
        (40.0, 100.0)
    } else if r.contains("snare") {
        (50.0, 120.0)
    } else {
        (20.0, 250.0)
    }
}

/// A low cut never goes above the channel's own low corner times this (M083, 1/6 octave).
pub(crate) const LOW_CUT_MARGIN: f32 = 1.122;

/// How far the reference stem's band below 250 Hz is trusted for a role (1 = fully; M083). The karaoke pass that
/// splits lead from backing vocals and the drum separation's snare stem hold almost nothing under 250 / 140 Hz
/// (the other sources' low end went to their own stems), so their "low corner" sits where the artefact starts,
/// not where the engineer's filter would.
pub(crate) fn low_band_trust(role: &str) -> f32 {
    let r = role.to_ascii_lowercase();
    if r.contains("vocal") || r.contains("vox") || r.contains("snare") {
        LOW_BAND_TRUST_SEPARATED
    } else {
        1.0
    }
}

const LOW_BAND_TRUST_SEPARATED: f32 = 0.85;

/// Low-cut corner (Hz) from the shape of your low-end excess over the reference (`ref_ltas`, `yours`; LTAS dB),
/// `fc` the reference's low corner: your spectrum is level-matched to the reference over its body (from `fc`
/// up, where it is within 15 dB of its peak band power), and the corner is the highest one (1/12-octave grid,
/// 15 Hz .. 2 × `fc`) whose `slope` dB/oct high-pass takes off at most your excess − 3 dB (and 1 dB where there is
/// none) from half an octave below it up: it clears the excess up to where it starts and leaves the body alone
/// (a corner at the reference's content edge would cut into a live source's body). With no usable body:
/// `fc` × 0.6.
pub(crate) fn low_cut_corner(ref_ltas: &[f32], yours: &[f32], fc: f32, slope: u8) -> f32 {
    let c = ltas_centres();
    let bp_r = band_power(ref_ltas, &c);
    let bp_y = band_power(yours, &c);
    let mr = bp_r
        .iter()
        .zip(&c)
        .filter(|(_, f)| (30.0..=16_000.0).contains(*f))
        .map(|(v, _)| *v)
        .fold(f32::MIN, f32::max);
    let body: Vec<f32> = (0..c.len())
        .filter(|&i| c[i] >= fc && c[i] <= 16_000.0 && bp_r[i] >= mr - 15.0)
        .map(|i| bp_y[i] - bp_r[i])
        .collect();
    if body.is_empty() {
        return fc * 0.6;
    }
    let off = mix_setup::util::median(&body);
    // your excess (dB) per band up to two octaves above the corner
    let ex: Vec<(f32, f32)> = (0..c.len())
        .filter(|&i| c[i] >= 20.0 && c[i] <= fc * 4.0)
        .map(|i| (c[i], (bp_y[i] - bp_r[i] - off).max(0.0)))
        .collect();
    let mut best = None;
    let mut f = 15.0f32;
    while f <= fc * 2.0 {
        let cut = Band::LowCut { freq: f, slope };
        // checked from half an octave under the corner up: further down the cut may take off more than the
        // excess (both have rumble there; it is below the instrument)
        if ex
            .iter()
            .filter(|(x, _)| *x >= f * std::f32::consts::FRAC_1_SQRT_2)
            .all(|&(x, e)| -cut.mag_db(FS, x) <= (e - 3.0).max(1.0))
        {
            best = Some(f);
        }
        f *= 2f32.powf(1.0 / 12.0);
    }
    best.unwrap_or(fc * 0.6)
}

fn band_freq(b: &Band) -> f32 {
    match *b {
        Band::LowCut { freq, .. }
        | Band::LowShelf { freq, .. }
        | Band::HighShelf { freq, .. }
        | Band::Peak { freq, .. } => freq,
    }
}

fn band_gain(b: &Band) -> f32 {
    match *b {
        Band::LowCut { .. } => 0.0,
        Band::LowShelf { gain_db, .. }
        | Band::HighShelf { gain_db, .. }
        | Band::Peak { gain_db, .. } => gain_db,
    }
}

/// Param changes that add `g` dB of band `b` to the strip's EQ: the matching shelf slot, an active bell within
/// half an octave, else a free bell (`None` when no band is available).
fn eq_changes(
    ctx: &Ctx<'_>,
    c: &ChannelCapture,
    eq: &EqSettings,
    b: Band,
    g: f32,
    used: &mut Vec<BandSlot>,
) -> Option<Vec<ParamChange>> {
    let f = band_freq(&b) as f64;
    let g = g as f64;
    let mut out: Vec<ParamChange> = Vec::new();
    if !eq.on {
        out.extend(ctx.value(&c.strip, "eq/on", Value::Bool(true)));
    }
    let shelf_slot = match b {
        Band::LowShelf { .. } => Some(BandSlot::Low),
        Band::HighShelf { .. } => Some(BandSlot::High),
        _ => None,
    };
    let set_band = |slot: BandSlot, freq: Option<f64>, q: Option<f64>, gain: f64| {
        let p = slot.prefix();
        let mut v: Vec<ParamChange> = Vec::new();
        if let Some(fr) = freq {
            v.extend(ctx.value(&c.strip, &format!("eq/{p}.freq"), Value::Float(fr)));
        }
        if let Some(q) = q {
            v.extend(ctx.value(&c.strip, &format!("eq/{p}.q"), Value::Float(q)));
        }
        v.extend(ctx.value(
            &c.strip,
            &format!("eq/{p}.gain"),
            Value::Float(gain.clamp(-15.0, 15.0)),
        ));
        v
    };
    if let Some(slot) = shelf_slot {
        if let Some(cur) = eq.band(slot).filter(|x| {
            matches!(
                x.kind,
                BandKind::Shelf | BandKind::LowShelf | BandKind::HighShelf
            )
        }) {
            if !used.contains(&slot) {
                used.push(slot);
                let active = cur.gain_db.abs() > 0.3;
                out.extend(set_band(
                    slot,
                    (!active).then_some(f),
                    None,
                    if active { cur.gain_db + g } else { g },
                ));
                return Some(out);
            }
        }
    }
    let q = match b {
        Band::Peak { q, .. } => q as f64,
        _ => 0.7,
    };
    let peaks: Vec<(BandSlot, crate::plan::state::EqBand)> = eq
        .bands
        .iter()
        .filter(|(s, x)| {
            matches!(s, BandSlot::Peak(_)) && x.kind == BandKind::Peq && !used.contains(s)
        })
        .copied()
        .collect();
    if let Some((slot, cur)) = peaks
        .iter()
        .filter(|(_, x)| x.gain_db.abs() > 0.3 && (x.freq_hz / f).log2().abs() < 0.5)
        .min_by(|a, b| {
            (a.1.freq_hz / f)
                .log2()
                .abs()
                .total_cmp(&(b.1.freq_hz / f).log2().abs())
        })
    {
        used.push(*slot);
        out.extend(set_band(*slot, None, None, cur.gain_db + g));
        return Some(out);
    }
    // the free bell already nearest the frequency (smallest move; remit envelopes limit frequency travel)
    let (slot, _) = peaks
        .iter()
        .filter(|(_, x)| x.gain_db.abs() <= 0.3)
        .min_by(|a, b| {
            (a.1.freq_hz / f)
                .log2()
                .abs()
                .total_cmp(&(b.1.freq_hz / f).log2().abs())
        })?;
    used.push(*slot);
    out.extend(set_band(*slot, Some(f), Some(q), g));
    Some(out)
}

// ---------------------------------------------------------------------------------------------- dynamics

/// Reference dynamics for the capture's section (falls back to the whole stem).
fn ref_dynamics<'s>(
    c: &ChannelCapture,
    stem: &'s StemSetup,
) -> (&'s DynamicsSummary, Option<String>) {
    match c.section.as_deref().and_then(|l| stem.section(l)) {
        Some(sec) => (&sec.dynamics, Some(sec.label.clone())),
        None => (&stem.summary.dynamics, None),
    }
}

/// Ratio for a target compression score (WING ratios are snapped by the spec).
fn ratio_for(score: f32) -> f64 {
    match score {
        s if s < 0.35 => 2.0,
        s if s < 0.6 => 3.0,
        s if s < 0.8 => 4.0,
        _ => 6.0,
    }
}

fn compressor(
    ctx: &Ctx<'_>,
    c: &ChannelCapture,
    set: &StripSettings,
    stem: &StemSetup,
    factor: f32,
    adv: &mut ChannelAdvice,
) {
    let (r, section) = ref_dynamics(c, stem);
    let y = &c.summary.dynamics;
    let s = ctx.s();
    if r.comp_confidence < 0.2 || y.comp_confidence < 0.2 {
        return;
    }
    let d = set.dynamics;
    if c.tap == CaptureTap::Input && d.is_some_and(|d| d.on) {
        adv.notes.push(
            "compressor on, capture before processing: compression compared only on a post-processing capture"
                .into(),
        );
        return;
    }
    let cf = conf(r.comp_confidence, y.comp_confidence, factor)
        * if c.tap == CaptureTap::Processed {
            1.0
        } else {
            0.9
        };
    let delta = r.comp_score - y.comp_score;
    let lim = th::COMP_SCORE * s;
    let sec_txt = section
        .as_deref()
        .map(|l| format!(" in the {l}"))
        .unwrap_or_default();
    let ev = vec![
        Evidence::num(
            "compression score",
            Some(r.comp_score as f64),
            Some(y.comp_score as f64),
            "0..1",
        ),
        Evidence::num(
            "gain-reduction proxy",
            Some(r.gr_proxy_db as f64),
            Some(y.gr_proxy_db as f64),
            "dB",
        ),
        Evidence::num(
            "crest",
            Some(r.crest_db as f64),
            Some(y.crest_db as f64),
            "dB",
        ),
    ];
    let level = c.summary.gain.active_rms_dbfs - level_offset_db(c, set);
    let item = if delta > lim {
        // under-compressed
        let (changes, what) = match d {
            Some(d) if d.on => {
                let ratio = (d.ratio * 1.5).max(d.ratio + 1.0);
                let thr =
                    d.threshold_db - ((r.gr_proxy_db - y.gr_proxy_db).clamp(3.0, 10.0)) as f64;
                (
                    vec![
                        ctx.value(&c.strip, "dyn/ratio", Value::Float(ratio)),
                        ctx.value(&c.strip, "dyn/threshold", Value::Float(thr)),
                    ],
                    format!(
                        "more compression: ratio {:.1} → {ratio:.1}, threshold {:.0} → {thr:.0} dB",
                        d.ratio, d.threshold_db
                    ),
                )
            }
            Some(_) => {
                let ratio = ratio_for(r.comp_score);
                let thr = (level - 0.5 * r.gr_proxy_db.max(4.0)).clamp(-50.0, -5.0) as f64;
                (
                    vec![
                        ctx.value(&c.strip, "dyn/ratio", Value::Float(ratio)),
                        ctx.value(&c.strip, "dyn/threshold", Value::Float(thr)),
                        ctx.value(&c.strip, "dyn/on", Value::Bool(true)),
                    ],
                    format!("compressor on: ratio {ratio:.1}, threshold {thr:.0} dB"),
                )
            }
            None => (Vec::new(), "compress it".into()),
        };
        Some((changes, what, "the reference is more compressed"))
    } else if delta < -lim && c.tap == CaptureTap::Processed {
        match d {
            Some(d) if d.on => {
                let ratio = (d.ratio / 2.0).max(1.5);
                let thr =
                    d.threshold_db + ((y.gr_proxy_db - r.gr_proxy_db).clamp(3.0, 12.0)) as f64;
                Some((
                    vec![
                        ctx.value(&c.strip, "dyn/ratio", Value::Float(ratio)),
                        ctx.value(&c.strip, "dyn/threshold", Value::Float(thr.min(0.0))),
                    ],
                    format!(
                        "less compression: ratio {:.1} → {ratio:.1}, threshold {:.0} → {:.0} dB",
                        d.ratio,
                        d.threshold_db,
                        thr.min(0.0)
                    ),
                    "yours is more compressed than the reference",
                ))
            }
            _ => {
                adv.notes.push(
                    "more compressed than the reference with the strip compressor off: the source (or an insert) \
                     is compressed"
                        .into(),
                );
                None
            }
        }
    } else {
        None
    };
    if let Some((changes, what, why)) = item {
        let changes: Vec<ParamChange> = changes.into_iter().flatten().collect();
        let actuation = if d.is_none() {
            Actuation::Advisory {
                reason: "no standard compressor (COMP model) on this strip".into(),
            }
        } else if changes.is_empty() {
            Actuation::Advisory {
                reason: "compressor params not available".into(),
            }
        } else {
            ctx.actuation(
                AdviceKind::Compressor,
                &c.strip,
                &format!("compressor on {}: {what}", c.strip),
                changes,
            )
        };
        adv.items.push(AdviceItem {
            id: item_id(&c.strip, "comp"),
            kind: AdviceKind::Compressor,
            strip: c.strip.clone(),
            title: format!("{}: {why}{sec_txt}: {what}", c.name),
            detail: "compression score from level-dependent crest / transient-to-body (needs level variation); \
                     WING COMP starting point, the closed loop verifies"
                .into(),
            evidence: ev.clone(),
            confidence: cf,
            actuation,
            section: section.clone(),
        });
    }
    // attack: how much transient the compressor lets through
    if let (Some(d), Some(rt), Some(yt)) = (d, r.transient_to_body_db, y.transient_to_body_db) {
        if c.tap != CaptureTap::Processed || !d.on || r.comp_score < 0.3 {
            return;
        }
        let diff = rt - yt;
        let lim = th::ATTACK_DB * s;
        let new = if diff > lim {
            Some((
                (d.attack_ms * 2.0).clamp(5.0, 120.0),
                "slower attack: let more transient through",
            ))
        } else if diff < -lim - 1.0 {
            Some((
                (d.attack_ms / 2.0).clamp(0.5, 50.0),
                "faster attack: the reference tames the transients",
            ))
        } else {
            None
        };
        if let Some((att, what)) = new {
            let actuation = ctx.actuation(
                AdviceKind::Compressor,
                &c.strip,
                &format!("attack {att:.0} ms on {}", c.strip),
                ctx.value(&c.strip, "dyn/attack", Value::Float(att))
                    .into_iter()
                    .collect(),
            );
            adv.items.push(AdviceItem {
                id: item_id(&c.strip, "comp.attack"),
                kind: AdviceKind::Compressor,
                strip: c.strip.clone(),
                title: format!(
                    "{}: {what} ({:.0} → {att:.0} ms; transient-to-body ref {rt:.1} dB, yours {yt:.1} dB)",
                    c.name, d.attack_ms
                ),
                detail: "transient-to-body: hit attack energy over its sustain".into(),
                evidence: vec![Evidence::num(
                    "transient-to-body",
                    Some(rt as f64),
                    Some(yt as f64),
                    "dB",
                )],
                confidence: cf * 0.8,
                actuation,
                section,
            });
        }
    }
}

fn gate(
    ctx: &Ctx<'_>,
    c: &ChannelCapture,
    set: &StripSettings,
    stem: &StemSetup,
    factor: f32,
    adv: &mut ChannelAdvice,
) {
    let (Some(rg), Some(yg)) = (&stem.summary.dynamics.gate, &c.summary.dynamics.gate) else {
        return;
    };
    let s = ctx.s();
    let g = set.gate;
    if c.tap == CaptureTap::Input && g.is_some_and(|g| g.on) {
        return;
    }
    let cf = conf(rg.confidence, yg.confidence, factor);
    let ev = vec![
        Evidence::num(
            "floor between hits",
            Some(rg.floor_rel_peak_db as f64),
            Some(yg.floor_rel_peak_db as f64),
            "dB re hit peak",
        ),
        Evidence::num(
            "tail cut at",
            rg.truncation_ms.map(f64::from),
            yg.truncation_ms.map(f64::from),
            "ms",
        ),
    ];
    let off = level_offset_db(c, set);
    if rg.likely_gated
        && !yg.likely_gated
        && yg.floor_rel_peak_db > rg.floor_rel_peak_db + th::GATE_FLOOR_DB * s
    {
        let peak = c.summary.gain.peak_dbfs - off;
        let floor = yg.floor_dbfs - off;
        let thr = (floor + 0.4 * (peak - floor)).clamp(-80.0, 0.0) as f64;
        let range = ((yg.floor_rel_peak_db - rg.floor_rel_peak_db) + 6.0).clamp(10.0, 60.0) as f64;
        let mut changes: Vec<ParamChange> = Vec::new();
        changes.extend(ctx.value(&c.strip, "gate/threshold", Value::Float(thr)));
        changes.extend(ctx.value(&c.strip, "gate/range", Value::Float(range)));
        if let Some(t) = rg.truncation_ms {
            changes.extend(ctx.value(
                &c.strip,
                "gate/release",
                Value::Float((t as f64 * 0.7).clamp(20.0, 1000.0)),
            ));
        }
        changes.extend(ctx.value(&c.strip, "gate/on", Value::Bool(true)));
        let actuation = if g.is_none() {
            Actuation::Advisory {
                reason: "no standard gate (GATE model) on this strip".into(),
            }
        } else {
            ctx.actuation(
                AdviceKind::Gate,
                &c.strip,
                &format!("gate on {}", c.strip),
                changes,
            )
        };
        adv.items.push(AdviceItem {
            id: item_id(&c.strip, "gate"),
            kind: AdviceKind::Gate,
            strip: c.strip.clone(),
            title: format!(
                "{}: the reference is gated (floor {:.0} dB under the hits, yours {:.0} dB): gate threshold {thr:.0} dB, \
                 range {range:.0} dB",
                c.name, -rg.floor_rel_peak_db, -yg.floor_rel_peak_db
            ),
            detail: "floor between hits and truncated tails of the reference stem vs your channel".into(),
            evidence: ev,
            confidence: cf,
            actuation,
            section: None,
        });
    } else if yg.likely_gated && !rg.likely_gated && c.tap == CaptureTap::Processed {
        let Some(gs) = g.filter(|g| g.on) else {
            return;
        };
        let ring = stem.summary.drum.as_ref().map(|d| d.ring_t60_ms);
        let (Some(cut), Some(ring)) = (yg.truncation_ms, ring) else {
            return;
        };
        if cut > ring * 0.7 {
            return;
        }
        let release = (gs.release_ms * (ring / cut.max(1.0)) as f64).clamp(50.0, 2000.0);
        let mut changes: Vec<ParamChange> = Vec::new();
        changes.extend(ctx.value(&c.strip, "gate/release", Value::Float(release)));
        changes.extend(ctx.value(&c.strip, "gate/range", Value::Float(gs.range_db.min(20.0))));
        let actuation = ctx.actuation(
            AdviceKind::Gate,
            &c.strip,
            &format!("gate release on {}", c.strip),
            changes,
        );
        adv.items.push(AdviceItem {
            id: item_id(&c.strip, "gate"),
            kind: AdviceKind::Gate,
            strip: c.strip.clone(),
            title: format!(
                "{}: your gate cuts the decay at ~{cut:.0} ms, the reference rings ~{ring:.0} ms: release {:.0} → {release:.0} ms, \
                 range ≤ 20 dB",
                c.name, gs.release_ms
            ),
            detail: "truncated tails in your channel, natural decay in the reference stem".into(),
            evidence: ev,
            confidence: cf,
            actuation,
            section: None,
        });
    }
}

// ---------------------------------------------------------------------------------------------- drive

fn class_rank(c: &str) -> i32 {
    match c {
        "clean" => 0,
        "edge" => 1,
        "crunch" => 2,
        "high_gain" => 3,
        _ => -1,
    }
}

pub(super) fn drive(
    c: &ChannelCapture,
    role: &str,
    stem: &StemSetup,
    factor: f32,
    adv: &mut ChannelAdvice,
) {
    let (Some(r), Some(y)) = (&stem.summary.drive, &c.summary.drive) else {
        return;
    };
    // M076 (real multitrack): the drive score is calibrated on driven plucks; raw vocal mics and a clean bass DI
    // read "high gain" (0.67-0.75). Advise only where an amp/pedal sets the drive: guitars and bass amps, and a
    // DI only towards more drive (a DI has no amp gain to lower).
    let inst = Instrument::from_role(role);
    if !matches!(inst, Instrument::ElectricGuitar | Instrument::Bass) {
        return;
    }
    // M081: a reading without a single line's harmonic slope is the frame crest alone, which a stem of several
    // strummed / layered parts with reverb keeps high whatever the amps do (the records' guitar stems: 9-10 dB)
    if !r.line || !y.line {
        adv.notes.push(format!(
            "drive not compared: the {} reading has no single line to read the harmonics of (chords or several \
             parts), only the crest",
            match (r.line, y.line) {
                (false, false) => "reference's and your",
                (false, true) => "reference's",
                _ => "your",
            }
        ));
        return;
    }
    let (rr, yr) = (class_rank(&r.class), class_rank(&y.class));
    if rr < 0 || yr < 0 || rr == yr || (r.score - y.score).abs() < th::DRIVE_SCORE {
        return;
    }
    let more = rr > yr;
    if !more && role == "bass_di" {
        return;
    }
    let how = match (more, role) {
        (true, "bass_di") => "use the amp/drive channel (or a drive pedal) instead of the clean DI",
        (true, "lead_vocal" | "backing_vocal") => {
            "more saturation (a drive/tape insert, or the singer pushes)"
        }
        (true, _) => "more amp gain / a drive pedal",
        (false, _) => "less amp gain (or a cleaner channel)",
    };
    adv.items.push(AdviceItem {
        id: item_id(&c.strip, "drive"),
        kind: AdviceKind::Drive,
        strip: c.strip.clone(),
        title: format!(
            "{}: the reference is {} ({:.1}), yours {} ({:.1}): {how}; don't fix this with EQ",
            c.name, r.class, r.score, y.class, y.score
        ),
        detail: "drive class from harmonic slope, odd/even balance, crest, sustain and flatness"
            .into(),
        evidence: vec![Evidence::num(
            "drive score",
            Some(r.score as f64),
            Some(y.score as f64),
            "0..1",
        )
        .with_text(format!("ref {}, yours {}", r.class, y.class))],
        confidence: conf(r.confidence, y.confidence, factor),
        actuation: Actuation::Advisory {
            reason: "drive is set at the amp / pedal / source".into(),
        },
        section: None,
    });
}
