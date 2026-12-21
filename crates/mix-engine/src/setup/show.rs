//! M081: setup advice for a whole show: several songs, each with its own reference and the channels measured while
//! it played, become **one** report for the console (the drum kit, the preamps and the amps are the same all night).
//!
//! Per song the report is built as before ([`super::report`], kept as is in [`ShowReport::songs`]); the show
//! report then decides each aspect once:
//!
//! | aspect | show rule |
//! |---|---|
//! | trim (input taps) | gain staging from the **loudest song** of the channel: its active level, the show's highest (true) peak; idle only when idle in every song |
//! | drum tuning / damping, drive | **median** of the per-song numbers (reference and yours) compared once; advised only when no two songs point in opposite directions (each beyond half the threshold) |
//! | low cut, EQ, compressor, gate, reverb / delay | item by item (same id): advised when at least half of the songs that compared the channel advise it, and none the opposite way; the median song's item stands for the show at confidence × the share of songs that agree |
//!
//! Disagreement is never averaged into advice: the aspect gets a channel note naming the spread ("references
//! disagree: ring 431 ms (I Know) … 866 ms (Holy), yours 325–375 ms"), and [`ShowReport::spreads`] has the per-song
//! numbers, directions and the verdict of every aspect.

use mix_core::ids::StripId;
use mix_core::setup::{DriveSummary, DrumSummary, StemSetup};
use mix_core::StemTargets;
use mix_knowledge::KnowledgeBase;
use serde::{Deserialize, Serialize};

use super::channel;
use super::{
    report, th, AdviceItem, AdviceKind, CaptureTap, ChannelAdvice, ChannelCapture, Ctx, FxAdvice,
    ReferenceDepth, SetupConfig, SetupInput, SetupReport,
};
use crate::plan::{ConsoleState, PlanConfig, Remit};

/// One song of the show: its reference's stems and the channels measured while it played.
#[derive(Clone, Copy)]
pub struct ShowSong<'a> {
    /// Song / reference label ("Holy Forever").
    pub label: &'a str,
    pub reference: Option<&'a StemTargets>,
    pub channels: &'a [ChannelCapture],
}

/// Inputs of [`show_report`].
#[derive(Clone, Copy)]
pub struct ShowInput<'a> {
    pub songs: &'a [ShowSong<'a>],
    pub state: &'a ConsoleState,
    pub remit: Remit<'a>,
}

/// One song's own report.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SongReport {
    pub label: String,
    pub report: SetupReport,
}

/// What the show did with an aspect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Advised for the show.
    Advised,
    /// The songs agree, but the show's median is within the threshold: nothing to change.
    Within,
    /// Songs point in opposite directions: not advised, a note names the spread.
    Inconsistent,
    /// Advised by fewer than half of the songs that compared the channel: not advised.
    Minority,
}

/// One song's number for an aspect.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SongValue {
    pub song: String,
    pub reference: Option<f64>,
    pub yours: Option<f64>,
    /// −1 / 0 / +1: the way this song alone would move the aspect (0: within half the threshold or no item).
    pub direction: i8,
    /// The song's own report has an item for it.
    pub advised: bool,
}

/// An aspect of one channel (or FX slot) across the show.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AspectSpread {
    pub strip: StripId,
    pub name: String,
    /// Item aspect (`trim`, `drum.damping`, `eq:lowmid`, `reverb.decay`...).
    pub aspect: String,
    pub kind: AdviceKind,
    pub unit: String,
    pub songs: Vec<SongValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_median: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yours_median: Option<f64>,
    pub verdict: Verdict,
}

/// The show's setup report.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShowReport {
    /// The advice for the show (same shape as a song's report; ids are the same, so dismissals carry over).
    pub report: SetupReport,
    /// Each song's own report.
    pub songs: Vec<SongReport>,
    /// Per channel / FX slot and aspect: the songs' numbers, directions and what the show made of them.
    pub spreads: Vec<AspectSpread>,
}

/// Median (`None` when empty).
fn median(v: &[f64]) -> Option<f64> {
    let mut s: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    if s.is_empty() {
        return None;
    }
    s.sort_by(f64::total_cmp);
    let n = s.len();
    Some(if n % 2 == 1 {
        s[n / 2]
    } else {
        0.5 * (s[n / 2 - 1] + s[n / 2])
    })
}

/// −1 / 0 / +1 for `x` against a dead zone of ± `dead`.
fn dir(x: f64, dead: f64) -> i8 {
    if x > dead {
        1
    } else if x < -dead {
        -1
    } else {
        0
    }
}

/// Directions that disagree (both up and down present).
fn opposed(dirs: impl IntoIterator<Item = i8>) -> bool {
    let (mut up, mut down) = (false, false);
    for d in dirs {
        up |= d > 0;
        down |= d < 0;
    }
    up && down
}

fn depth_rank(d: ReferenceDepth) -> u8 {
    match d {
        ReferenceDepth::None => 0,
        ReferenceDepth::Coarse => 1,
        ReferenceDepth::Fine => 2,
    }
}

/// The direction of an item for the consistency check: the sign of reference − yours of its first evidence with
/// both numbers (EQ: the sign of the band's gain); 0 when it has none.
fn item_direction(i: &AdviceItem) -> i8 {
    if let Some(e) = i
        .evidence
        .iter()
        .find(|e| e.reference.is_some() && e.yours.is_some())
    {
        return dir(e.reference.unwrap_or(0.0) - e.yours.unwrap_or(0.0), 1e-9);
    }
    i.evidence
        .iter()
        .find_map(|e| e.yours)
        .map_or(0, |y| dir(y, 1e-9))
}

/// The number an item is ranked by (the median song's item stands for the show): reference − yours, or yours.
fn item_value(i: &AdviceItem) -> Option<(Option<f64>, Option<f64>, f64, String)> {
    let e = i
        .evidence
        .iter()
        .find(|e| e.reference.is_some() && e.yours.is_some())
        .or_else(|| i.evidence.iter().find(|e| e.yours.is_some()))?;
    let key = e.yours.unwrap_or(0.0) - e.reference.unwrap_or(0.0);
    Some((e.reference, e.yours, key, e.unit.clone()))
}

/// The corner of a low-cut item (`... low cut at 177 Hz`, `... 1.2 kHz`), from its title.
fn low_cut_hz(i: &AdviceItem) -> Option<f64> {
    let t = i.title.rsplit_once("low cut at ")?.1;
    let mut w = t.split_whitespace();
    let v: f64 = w.next()?.parse().ok()?;
    Some(if w.next() == Some("kHz") {
        v * 1000.0
    } else {
        v
    })
}

/// The aspect part of a stable id (`setup:input.4:drum.damping` → `drum.damping`).
fn aspect_of(id: &str) -> String {
    id.splitn(3, ':').nth(2).unwrap_or(id).to_string()
}

fn ms_list(v: &[(String, f64)], unit: &str) -> String {
    v.iter()
        .map(|(l, x)| format!("{x:.0} {unit} ({l})"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Build the show report: each song's report, then one decision per channel and aspect (see the module docs).
pub fn show_report(input: &ShowInput<'_>, kb: &KnowledgeBase, cfg: &SetupConfig) -> ShowReport {
    let songs: Vec<SongReport> = input
        .songs
        .iter()
        .map(|s| SongReport {
            label: s.label.to_string(),
            report: report(
                &SetupInput {
                    reference: s.reference,
                    channels: s.channels,
                    state: input.state,
                    remit: input.remit,
                },
                kb,
                cfg,
            ),
        })
        .collect();
    let plan_cfg = PlanConfig::from_kb(kb);
    let ctx_for = |si: usize| Ctx {
        input: SetupInput {
            reference: input.songs.get(si).and_then(|s| s.reference),
            channels: input.songs.get(si).map_or(&[], |s| s.channels),
            state: input.state,
            remit: input.remit,
        },
        cfg,
        plan_cfg: plan_cfg.clone(),
    };
    let s = cfg.scrutiny.max(0.05);
    let mut spreads = Vec::new();
    // every strip, in order of first appearance
    let mut strips: Vec<StripId> = Vec::new();
    for song in input.songs {
        for c in song.channels {
            if !strips.contains(&c.strip) {
                strips.push(c.strip.clone());
            }
        }
    }
    let labels: Vec<&str> = input.songs.iter().map(|s| s.label).collect();
    let mut channels = Vec::new();
    for strip in &strips {
        let caps: Vec<Option<&ChannelCapture>> = input
            .songs
            .iter()
            .map(|s| s.channels.iter().find(|c| &c.strip == strip))
            .collect();
        let advs: Vec<Option<&ChannelAdvice>> = songs
            .iter()
            .map(|r| r.report.channels.iter().find(|c| &c.strip == strip))
            .collect();
        let Some(first) = caps.iter().flatten().next() else {
            continue;
        };
        let compared: Vec<usize> = (0..songs.len())
            .filter(|&i| advs[i].is_some_and(|a| a.stem.is_some()))
            .collect();
        // the song standing for the channel's rebuilt items: the best stem match among the compared songs
        let rep = compared.iter().copied().max_by(|&a, &b| {
            let q = |i: usize| {
                advs[i]
                    .and_then(|a| a.stem.as_ref())
                    .map_or(0.0, |m| m.factor * m.stem_confidence)
            };
            q(a).total_cmp(&q(b)).then(b.cmp(&a))
        });
        let mut adv = ChannelAdvice {
            strip: strip.clone(),
            name: first.name.clone(),
            source: rep.and_then(|i| caps[i]).unwrap_or(first).source.clone(),
            stem: rep.and_then(|i| advs[i]).and_then(|a| a.stem.clone()),
            notes: Vec::new(),
            items: Vec::new(),
        };
        channel_notes(&caps, &advs, &labels, &mut adv);
        let ctx = ctx_for(rep.unwrap_or(0));
        show_trim(&ctx, &caps, &labels, &advs, s, &mut adv, &mut spreads);
        if let Some(rep) = rep {
            show_drums(
                &ctx,
                &ctx_for,
                input,
                &caps,
                &advs,
                &compared,
                rep,
                &labels,
                s,
                &mut adv,
                &mut spreads,
            );
            show_drive(
                input,
                &caps,
                &advs,
                &compared,
                rep,
                &labels,
                s,
                &mut adv,
                &mut spreads,
            );
        }
        let per_song: Vec<Vec<&AdviceItem>> = advs
            .iter()
            .map(|a| {
                a.map(|a| {
                    a.items
                        .iter()
                        .filter(|i| {
                            matches!(
                                i.kind,
                                AdviceKind::LowCut
                                    | AdviceKind::Eq
                                    | AdviceKind::Compressor
                                    | AdviceKind::Gate
                            )
                        })
                        .collect()
                })
                .unwrap_or_default()
            })
            .collect();
        let (items, notes, sp) = vote(strip, &adv.name, &per_song, &compared, &labels);
        adv.items.extend(items);
        adv.notes.extend(notes);
        spreads.extend(sp);
        adv.items.retain(|i| i.confidence >= cfg.min_confidence);
        adv.items
            .sort_by(|a, b| a.kind.cmp(&b.kind).then(a.id.cmp(&b.id)));
        channels.push(adv);
    }
    // FX slots: the same vote, over the songs with a reference
    let with_ref: Vec<usize> = (0..songs.len())
        .filter(|&i| songs[i].report.depth != ReferenceDepth::None)
        .collect();
    let mut slots: Vec<StripId> = Vec::new();
    for r in &songs {
        for f in &r.report.fx {
            if !slots.contains(&f.slot) {
                slots.push(f.slot.clone());
            }
        }
    }
    let mut fx = Vec::new();
    let mut fx_notes = Vec::new();
    for slot in &slots {
        let per: Vec<Option<&FxAdvice>> = songs
            .iter()
            .map(|r| r.report.fx.iter().find(|f| &f.slot == slot))
            .collect();
        let Some(first) = per.iter().flatten().next() else {
            continue;
        };
        let per_song: Vec<Vec<&AdviceItem>> = per
            .iter()
            .map(|f| f.map(|f| f.items.iter().collect()).unwrap_or_default())
            .collect();
        let (mut items, notes, sp) = vote(slot, &first.model, &per_song, &with_ref, &labels);
        items.retain(|i| i.confidence >= cfg.min_confidence);
        fx_notes.extend(notes.into_iter().map(|n| format!("{slot}: {n}")));
        spreads.extend(sp);
        if items.is_empty() {
            continue;
        }
        let mut chans: Vec<StripId> = Vec::new();
        for f in per.iter().flatten() {
            for c in &f.channels {
                if !chans.contains(c) {
                    chans.push(c.clone());
                }
            }
        }
        fx.push(FxAdvice {
            slot: slot.clone(),
            model: first.model.clone(),
            kind: first.kind,
            channels: chans,
            items,
        });
    }
    let depth = songs
        .iter()
        .map(|r| r.report.depth)
        .max_by_key(|d| depth_rank(*d))
        .unwrap_or(ReferenceDepth::None);
    let mut notes = vec![format!(
        "show of {} song{} ({}): trims from each channel's loudest song; tuning, damping and drive from the songs' \
         median, other items where at least half of the songs agree; where songs disagree there is a note instead \
         of advice",
        songs.len(),
        if songs.len() == 1 { "" } else { "s" },
        labels.join(", ")
    )];
    for r in &songs {
        for n in &r.report.notes {
            notes.push(format!("{}: {n}", r.label));
        }
    }
    notes.extend(fx_notes);
    ShowReport {
        report: SetupReport {
            depth,
            channels,
            fx,
            notes,
        },
        songs,
        spreads,
    }
}

/// Channel notes: those every song has as they are, the others with the song's label; idle songs summarised.
fn channel_notes(
    caps: &[Option<&ChannelCapture>],
    advs: &[Option<&ChannelAdvice>],
    labels: &[&str],
    adv: &mut ChannelAdvice,
) {
    let present: Vec<usize> = (0..advs.len()).filter(|&i| advs[i].is_some()).collect();
    let idle: Vec<&str> = (0..caps.len())
        .filter(|&i| caps[i].is_some_and(channel::idle))
        .map(|i| labels[i])
        .collect();
    if !idle.is_empty() {
        adv.notes.push(if idle.len() == present.len() {
            "barely any signal in every song (only bleed): not compared".to_string()
        } else {
            format!(
                "idle in {} (only bleed): not compared there",
                idle.join(", ")
            )
        });
    }
    let mut seen: Vec<String> = Vec::new();
    for &i in &present {
        for n in &advs[i].map(|a| a.notes.clone()).unwrap_or_default() {
            if n.starts_with("barely any signal") {
                continue;
            }
            let everywhere = present
                .iter()
                .all(|&j| advs[j].is_some_and(|a| a.notes.contains(n)));
            let text = if everywhere || present.len() == 1 {
                n.clone()
            } else {
                format!("{}: {n}", labels[i])
            };
            if !seen.contains(&text) {
                seen.push(text);
            }
        }
    }
    adv.notes.extend(seen);
}

/// Whole-show gain staging: the channel's loudest song (highest active level) with the show's highest peaks.
#[allow(clippy::too_many_arguments)]
fn show_trim(
    ctx: &Ctx<'_>,
    caps: &[Option<&ChannelCapture>],
    labels: &[&str],
    advs: &[Option<&ChannelAdvice>],
    s: f32,
    adv: &mut ChannelAdvice,
    spreads: &mut Vec<AspectSpread>,
) {
    let set = ctx.settings(&adv.strip);
    let inputs: Vec<(usize, &ChannelCapture)> = caps
        .iter()
        .enumerate()
        .filter_map(|(i, c)| c.filter(|c| c.tap == CaptureTap::Input).map(|c| (i, c)))
        .collect();
    let mut tmp = ChannelAdvice {
        items: Vec::new(),
        notes: Vec::new(),
        ..adv.clone()
    };
    if inputs.is_empty() {
        // processed captures: the clipping check of the song with the highest true peak
        if let Some(c) = caps.iter().flatten().max_by(|a, b| {
            a.summary
                .gain
                .true_peak_dbtp
                .total_cmp(&b.summary.gain.true_peak_dbtp)
        }) {
            channel::trim(ctx, c, &set, &mut tmp);
        }
        adv.items.extend(tmp.items);
        return;
    }
    let playing: Vec<(usize, &ChannelCapture)> = inputs
        .iter()
        .copied()
        .filter(|(_, c)| !channel::idle(c))
        .collect();
    let per_song: Vec<SongValue> = inputs
        .iter()
        .map(|&(i, c)| {
            let rec = channel::trim_rec(&c.summary.gain);
            let idle = channel::idle(c);
            SongValue {
                song: labels[i].to_string(),
                reference: None,
                yours: (!idle).then_some(rec as f64),
                direction: if idle {
                    0
                } else {
                    dir(rec as f64, (th::TRIM_DB * s) as f64)
                },
                advised: !idle
                    && advs[i].is_some_and(|a| a.items.iter().any(|x| x.kind == AdviceKind::Trim)),
            }
        })
        .collect();
    let Some(&(li, loud)) = playing.iter().max_by(|a, b| {
        a.1.summary
            .gain
            .active_rms_dbfs
            .total_cmp(&b.1.summary.gain.active_rms_dbfs)
    }) else {
        // idle in every song: the idle note of the loudest one
        if let Some((_, c)) = inputs.iter().max_by(|a, b| {
            a.1.summary
                .gain
                .peak_dbfs
                .total_cmp(&b.1.summary.gain.peak_dbfs)
        }) {
            channel::trim(ctx, c, &set, &mut tmp);
        }
        adv.items.extend(tmp.items);
        return;
    };
    let mut c = loud.clone();
    let target = mix_setup::gain::GainTarget::default();
    let g = &mut c.summary.gain;
    for (_, o) in &playing {
        g.peak_dbfs = g.peak_dbfs.max(o.summary.gain.peak_dbfs);
        g.true_peak_dbtp = g.true_peak_dbtp.max(o.summary.gain.true_peak_dbtp);
    }
    g.recommended_trim_db =
        (target.average_dbfs - g.active_rms_dbfs).min(target.peak_dbfs - g.true_peak_dbtp);
    let show_rec = channel::trim_rec(g);
    channel::trim(ctx, &c, &set, &mut tmp);
    let levels = playing
        .iter()
        .map(|(i, o)| {
            format!(
                "{} {:.1} / {:.1} dBFS",
                labels[*i], o.summary.gain.active_rms_dbfs, o.summary.gain.peak_dbfs
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    for it in &mut tmp.items {
        if !channel::idle(&c) && playing.len() > 1 {
            it.title
                .push_str(&format!(" — whole show, loudest in {}", labels[li]));
        }
        it.detail.push_str(&format!(
            "; whole show: the loudest song's level with the show's highest peak (average / peak per song: {levels})"
        ));
    }
    let verdict = if tmp.items.is_empty() {
        Verdict::Within
    } else {
        Verdict::Advised
    };
    if playing.len() < inputs.len() {
        let idle: Vec<&str> = inputs
            .iter()
            .filter(|(_, c)| channel::idle(c))
            .map(|(i, _)| labels[*i])
            .collect();
        adv.notes.push(format!(
            "gain staged from the songs it plays in (idle in {})",
            idle.join(", ")
        ));
    }
    spreads.push(AspectSpread {
        strip: adv.strip.clone(),
        name: adv.name.clone(),
        aspect: "trim".into(),
        kind: AdviceKind::Trim,
        unit: "dB".into(),
        songs: per_song,
        reference_median: None,
        yours_median: Some(show_rec as f64),
        verdict,
    });
    adv.items.extend(tmp.items);
}

/// The reference stem a song compared the channel with.
fn song_stem<'a>(
    input: &'a ShowInput<'a>,
    advs: &[Option<&ChannelAdvice>],
    i: usize,
) -> Option<&'a StemSetup> {
    let k = advs[i]?.stem.as_ref()?.stem;
    input.songs[i].reference?.setup.get(&k)
}

/// Drum tuning and damping from the songs' medians, gated on direction consistency.
#[allow(clippy::too_many_arguments)]
fn show_drums<'c>(
    ctx: &Ctx<'_>,
    ctx_for: &dyn Fn(usize) -> Ctx<'c>,
    input: &ShowInput<'_>,
    caps: &[Option<&ChannelCapture>],
    advs: &[Option<&ChannelAdvice>],
    compared: &[usize],
    rep: usize,
    labels: &[&str],
    s: f32,
    adv: &mut ChannelAdvice,
    spreads: &mut Vec<AspectSpread>,
) {
    let (Some(rep_cap), Some(rep_stem)) = (caps[rep], song_stem(input, advs, rep)) else {
        return;
    };
    let inst = mix_setup::Instrument::from_name(&rep_cap.summary.instrument);
    if !inst.is_drum() {
        return;
    }
    let toms = matches!(
        inst,
        mix_setup::Instrument::Tom | mix_setup::Instrument::FloorTom
    );
    // (song, reference, yours); a tom's reference pitch is that song's matched cluster (M082), `None` when the
    // song's reference resolves no tom for it
    let mut pairs: Vec<(usize, &DrumSummary, &DrumSummary)> = Vec::new();
    let mut tom_pitch: Vec<Option<(f32, f32)>> = Vec::new();
    for &i in compared {
        let (Some(c), Some(st)) = (caps[i], song_stem(input, advs, i)) else {
            continue;
        };
        if let (Some(r), Some(y)) = (&st.summary.drum, &c.summary.drum) {
            pairs.push((i, r, y));
            tom_pitch.push(match input.songs[i].reference {
                Some(t) if toms => match super::toms::reference(&ctx_for(i), c, t, r) {
                    super::toms::TomRef::Cluster { tom, .. } => {
                        Some((tom.fundamental_hz, tom.confidence))
                    }
                    super::toms::TomRef::Unmatched { .. } => None,
                    super::toms::TomRef::Stem => Some((r.fundamental_hz, 0.0)),
                },
                _ => Some((r.fundamental_hz, 0.0)),
            });
        }
    }
    if pairs.is_empty() {
        return;
    }
    // the reference pitch each song compared with
    let ref_f0 = |k: usize| tom_pitch[k].map_or(0.0, |p| p.0);
    let has =
        |i: usize, k: AdviceKind| advs[i].is_some_and(|a| a.items.iter().any(|x| x.kind == k));
    let factor = adv.stem.as_ref().map_or(1.0, |m| m.factor);
    // ---- tuning: songs whose report compared it (not a sympathetic ring, not a tom too far from the stem)
    let suppressed = |i: usize| {
        advs[i].is_some_and(|a| {
            a.notes
                .iter()
                .any(|n| n.contains("tuning not compared") || n.contains("to compare its tuning"))
        })
    };
    let tune: Vec<(usize, &(usize, &DrumSummary, &DrumSummary))> = pairs
        .iter()
        .enumerate()
        .filter(|(k, (i, _, y))| !suppressed(*i) && ref_f0(*k) > 0.0 && y.fundamental_hz > 0.0)
        .collect();
    let tune_f0: Vec<f32> = tune.iter().map(|(k, _)| ref_f0(*k)).collect();
    let clustered: Vec<f64> = tune
        .iter()
        .filter_map(|(k, _)| tom_pitch[*k].filter(|p| p.1 > 0.0).map(|p| p.1 as f64))
        .collect();
    let tune: Vec<&(usize, &DrumSummary, &DrumSummary)> = tune.into_iter().map(|t| t.1).collect();
    if !tune.is_empty() {
        let lim = if inst == mix_setup::Instrument::Snare {
            th::TUNE_SNARE_ST
        } else {
            th::TUNE_ST
        } * s;
        let st: Vec<f64> = tune
            .iter()
            .zip(&tune_f0)
            .map(|((_, _, y), rf)| 12.0 * (*rf as f64 / y.fundamental_hz as f64).log2())
            .collect();
        let dirs: Vec<i8> = st.iter().map(|x| dir(*x, lim as f64 / 2.0)).collect();
        let lr = median(&tune_f0.iter().map(|f| (*f as f64).ln()).collect::<Vec<_>>())
            .map(f64::exp)
            .unwrap_or(0.0) as f32;
        let ly = median(
            &tune
                .iter()
                .map(|(_, _, y)| (y.fundamental_hz as f64).ln())
                .collect::<Vec<_>>(),
        )
        .map(f64::exp)
        .unwrap_or(0.0) as f32;
        let r_med = with_f0(tune[0].1, lr, tune.iter().map(|t| t.1));
        let y_med = with_f0(tune[0].2, ly, tune.iter().map(|t| t.2));
        // toms: each song already chose its tom; the rebuild compares with the median pitch as is (the stem path,
        // factor 0.6) and gets the matched-cluster trust back (0.85 × the clusters' median confidence)
        let f = match median(&clustered) {
            Some(c) if toms => factor * 0.85 / 0.6 * c as f32,
            _ => factor,
        };
        let mut items = rebuild_drum(ctx, rep_cap, rep_stem, &r_med, &y_med, f, adv, true);
        if toms {
            for i in &mut items {
                if i.kind == AdviceKind::DrumTuning && !clustered.is_empty() {
                    i.detail = "compared with the reference tom matched to this tom in each song (the toms stem's \
                                pitch clusters, matched by pitch order): the median over the songs"
                        .into();
                }
            }
        }
        let item = items.into_iter().find(|i| i.kind == AdviceKind::DrumTuning);
        let values: Vec<(String, f64)> = tune
            .iter()
            .zip(&tune_f0)
            .map(|((i, _, _), rf)| (labels[*i].to_string(), *rf as f64))
            .collect();
        let verdict = finish(
            adv,
            item,
            &dirs,
            tune.len(),
            || {
                format!(
                    "{}: tuning not advised for the show: the references disagree (fundamental {}; yours {:.0} Hz)",
                    adv_name(caps),
                    ms_list(&values, "Hz"),
                    ly
                )
            },
            &format!(
                "show: median of {} song{} (reference {})",
                tune.len(),
                if tune.len() == 1 { "" } else { "s" },
                ms_list(&values, "Hz")
            ),
        );
        spreads.push(AspectSpread {
            strip: adv.strip.clone(),
            name: adv.name.clone(),
            aspect: "drum.tuning".into(),
            kind: AdviceKind::DrumTuning,
            unit: "Hz".into(),
            songs: tune
                .iter()
                .zip(&dirs)
                .zip(&tune_f0)
                .map(|(((i, _, y), d), rf)| SongValue {
                    song: labels[*i].to_string(),
                    reference: Some(*rf as f64),
                    yours: Some(y.fundamental_hz as f64),
                    direction: *d,
                    advised: has(*i, AdviceKind::DrumTuning),
                })
                .collect(),
            reference_median: Some(lr as f64),
            yours_median: Some(ly as f64),
            verdict,
        });
    }
    // ---- damping
    let ring: Vec<&(usize, &DrumSummary, &DrumSummary)> = pairs
        .iter()
        .filter(|(_, r, y)| r.ring_t60_ms > 0.0 && y.ring_t60_ms > 0.0)
        .collect();
    if !ring.is_empty() {
        let lim = (th::RING_RATIO.powf(s) as f64).ln();
        let lr: Vec<f64> = ring
            .iter()
            .map(|(_, r, y)| (r.ring_t60_ms as f64 / y.ring_t60_ms as f64).ln())
            .collect();
        let dirs: Vec<i8> = lr.iter().map(|x| dir(*x, lim / 2.0)).collect();
        let rm = median(
            &ring
                .iter()
                .map(|(_, r, _)| r.ring_t60_ms as f64)
                .collect::<Vec<_>>(),
        )
        .unwrap_or(0.0) as f32;
        let ym = median(
            &ring
                .iter()
                .map(|(_, _, y)| y.ring_t60_ms as f64)
                .collect::<Vec<_>>(),
        )
        .unwrap_or(0.0) as f32;
        let mut r_med = ring[0].1.clone();
        r_med.ring_t60_ms = rm;
        r_med.confidence = med_conf(ring.iter().map(|t| t.1));
        let mut y_med = ring[0].2.clone();
        y_med.ring_t60_ms = ym;
        y_med.confidence = med_conf(ring.iter().map(|t| t.2));
        let items = rebuild_drum(ctx, rep_cap, rep_stem, &r_med, &y_med, factor, adv, false);
        let item = items
            .into_iter()
            .find(|i| i.kind == AdviceKind::DrumDamping);
        let refs: Vec<(String, f64)> = ring
            .iter()
            .map(|(i, r, _)| (labels[*i].to_string(), r.ring_t60_ms as f64))
            .collect();
        let (ylo, yhi) = ring.iter().fold((f32::MAX, f32::MIN), |(a, b), t| {
            (a.min(t.2.ring_t60_ms), b.max(t.2.ring_t60_ms))
        });
        let verdict = finish(
            adv,
            item,
            &dirs,
            ring.len(),
            || {
                format!(
                    "{}: damping not advised for the show: the references disagree (ring {}; yours {:.0}–{:.0} ms)",
                    adv_name(caps),
                    ms_list(&refs, "ms"),
                    ylo,
                    yhi
                )
            },
            &format!(
                "show: median of {} song{} (reference ring {}; yours {:.0}–{:.0} ms)",
                ring.len(),
                if ring.len() == 1 { "" } else { "s" },
                ms_list(&refs, "ms"),
                ylo,
                yhi
            ),
        );
        spreads.push(AspectSpread {
            strip: adv.strip.clone(),
            name: adv.name.clone(),
            aspect: "drum.damping".into(),
            kind: AdviceKind::DrumDamping,
            unit: "ms".into(),
            songs: ring
                .iter()
                .zip(&dirs)
                .map(|((i, r, y), d)| SongValue {
                    song: labels[*i].to_string(),
                    reference: Some(r.ring_t60_ms as f64),
                    yours: Some(y.ring_t60_ms as f64),
                    direction: *d,
                    advised: has(*i, AdviceKind::DrumDamping),
                })
                .collect(),
            reference_median: Some(rm as f64),
            yours_median: Some(ym as f64),
            verdict,
        });
    }
}

fn adv_name(caps: &[Option<&ChannelCapture>]) -> String {
    caps.iter()
        .flatten()
        .next()
        .map_or_else(String::new, |c| c.name.clone())
}

fn med_conf<'a>(it: impl Iterator<Item = &'a DrumSummary>) -> f32 {
    median(&it.map(|d| d.confidence as f64).collect::<Vec<_>>()).unwrap_or(0.0) as f32
}

/// `d` with the fundamental `f0` (and its note) and the median confidence of `all`.
fn with_f0<'a>(
    d: &DrumSummary,
    f0: f32,
    all: impl Iterator<Item = &'a DrumSummary>,
) -> DrumSummary {
    let mut o = d.clone();
    o.fundamental_hz = f0;
    o.note = mix_setup::notes::note_of(f0).name;
    o.confidence = med_conf(all);
    o
}

/// The drum items [`channel::drum`] gives for these summaries (with `notes`, its notes are merged into `adv`). The
/// summaries are the show's medians: the reference's tom clusters are left out (each song matched its own).
#[allow(clippy::too_many_arguments)]
fn rebuild_drum(
    ctx: &Ctx<'_>,
    cap: &ChannelCapture,
    stem: &StemSetup,
    r: &DrumSummary,
    y: &DrumSummary,
    factor: f32,
    adv: &mut ChannelAdvice,
    notes: bool,
) -> Vec<AdviceItem> {
    let mut c = cap.clone();
    c.summary.drum = Some(y.clone());
    let mut st = stem.clone();
    let mut r = r.clone();
    r.toms.clear();
    st.summary.drum = Some(r);
    let t = ctx.input.reference.cloned().unwrap_or_default();
    let mut tmp = ChannelAdvice {
        items: Vec::new(),
        notes: Vec::new(),
        ..adv.clone()
    };
    channel::drum(ctx, &c, &t, &st, factor, &mut tmp);
    if !notes {
        return tmp.items;
    }
    for n in tmp.notes {
        if !adv.notes.contains(&n) {
            adv.notes.push(n);
        }
    }
    tmp.items
}

/// Keep the rebuilt `item` when the songs agree (confidence × the share of songs pointing its way), else a note.
fn finish(
    adv: &mut ChannelAdvice,
    item: Option<AdviceItem>,
    dirs: &[i8],
    n: usize,
    disagree: impl FnOnce() -> String,
    detail: &str,
) -> Verdict {
    if opposed(dirs.iter().copied()) {
        adv.notes.push(disagree());
        return Verdict::Inconsistent;
    }
    let Some(mut item) = item else {
        return Verdict::Within;
    };
    let way = dirs.iter().copied().find(|d| *d != 0).unwrap_or(0);
    let agree = dirs
        .iter()
        .filter(|d| **d == way && way != 0)
        .count()
        .max(1);
    item.confidence *= agree as f32 / n.max(1) as f32;
    item.detail.push_str(&format!("; {detail}"));
    adv.items.push(item);
    Verdict::Advised
}

/// Drive from the songs' median scores, gated on direction consistency.
#[allow(clippy::too_many_arguments)]
fn show_drive(
    input: &ShowInput<'_>,
    caps: &[Option<&ChannelCapture>],
    advs: &[Option<&ChannelAdvice>],
    compared: &[usize],
    rep: usize,
    labels: &[&str],
    s: f32,
    adv: &mut ChannelAdvice,
    spreads: &mut Vec<AspectSpread>,
) {
    let (Some(rep_cap), Some(rep_stem)) = (caps[rep], song_stem(input, advs, rep)) else {
        return;
    };
    let mut pairs: Vec<(usize, &DriveSummary, &DriveSummary)> = Vec::new();
    for &i in compared {
        let (Some(c), Some(st)) = (caps[i], song_stem(input, advs, i)) else {
            continue;
        };
        // only readings of a single line on both sides are compared (the per-song report notes the rest)
        if let (Some(r), Some(y)) = (&st.summary.drive, &c.summary.drive) {
            if r.line && y.line {
                pairs.push((i, r, y));
            }
        }
    }
    if pairs.is_empty() {
        return;
    }
    let role = rep_cap
        .source
        .clone()
        .unwrap_or_else(|| rep_cap.name.clone());
    if !matches!(
        mix_setup::Instrument::from_role(&role),
        mix_setup::Instrument::ElectricGuitar | mix_setup::Instrument::Bass
    ) {
        return;
    }
    let dirs: Vec<i8> = pairs
        .iter()
        .map(|(_, r, y)| {
            dir(
                (r.score - y.score) as f64,
                (th::DRIVE_SCORE * s) as f64 / 2.0,
            )
        })
        .collect();
    let med = |f: &dyn Fn(&(usize, &DriveSummary, &DriveSummary)) -> f32| {
        median(&pairs.iter().map(|p| f(p) as f64).collect::<Vec<_>>()).unwrap_or(0.0) as f32
    };
    let summ = |score: f32, conf: f32, line: bool| DriveSummary {
        class: mix_setup::summary::drive_class_name(mix_setup::drive::class_of(score)).into(),
        score,
        confidence: conf,
        line,
    };
    let r_med = summ(
        med(&|p| p.1.score),
        med(&|p| p.1.confidence),
        pairs.iter().all(|p| p.1.line),
    );
    let y_med = summ(
        med(&|p| p.2.score),
        med(&|p| p.2.confidence),
        pairs.iter().all(|p| p.2.line),
    );
    let mut c = rep_cap.clone();
    c.summary.drive = Some(y_med.clone());
    let mut st = rep_stem.clone();
    st.summary.drive = Some(r_med.clone());
    let mut tmp = ChannelAdvice {
        items: Vec::new(),
        notes: Vec::new(),
        ..adv.clone()
    };
    let factor = adv.stem.as_ref().map_or(1.0, |m| m.factor);
    channel::drive(&c, &role, &st, factor, &mut tmp);
    let values: Vec<String> = pairs
        .iter()
        .map(|(i, r, _)| format!("{} {:.2} ({})", r.class, r.score, labels[*i]))
        .collect();
    let item = tmp.items.into_iter().next();
    let verdict = finish(
        adv,
        item,
        &dirs,
        pairs.len(),
        || {
            format!(
                "{}: drive not advised for the show: the references disagree ({}; yours {} {:.2})",
                rep_cap.name,
                values.join(", "),
                y_med.class,
                y_med.score
            )
        },
        &format!(
            "show: median of {} song(s): reference {}",
            pairs.len(),
            values.join(", ")
        ),
    );
    spreads.push(AspectSpread {
        strip: adv.strip.clone(),
        name: adv.name.clone(),
        aspect: "drive".into(),
        kind: AdviceKind::Drive,
        unit: "0..1".into(),
        songs: pairs
            .iter()
            .zip(&dirs)
            .map(|((i, r, y), d)| SongValue {
                song: labels[*i].to_string(),
                reference: Some(r.score as f64),
                yours: Some(y.score as f64),
                direction: *d,
                advised: advs[*i]
                    .is_some_and(|a| a.items.iter().any(|x| x.kind == AdviceKind::Drive)),
            })
            .collect(),
        reference_median: Some(r_med.score as f64),
        yours_median: Some(y_med.score as f64),
        verdict,
    });
}

/// Item-by-item vote over the songs in `compared` (see the module docs): (items for the show, notes, spreads).
fn vote(
    strip: &StripId,
    name: &str,
    per_song: &[Vec<&AdviceItem>],
    compared: &[usize],
    labels: &[&str],
) -> (Vec<AdviceItem>, Vec<String>, Vec<AspectSpread>) {
    let mut ids: Vec<&str> = Vec::new();
    for items in per_song {
        for i in items {
            if !ids.contains(&i.id.as_str()) {
                ids.push(&i.id);
            }
        }
    }
    let n = compared.len().max(1);
    let (mut out, mut notes, mut spreads) = (Vec::new(), Vec::new(), Vec::new());
    for id in ids {
        let found: Vec<(usize, &AdviceItem)> = per_song
            .iter()
            .enumerate()
            .filter_map(|(s, items)| items.iter().find(|i| i.id == id).map(|i| (s, *i)))
            .collect();
        let dirs: Vec<i8> = found.iter().map(|(_, i)| item_direction(i)).collect();
        let k = found.len();
        let which = found
            .iter()
            .map(|(s, _)| labels[*s])
            .collect::<Vec<_>>()
            .join(", ");
        let kind = found[0].1.kind;
        let aspect = aspect_of(id);
        let verdict = if opposed(dirs.iter().copied()) {
            notes.push(format!(
                "{aspect}: not advised for the show, the songs disagree ({})",
                found
                    .iter()
                    .map(|(s, i)| format!("{}: {}", labels[*s], i.title))
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
            Verdict::Inconsistent
        } else if 2 * k >= n {
            // the median song's item stands for the show; a low cut is the lowest of the songs' cuts (M084): each
            // song's cut is capped by that song's own low corner, so the show's never exceeds any of those caps
            let mut ranked: Vec<(f64, &AdviceItem)> = found
                .iter()
                .map(|(_, i)| (item_value(i).map_or(0.0, |v| v.2), *i))
                .collect();
            ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut it = match kind {
                AdviceKind::LowCut => found
                    .iter()
                    .filter_map(|(_, i)| low_cut_hz(i).map(|f| (f, *i)))
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .map(|(_, i)| i),
                _ => None,
            }
            .unwrap_or(ranked[(ranked.len() - 1) / 2].1)
            .clone();
            let share = (k as f32 / n as f32).min(1.0);
            it.confidence *= share;
            if per_song.len() > 1 {
                it.detail
                    .push_str(&format!("; show: advised in {k} of {n} songs ({which})"));
            }
            out.push(it);
            Verdict::Advised
        } else {
            notes.push(format!(
                "{aspect}: only in {which} ({k} of {n} songs that compared it): not advised for the show"
            ));
            Verdict::Minority
        };
        let mut songs = Vec::new();
        for &s in compared {
            let it = per_song[s].iter().find(|i| i.id == id);
            let v = it.and_then(|i| item_value(i));
            songs.push(SongValue {
                song: labels[s].to_string(),
                reference: v.as_ref().and_then(|v| v.0),
                yours: v.as_ref().and_then(|v| v.1),
                direction: it.map_or(0, |i| item_direction(i)),
                advised: it.is_some(),
            });
        }
        let unit = found
            .iter()
            .find_map(|(_, i)| item_value(i).map(|v| v.3))
            .unwrap_or_default();
        let med = |f: &dyn Fn(&SongValue) -> Option<f64>| {
            median(&songs.iter().filter_map(f).collect::<Vec<_>>())
        };
        spreads.push(AspectSpread {
            strip: strip.clone(),
            name: name.to_string(),
            aspect,
            kind,
            unit,
            reference_median: med(&|v| v.reference),
            yours_median: med(&|v| v.yours),
            songs,
            verdict,
        });
    }
    (out, notes, spreads)
}
