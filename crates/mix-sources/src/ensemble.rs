//! Show-level role decisions that need every channel at once (M079): which vocal channel is the lead.
//!
//! A name such as `VOX 1` (or no name at all) says "a vocal", not which one carries the song; per channel the
//! classifier calls every such channel a lead vocal (M076: all three VOX channels and an unnamed one were "lead").
//! Across the channels the cue is behaviour over the capture:
//!
//! - **sung share** ([`PitchStats::sung_fraction`]): the share of 0.5 s windows the mic is singing (voiced, within
//!   12 dB of its own loud level) rather than hearing the band. The lead sings most of the song; backing singers
//!   come in for choruses and tags;
//! - **relative level**: the input level (p90 of the windows) against the loudest vocal channel, a weak cue
//!   ([`LEVEL_WEIGHT`] per dB, at most [`LEVEL_SPAN_DB`]): gain staging differs per singer, but a lead is rarely
//!   gained 10 dB under the backing.
//!
//! Spectral centroid was measured too and does not separate lead from backing on the live fixture (the VOX
//! channels sit within 0.3 octave of each other in every song), so it is not scored.
//!
//! The lead is the best-scoring channel when it leads the next by at least [`CLEAR_MARGIN`] (relative); the others
//! are backing. Otherwise the split is **unclear** (several channels sing a similar share at similar levels: a
//! blend of equals, or a duet): the best is still called lead and the rest backing, but at a confidence below
//! [`ROLE_CONFIDENT`], so setup feedback compares them with the whole vocals stem and says why instead of giving
//! lead-specific advice. A channel the user set (override) or named unambiguously (`LV`, `BV 2`) is kept; a set or
//! named lead makes every other vocal channel backing.

use serde::{Deserialize, Serialize};

use crate::classify::{Candidate, Classification, Evidence, StripInput};
use crate::pitch::PitchStats;
use crate::types::SourceType;

/// Roles at or above this confidence are trusted for role-specific advice (setup feedback, M079); below it a role
/// is a guess: the advice says so and stays generic.
pub const ROLE_CONFIDENT: f32 = 0.5;
/// The lead must lead the next channel's score by this share of its own score.
pub const CLEAR_MARGIN: f32 = 0.2;
/// Score per dB of input level relative to the loudest vocal channel.
pub const LEVEL_WEIGHT: f32 = 0.015;
/// Level differences beyond this (dB) count no more.
pub const LEVEL_SPAN_DB: f32 = 20.0;
/// Confidence of an unclear split (below [`ROLE_CONFIDENT`]).
pub const UNCLEAR_CONFIDENCE: f32 = 0.4;

/// How one vocal channel scored in the lead/backing split.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VocalScore {
    /// Index into the strips given to [`resolve_vocal_roles`].
    pub index: usize,
    pub sung_fraction: f32,
    /// p90 window level minus the loudest vocal channel's (dB, ≤ 0).
    pub rel_level_db: f32,
    pub score: f32,
}

/// Is the strip's lead/backing part fixed by its name, tag or icon (exactly one of the two has label evidence)?
fn named_part(c: &Classification) -> Option<SourceType> {
    let labelled = |t: SourceType| {
        c.ranked.iter().any(|k| {
            k.source == t
                && k.evidence.iter().any(|e| {
                    matches!(
                        e,
                        Evidence::Name { .. } | Evidence::Tag { .. } | Evidence::Icon { .. }
                    )
                })
        })
    };
    match (
        labelled(SourceType::LeadVocal),
        labelled(SourceType::BackingVocal),
    ) {
        (true, false) => Some(SourceType::LeadVocal),
        (false, true) => Some(SourceType::BackingVocal),
        _ => None,
    }
}

fn is_vocal_part(t: SourceType) -> bool {
    matches!(t, SourceType::LeadVocal | SourceType::BackingVocal)
}

/// Put `t` first with confidence `conf` (others capped just below), with the split's evidence.
fn set_part(c: &mut Classification, t: SourceType, conf: f32, ev: Evidence) {
    if !c.ranked.iter().any(|k| k.source == t) {
        c.ranked.push(Candidate {
            source: t,
            confidence: 0.0,
            evidence: Vec::new(),
        });
    }
    for k in &mut c.ranked {
        if k.source == t {
            k.confidence = conf;
            k.evidence.push(ev.clone());
        } else {
            k.confidence = k.confidence.min(conf * 0.95);
        }
    }
    c.ranked.sort_by(|a, b| {
        b.confidence
            .total_cmp(&a.confidence)
            .then_with(|| a.source.cmp(&b.source))
    });
}

/// Decide lead vs backing across the vocal channels of one show (see the module docs). `strips[i]` belongs to
/// `cls[i]`; strips without pitch cues (no audio) keep their per-channel verdict. Returns the scores of the
/// channels that were decided here (empty when there was nothing to decide).
pub fn resolve_vocal_roles(strips: &[StripInput], cls: &mut [Classification]) -> Vec<VocalScore> {
    let mut fixed_lead: Option<String> = None;
    let mut open: Vec<(usize, &PitchStats)> = Vec::new();
    for (i, (s, c)) in strips.iter().zip(cls.iter()).enumerate() {
        let Some(best) = c.best().map(|b| b.source).filter(|t| is_vocal_part(*t)) else {
            continue;
        };
        let fixed = if c.overridden {
            Some(best)
        } else {
            named_part(c)
        };
        if let Some(t) = fixed {
            if t == SourceType::LeadVocal && fixed_lead.is_none() {
                fixed_lead = Some(if s.name.trim().is_empty() {
                    s.id.as_ref()
                        .map_or_else(|| format!("#{i}"), |id| id.to_string())
                } else {
                    s.name.clone()
                });
            }
            continue;
        }
        if let Some(p) = s.descriptor.as_ref().and_then(|d| d.pitch.as_ref()) {
            open.push((i, p));
        }
    }
    if open.is_empty() || (open.len() == 1 && fixed_lead.is_none()) {
        return Vec::new();
    }
    let loudest = open
        .iter()
        .map(|(_, p)| p.level_p90_dbfs)
        .fold(f32::NEG_INFINITY, f32::max);
    let mut scores: Vec<VocalScore> = open
        .iter()
        .map(|(i, p)| {
            let rel = (p.level_p90_dbfs - loudest).max(-LEVEL_SPAN_DB);
            VocalScore {
                index: *i,
                sung_fraction: p.sung_fraction,
                rel_level_db: rel,
                score: (p.sung_fraction + LEVEL_WEIGHT * rel).max(0.0),
            }
        })
        .collect();
    scores.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.index.cmp(&b.index)));
    let summary = scores
        .iter()
        .map(|v| {
            format!(
                "{} sings {:.0}% at {:+.0} dB",
                label(strips, v.index),
                v.sung_fraction * 100.0,
                v.rel_level_db
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    if let Some(lead) = fixed_lead {
        for v in &scores {
            let note = format!("lead vocal is {lead} (set or named): backing");
            set_part(
                &mut cls[v.index],
                SourceType::BackingVocal,
                0.6,
                Evidence::VocalSplit {
                    lead: false,
                    sung_fraction: v.sung_fraction,
                    rel_level_db: v.rel_level_db,
                    margin: 0.0,
                    note: note.clone(),
                },
            );
            cls[v.index].notes.push(note);
        }
        return scores;
    }
    let top = scores[0].score;
    let margin = if top > 1e-6 {
        (top - scores[1].score) / top
    } else {
        0.0
    };
    let clear = margin >= CLEAR_MARGIN && top >= 0.1;
    for (rank, v) in scores.iter().enumerate() {
        let lead = rank == 0;
        let (conf, note) = if clear {
            let gap = if lead { margin } else { (top - v.score) / top };
            (
                (0.55 + 0.5 * gap).min(0.85),
                if lead {
                    format!("lead vocal: sings the most ({summary})")
                } else {
                    format!(
                        "backing vocal: sings less than {} ({summary})",
                        label(strips, scores[0].index)
                    )
                },
            )
        } else {
            (
                UNCLEAR_CONFIDENCE,
                format!(
                    "lead or backing unclear: {} vocal channels sing a similar share at similar levels ({summary}); \
                     called {} for now, set the role to be sure",
                    scores.len(),
                    if lead { "lead" } else { "backing" }
                ),
            )
        };
        let t = if lead {
            SourceType::LeadVocal
        } else {
            SourceType::BackingVocal
        };
        set_part(
            &mut cls[v.index],
            t,
            conf,
            Evidence::VocalSplit {
                lead,
                sung_fraction: v.sung_fraction,
                rel_level_db: v.rel_level_db,
                margin,
                note: note.clone(),
            },
        );
        cls[v.index].notes.push(note);
    }
    scores
}

/// Lead vs backing over a whole show (M081; [`crate::Identifier::classify_shows`]). Per song the split hangs on a
/// few percent of sung share (M079: I Know That I Know's lead call turned unclear when the excerpt moved by 4 s),
/// while the singers are the same all night: every strip's pitch cues are pooled over the songs
/// ([`PitchStats::pool`], window-weighted) and the split is decided once, on the strips that are a lead/backing vocal
/// in the song where they are loudest. Each song's lead/backing strips then take the show's verdict (with a note);
/// strips that are a vocal part in some song only keep that song's own split. `cls[s]` are song `s`'s
/// classifications ([`crate::Identifier::classify_show`]). Returns the show's scores (indices into the pooled
/// strips, in order of first appearance).
pub fn resolve_show_vocal_roles(
    ident: &crate::Identifier,
    songs: &[Vec<StripInput>],
    cls: &mut [Vec<Classification>],
) -> Vec<VocalScore> {
    let key = |s: &StripInput| {
        s.id.as_ref()
            .map_or_else(|| format!("name:{}", s.name), |id| id.to_string())
    };
    // occurrences per strip, in order of first appearance
    let mut keys: Vec<String> = Vec::new();
    let mut occ: Vec<Vec<(usize, usize)>> = Vec::new();
    for (si, strips) in songs.iter().enumerate() {
        for (i, s) in strips.iter().enumerate() {
            let k = key(s);
            match keys.iter().position(|x| *x == k) {
                Some(p) => occ[p].push((si, i)),
                None => {
                    keys.push(k);
                    occ.push(vec![(si, i)]);
                }
            }
        }
    }
    let pitch = |si: usize, i: usize| songs[si][i].descriptor.as_ref()?.pitch.as_ref();
    let mut pooled: Vec<StripInput> = Vec::new();
    let mut pooled_cls: Vec<Classification> = Vec::new();
    for o in &occ {
        // the loudest occurrence stands for the strip's descriptor and labels
        let &(rs, ri) = o
            .iter()
            .max_by(|a, b| {
                let l = |x: &(usize, usize)| pitch(x.0, x.1).map_or(f32::MIN, |p| p.level_p90_dbfs);
                l(a).total_cmp(&l(b))
            })
            .unwrap_or(&o[0]);
        let mut s = songs[rs][ri].clone();
        let all: Vec<&PitchStats> = o.iter().filter_map(|&(si, i)| pitch(si, i)).collect();
        if let (Some(d), Some(p)) = (s.descriptor.as_mut(), PitchStats::pool(&all)) {
            d.pitch = Some(p);
        }
        pooled.push(s);
        pooled_cls.push(cls[rs][ri].clone());
    }
    // decide afresh: the per-song split's evidence and notes go; a vocal part starts again from the per-channel
    // verdict (lead/backing as the classifier saw it before any split)
    for (c, s) in pooled_cls.iter_mut().zip(&pooled) {
        c.notes.clear();
        for k in &mut c.ranked {
            k.evidence
                .retain(|e| !matches!(e, Evidence::VocalSplit { .. }));
        }
        if !c.overridden && c.best().is_some_and(|b| is_vocal_part(b.source)) {
            let fresh = ident.classify(s);
            if fresh.best().is_some_and(|b| is_vocal_part(b.source)) {
                *c = fresh;
            }
        }
    }
    let scores = resolve_vocal_roles(&pooled, &mut pooled_cls);
    if scores.is_empty() {
        return scores;
    }
    let n = songs.len();
    for (p, o) in occ.iter().enumerate() {
        if !scores.iter().any(|v| v.index == p) {
            continue;
        }
        for &(si, i) in o {
            if !cls[si][i].best().is_some_and(|b| is_vocal_part(b.source)) || cls[si][i].overridden
            {
                continue;
            }
            let mut c = pooled_cls[p].clone();
            c.id = cls[si][i].id.clone();
            c.notes = c
                .notes
                .iter()
                .map(|x| format!("over the whole show ({n} songs): {x}"))
                .collect();
            cls[si][i] = c;
        }
    }
    scores
}

fn label(strips: &[StripInput], i: usize) -> String {
    let s = &strips[i];
    if !s.name.trim().is_empty() {
        s.name.clone()
    } else {
        s.id.as_ref()
            .map_or_else(|| format!("#{i}"), |id| id.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify::Identifier;
    use crate::descriptor::Descriptor;
    use crate::features::PROTOTYPES;
    use mix_surface::StripId;

    fn vocal(name: &str, n: u32, sung: f32, p90: f32) -> StripInput {
        let p = PROTOTYPES.iter().find(|p| p.name == "vocal").unwrap();
        let mut s = StripInput::named(name).with_descriptor(Descriptor {
            band_share_db: p.bands,
            centroid_oct: p.centroid_oct,
            rolloff_oct: p.centroid_oct + 0.5,
            flatness: p.flatness,
            crest_db: p.crest_db,
            band_crest_db: 8.0,
            onset_rate_hz: p.onset_rate_hz,
            gated_fraction: 0.0,
            rms_dbfs: -25.0,
            pitch: Some(PitchStats {
                voiced_fraction: 0.8,
                aperiodicity_p50: 0.06,
                f0_p10_hz: 180.0,
                f0_p50_hz: 260.0,
                f0_p90_hz: 400.0,
                active_fraction: sung + 0.1,
                sung_fraction: sung,
                level_p50_dbfs: p90 - 6.0,
                level_p90_dbfs: p90,
                level_p95_dbfs: p90 + 1.0,
                windows: 400,
            }),
        });
        s.id = Some(StripId::new("input", n));
        s
    }

    fn roles(cls: &[Classification]) -> Vec<(SourceType, f32)> {
        cls.iter()
            .map(|c| (c.source().unwrap(), c.confidence()))
            .collect()
    }

    #[test]
    fn the_one_who_sings_most_is_lead() {
        // Show me Your Face on the fixture: VOX 2 sings 54 %, VOX 1 / 3 36-38 % and 8-11 dB quieter
        let strips = vec![
            vocal("VOX 1", 1, 0.36, -39.6),
            vocal("VOX 2", 2, 0.54, -31.3),
            vocal("VOX 3", 3, 0.38, -42.2),
        ];
        let cls = Identifier::default().classify_show(&strips);
        let r = roles(&cls);
        assert_eq!(r[1].0, SourceType::LeadVocal);
        assert!(r[1].1 >= ROLE_CONFIDENT, "{r:?}");
        for i in [0, 2] {
            assert_eq!(r[i].0, SourceType::BackingVocal);
            assert!(r[i].1 >= ROLE_CONFIDENT, "{r:?}");
        }
        assert!(cls[0].notes[0].contains("sings less than VOX 2"));
    }

    #[test]
    fn a_blend_of_equals_is_unclear() {
        // Holy Forever: 62 / 62 / 54 % at similar levels
        let strips = vec![
            vocal("VOX 1", 1, 0.62, -31.8),
            vocal("VOX 2", 2, 0.62, -28.1),
            vocal("VOX 3", 3, 0.54, -28.3),
        ];
        let cls = Identifier::default().classify_show(&strips);
        let r = roles(&cls);
        assert_eq!(
            r.iter().filter(|x| x.0 == SourceType::LeadVocal).count(),
            1,
            "{r:?}"
        );
        assert!(r.iter().all(|x| x.1 < ROLE_CONFIDENT), "{r:?}");
        assert!(cls.iter().all(|c| c.notes[0].contains("unclear")));
        assert!(matches!(
            cls[0].best().unwrap().evidence.last(),
            Some(Evidence::VocalSplit { .. })
        ));
    }

    #[test]
    fn named_or_set_parts_are_kept_and_a_named_lead_makes_the_rest_backing() {
        let strips = vec![
            vocal("LV", 1, 0.3, -40.0),
            vocal("VOX 2", 2, 0.7, -25.0),
            vocal("VOX 3", 3, 0.6, -26.0),
        ];
        let cls = Identifier::default().classify_show(&strips);
        let r = roles(&cls);
        assert_eq!(r[0].0, SourceType::LeadVocal);
        assert_eq!(r[1].0, SourceType::BackingVocal);
        assert_eq!(r[2].0, SourceType::BackingVocal);
        assert!(cls[1].notes[0].contains("lead vocal is LV"));

        let mut id = Identifier::default();
        id.set_override(StripId::new("input", 3), Some(SourceType::LeadVocal));
        let strips = vec![
            vocal("VOX 1", 1, 0.62, -31.8),
            vocal("VOX 2", 2, 0.62, -28.1),
            vocal("VOX 3", 3, 0.54, -28.3),
        ];
        let cls = id.classify_show(&strips);
        let r = roles(&cls);
        assert_eq!(r[2], (SourceType::LeadVocal, 1.0));
        assert_eq!(r[0].0, SourceType::BackingVocal);
        assert_eq!(r[1].0, SourceType::BackingVocal);
    }

    #[test]
    fn a_single_vocal_or_no_audio_is_left_alone() {
        let id = Identifier::default();
        let one = vec![vocal("VOX", 1, 0.2, -30.0)];
        let cls = id.classify_show(&one);
        assert_eq!(cls[0].source(), Some(SourceType::LeadVocal));
        assert!(cls[0].notes.is_empty());
        let names = vec![StripInput::named("VOX 1"), StripInput::named("VOX 2")];
        let cls = id.classify_show(&names);
        assert!(cls.iter().all(|c| c.notes.is_empty()));
    }

    #[test]
    fn the_split_is_decided_over_the_whole_show() {
        // song 1 alone is borderline (margin 0.17 < 0.2: unclear), song 2 is clear; pooled over the show VOX 2
        // leads by a third: lead in both songs, at a confident level, with a note saying so
        let s1 = vec![
            vocal("VOX 1", 1, 0.50, -30.0),
            vocal("VOX 2", 2, 0.60, -30.0),
        ];
        let s2 = vec![
            vocal("VOX 1", 1, 0.30, -30.0),
            vocal("VOX 2", 2, 0.60, -30.0),
        ];
        let id = Identifier::default();
        assert!(roles(&id.classify_show(&s1))
            .iter()
            .all(|r| r.1 < ROLE_CONFIDENT));
        let cls = id.classify_shows(&[s1, s2]);
        for song in &cls {
            let r = roles(song);
            assert_eq!(r[1].0, SourceType::LeadVocal, "{r:?}");
            assert_eq!(r[0].0, SourceType::BackingVocal, "{r:?}");
            assert!(r.iter().all(|x| x.1 >= ROLE_CONFIDENT), "{r:?}");
            assert!(
                song[1].notes[0].starts_with("over the whole show (2 songs): lead vocal"),
                "{:?}",
                song[1].notes
            );
            assert_eq!(song[1].notes.len(), 1);
        }
        // a song whose own call disagrees with the show takes the show's
        let s1 = vec![
            vocal("VOX 1", 1, 0.30, -30.0),
            vocal("VOX 2", 2, 0.70, -30.0),
        ];
        let s2 = vec![
            vocal("VOX 1", 1, 0.70, -30.0),
            vocal("VOX 2", 2, 0.30, -30.0),
        ];
        let s3 = vec![
            vocal("VOX 1", 1, 0.20, -30.0),
            vocal("VOX 2", 2, 0.80, -30.0),
        ];
        assert_eq!(roles(&id.classify_show(&s2))[0].0, SourceType::LeadVocal);
        let cls = id.classify_shows(&[s1, s2, s3]);
        for song in &cls {
            assert_eq!(roles(song)[1].0, SourceType::LeadVocal);
        }
        // one song: the same as classify_show
        let s = vec![
            vocal("VOX 1", 1, 0.36, -39.6),
            vocal("VOX 2", 2, 0.54, -31.3),
        ];
        assert_eq!(
            id.classify_shows(std::slice::from_ref(&s))[0],
            id.classify_show(&s)
        );
    }

    #[test]
    fn pooled_cues_are_window_weighted() {
        let a = vocal("A", 1, 0.2, -30.0).descriptor.unwrap().pitch.unwrap();
        let mut b = vocal("A", 1, 0.8, -20.0).descriptor.unwrap().pitch.unwrap();
        b.windows = 1200;
        let p = PitchStats::pool(&[&a, &b]).unwrap();
        assert_eq!(p.windows, 1600);
        assert!((p.sung_fraction - 0.65).abs() < 1e-5, "{p:?}");
        assert!((p.level_p90_dbfs + 22.5).abs() < 1e-4, "{p:?}");
        assert!(PitchStats::pool(&[]).is_none());
    }
}
