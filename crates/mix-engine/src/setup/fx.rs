//! FX items: reverb (decay, pre-delay, HF damping) and delay (time at the live tempo, feedback, repeat filtering)
//! of the FOH FX slots a channel reaches, and per-channel sends (missing reverb/delay, send level from a wet
//! capture's direct-to-reverb / first-repeat level).
//!
//! Routing comes from the generic topology: a channel's sends to a bus whose insert holds an FX slot (WING FX on a
//! bus), sends straight to an FX strip, or an FX slot on the channel's own insert. FX params are looked up by their
//! generic names (`fx.N/param.dcy`, `param.pdel`, `param.damp`, `param.time`, `param.feed`, `param.fhc`; the fake
//! surface's `param.decay`), so an FX model without them gets advisory items.

use std::collections::BTreeMap;

use mix_core::action::ParamChange;
use mix_core::ids::StripId;
use mix_core::setup::{DelaySummary, ReverbSummary, SetupSummary};
use mix_core::value::Value;
use mix_surface::model::StripKind;

use super::{
    hz, item_id, th, Actuation, AdviceItem, AdviceKind, ChannelAdvice, Ctx, Evidence, FxAdvice,
    FxKind,
};

/// What a channel's reference stem says about its space.
#[derive(Clone, Debug)]
pub(crate) struct Want {
    pub strip: StripId,
    pub name: String,
    pub reverb: Option<ReverbSummary>,
    pub delay: Option<DelaySummary>,
    pub factor: f32,
    pub wet: Option<SetupSummary>,
    pub tempo_bpm: Option<f32>,
}

/// How a channel reaches an FX slot.
#[derive(Clone, Debug, PartialEq)]
enum Via {
    /// A send to `dest` (a bus hosting the slot, or the FX strip).
    Send(StripId),
    /// The slot sits on the channel's own insert.
    Insert,
}

#[derive(Clone, Debug)]
struct Path {
    slot: StripId,
    model: String,
    kind: FxKind,
    via: Via,
    /// Send on and above the floor (inserts: always).
    active: bool,
}

/// Kind of an FX model (WING names; generic words otherwise).
pub(crate) fn fx_kind(model: &str) -> Option<FxKind> {
    let m = model.to_ascii_uppercase();
    const REV: [&str; 14] = [
        "HALL", "ROOM", "CHAMBER", "PLATE", "CONCERT", "AMBI", "V-ROOM", "V-REV", "V-PLATE",
        "GATED", "REVERSE", "SHIMMER", "SPRING", "VSS3",
    ];
    const DLY: [&str; 5] = ["ST-DL", "TAP-DL", "TAPE-DL", "OILCAN", "BBD-DL"];
    if REV.contains(&m.as_str()) || m == "BPLATE" || m == "DEL/REV" {
        Some(FxKind::Reverb)
    } else if DLY.contains(&m.as_str()) {
        Some(FxKind::Delay)
    } else if m.contains("REV") || m.contains("VERB") || m.contains("HALL") || m.contains("PLATE") {
        Some(FxKind::Reverb)
    } else if m.contains("DL") || m.contains("DELAY") || m.contains("ECHO") {
        Some(FxKind::Delay)
    } else {
        None
    }
}

fn slot_model(ctx: &Ctx<'_>, slot: &StripId) -> Option<String> {
    let st = ctx.input.state;
    st.str(slot, "model")
        .map(str::to_string)
        .or_else(|| st.topology.get(slot)?.fx.as_ref().map(|f| f.model.clone()))
}

/// Every FX slot `strip` reaches (active or not).
fn paths(ctx: &Ctx<'_>, strip: &StripId) -> Vec<Path> {
    let topo = &ctx.input.state.topology;
    let Some(s) = topo.get(strip) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let add = |slot: &StripId, via: Via, active: bool, out: &mut Vec<Path>| {
        if let Some(model) = slot_model(ctx, slot) {
            if let Some(kind) = fx_kind(&model) {
                out.push(Path {
                    slot: slot.clone(),
                    model,
                    kind,
                    via,
                    active,
                });
            }
        }
    };
    for ins in &s.inserts {
        if let Some(slot) = ins.slot.as_ref().filter(|_| ins.on) {
            add(slot, Via::Insert, true, &mut out);
        }
    }
    for send in &s.sends {
        let active = send.is_active(-90.0);
        let Some(dest) = topo.get(&send.dest) else {
            continue;
        };
        if dest.kind == StripKind::Fx {
            add(&dest.id, Via::Send(dest.id.clone()), active, &mut out);
            continue;
        }
        for ins in &dest.inserts {
            if let Some(slot) = ins.slot.as_ref().filter(|_| ins.on) {
                add(slot, Via::Send(dest.id.clone()), active, &mut out);
            }
        }
    }
    out
}

/// The first of `names` the slot has: (`param.<x>` rest, current value).
fn fx_param(ctx: &Ctx<'_>, slot: &StripId, names: &[&str]) -> Option<(String, f64)> {
    names.iter().find_map(|n| {
        let v = ctx.input.state.f64(slot, n)?;
        Some((n.to_string(), v))
    })
}

/// Confidence-weighted median.
fn wmedian(mut v: Vec<(f32, f32)>) -> Option<f32> {
    v.retain(|(x, w)| x.is_finite() && *w > 0.0);
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = v.iter().map(|x| x.1).sum::<f32>() / 2.0;
    let mut acc = 0.0;
    for (x, w) in &v {
        acc += w;
        if acc >= half {
            return Some(*x);
        }
    }
    v.last().map(|x| x.0)
}

/// HF damping (Hz) that gives the reference's 4 kHz / 1 kHz decay ratio (coarse map).
fn damping_for(r: &ReverbSummary) -> Option<f32> {
    let hf = r.band_rt60(4000.0)? / r.band_rt60(1000.0)?;
    Some(match hf {
        x if x < 0.55 => 3000.0,
        x if x < 0.75 => 6000.0,
        x if x < 0.9 => 10_000.0,
        _ => 16_000.0,
    })
}

/// Live delay time for the reference's echo: its note value at the live tempo, else its time.
fn delay_time_ms(d: &DelaySummary, tempo: Option<f32>) -> (f32, Option<String>) {
    match (d.note.as_deref(), tempo) {
        (Some(n), Some(bpm)) => match mix_setup::tempo::note_ms(n, bpm) {
            Some(ms) => (ms, Some(format!("{n} at {bpm:.0} BPM"))),
            None => (d.time_ms, None),
        },
        _ => (d.time_ms, None),
    }
}

/// Wants grouped per slot.
struct Group<'w> {
    model: String,
    kind: FxKind,
    wants: Vec<&'w Want>,
}

pub(crate) fn advise(
    ctx: &Ctx<'_>,
    wants: &[Want],
    channels: &mut [ChannelAdvice],
) -> Vec<FxAdvice> {
    let min = ctx.cfg.min_confidence;
    let mut groups: BTreeMap<StripId, Group<'_>> = BTreeMap::new();
    for w in wants {
        let ps = paths(ctx, &w.strip);
        let Some(adv) = channels.iter_mut().find(|c| c.strip == w.strip) else {
            continue;
        };
        for (kind, present) in [
            (
                FxKind::Reverb,
                w.reverb
                    .as_ref()
                    .is_some_and(|r| r.confidence * w.factor >= min),
            ),
            (
                FxKind::Delay,
                w.delay
                    .as_ref()
                    .is_some_and(|d| d.confidence * w.factor >= min),
            ),
        ] {
            if !present {
                // no evidence (e.g. reverb on dense material without isolated events): say nothing
                continue;
            }
            let mine: Vec<&Path> = ps.iter().filter(|p| p.kind == kind).collect();
            match mine.iter().find(|p| p.active) {
                Some(p) => {
                    groups
                        .entry(p.slot.clone())
                        .or_insert_with(|| Group {
                            model: p.model.clone(),
                            kind,
                            wants: Vec::new(),
                        })
                        .wants
                        .push(w);
                    send_level(ctx, w, p, kind, adv);
                }
                None => missing(ctx, w, kind, mine.first().copied(), adv),
            }
        }
    }
    groups
        .into_iter()
        .map(|(slot, g)| {
            let items = match g.kind {
                FxKind::Reverb => reverb_items(ctx, &slot, &g),
                FxKind::Delay => delay_items(ctx, &slot, &g),
            };
            FxAdvice {
                slot,
                model: g.model,
                kind: g.kind,
                channels: g.wants.iter().map(|w| w.strip.clone()).collect(),
                items,
            }
        })
        .collect()
}

fn kind_word(k: FxKind) -> &'static str {
    match k {
        FxKind::Reverb => "reverb",
        FxKind::Delay => "delay",
    }
}

fn advice_kind(k: FxKind) -> AdviceKind {
    match k {
        FxKind::Reverb => AdviceKind::Reverb,
        FxKind::Delay => AdviceKind::Delay,
    }
}

/// Reference reverb/delay on the stem, none reachable from the channel.
fn missing(
    ctx: &Ctx<'_>,
    w: &Want,
    kind: FxKind,
    inactive: Option<&Path>,
    adv: &mut ChannelAdvice,
) {
    let (what, conf, ev) = match kind {
        FxKind::Reverb => {
            let r = w.reverb.as_ref().expect("checked");
            if r.direct_to_reverb_db.is_some_and(|d| d > 15.0) && r.rt60_s < 0.5 {
                return; // barely any reverb in the reference
            }
            (
                format!(
                    "~{:.1} s reverb{}",
                    r.rt60_s,
                    r.predelay_ms
                        .map(|p| format!(" (pre-delay {p:.0} ms)"))
                        .unwrap_or_default()
                ),
                r.confidence * w.factor,
                vec![Evidence::num("RT60", Some(r.rt60_s as f64), None, "s")],
            )
        }
        FxKind::Delay => {
            let d = w.delay.as_ref().expect("checked");
            let (ms, at) = delay_time_ms(d, w.tempo_bpm);
            (
                format!(
                    "a {:.0} ms echo{}",
                    ms,
                    at.map(|a| format!(" ({a})")).unwrap_or_default()
                ),
                d.confidence * w.factor,
                vec![Evidence::num(
                    "delay time",
                    Some(d.time_ms as f64),
                    None,
                    "ms",
                )],
            )
        }
    };
    let word = kind_word(kind);
    // a send to a bus that hosts such an FX exists but is off: turn it on
    let actuation = match inactive {
        Some(Path {
            via: Via::Send(dest),
            ..
        }) => {
            let mut ch: Vec<ParamChange> = Vec::new();
            ch.extend(ctx.value(&w.strip, &format!("send/{dest}/level"), Value::Float(-12.0)));
            ch.extend(ctx.value(&w.strip, &format!("send/{dest}/on"), Value::Bool(true)));
            ctx.actuation(
                advice_kind(kind),
                &w.strip,
                &format!("send {} to {dest} ({word})", w.strip),
                ch,
            )
        }
        _ => Actuation::Advisory {
            reason: format!(
                "no {word} FX reachable from this channel: patch one in an FX slot and send to it"
            ),
        },
    };
    adv.items.push(AdviceItem {
        id: item_id(&w.strip, &format!("{word}.missing")),
        kind: advice_kind(kind),
        strip: w.strip.clone(),
        title: format!(
            "{}: the reference has {what}; this channel reaches no {word}",
            w.name
        ),
        detail: format!("measured on the reference stem; send this channel to a {word}"),
        evidence: ev,
        confidence: conf.clamp(0.0, 1.0),
        actuation,
        section: None,
    });
}

/// Send level from the wet capture's direct-to-reverb (reverb) / first-repeat level (delay).
fn send_level(ctx: &Ctx<'_>, w: &Want, p: &Path, kind: FxKind, adv: &mut ChannelAdvice) {
    let Some(wet) = &w.wet else { return };
    let s = ctx.s();
    let (r_db, y_db, conf, what) = match kind {
        FxKind::Reverb => {
            let (Some(r), Some(y)) = (w.reverb.as_ref(), wet.reverb.as_ref()) else {
                return;
            };
            let (Some(rd), Some(yd)) = (r.direct_to_reverb_db, y.direct_to_reverb_db) else {
                return;
            };
            // more reverb = lower direct-to-reverb: raise the send by how much drier yours is
            (
                rd,
                yd,
                (r.confidence * y.confidence).sqrt(),
                "direct-to-reverb",
            )
        }
        FxKind::Delay => {
            let (Some(r), Some(y)) = (w.delay.as_ref(), wet.delay.as_ref()) else {
                return;
            };
            // first repeat re dry: raise the send by how much quieter your echo is (sign flipped below)
            (
                -r.first_repeat_db,
                -y.first_repeat_db,
                (r.confidence * y.confidence).sqrt(),
                "echo below the dry",
            )
        }
    };
    let diff = y_db - r_db;
    if diff.abs() <= th::DR_DB * s {
        return;
    }
    let word = kind_word(kind);
    let actuation = match &p.via {
        Via::Send(dest) => {
            let rest = format!("send/{dest}/level");
            match ctx.input.state.f64(&w.strip, &rest) {
                Some(cur) => ctx.actuation(
                    advice_kind(kind),
                    &w.strip,
                    &format!(
                        "{word} send {:+.1} dB on {}",
                        diff.clamp(-12.0, 12.0),
                        w.strip
                    ),
                    ctx.value(
                        &w.strip,
                        &rest,
                        Value::Float(cur + diff.clamp(-12.0, 12.0) as f64),
                    )
                    .into_iter()
                    .collect(),
                ),
                None => Actuation::Advisory {
                    reason: "send level not available".into(),
                },
            }
        }
        Via::Insert => Actuation::Advisory {
            reason: "the FX is an insert on this channel: change its mix".into(),
        },
    };
    adv.items.push(AdviceItem {
        id: item_id(&w.strip, &format!("{word}.send")),
        kind: advice_kind(kind),
        strip: w.strip.clone(),
        title: format!(
            "{}: {} {word} than the reference ({what} ref {r_db:.1} dB, yours {y_db:.1} dB): send {} {:.0} dB",
            w.name,
            if diff > 0.0 { "less" } else { "more" },
            if diff > 0.0 { "up" } else { "down" },
            diff.abs()
        ),
        detail: format!("wet capture vs the reference stem; via {}", p.slot),
        evidence: vec![Evidence::num(what, Some(r_db as f64), Some(y_db as f64), "dB")],
        confidence: (conf * w.factor).clamp(0.0, 1.0),
        actuation,
        section: None,
    });
}

/// Shared-slot note and confidence factor.
fn shared(g: &Group<'_>, spread: bool) -> (String, f32) {
    if g.wants.len() > 1 {
        (
            format!(
                "shared by {} channels ({}): confidence-weighted median of their references",
                g.wants.len(),
                g.wants
                    .iter()
                    .map(|w| w.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            if spread { 0.7 } else { 0.9 },
        )
    } else {
        (format!("from {}", g.wants[0].name), 1.0)
    }
}

#[allow(clippy::too_many_arguments)]
fn fx_item(
    ctx: &Ctx<'_>,
    slot: &StripId,
    kind: AdviceKind,
    aspect: &str,
    title: String,
    detail: String,
    evidence: Vec<Evidence>,
    confidence: f32,
    change: Option<ParamChange>,
) -> AdviceItem {
    let actuation = match change {
        Some(c) => ctx.actuation(kind, slot, &format!("{aspect} on {slot}"), vec![c]),
        None => Actuation::Advisory {
            reason: "this FX model has no such parameter".into(),
        },
    };
    AdviceItem {
        id: item_id(slot, aspect),
        kind,
        strip: slot.clone(),
        title,
        detail,
        evidence,
        confidence: confidence.clamp(0.0, 1.0),
        actuation,
        section: None,
    }
}

fn reverb_items(ctx: &Ctx<'_>, slot: &StripId, g: &Group<'_>) -> Vec<AdviceItem> {
    let s = ctx.s();
    let mut out = Vec::new();
    let revs: Vec<(&ReverbSummary, f32)> = g
        .wants
        .iter()
        .filter_map(|w| Some((w.reverb.as_ref()?, w.reverb.as_ref()?.confidence * w.factor)))
        .collect();
    if revs.is_empty() {
        return out;
    }
    let mean_conf = revs.iter().map(|x| x.1).sum::<f32>() / revs.len() as f32;
    // decay
    if let Some(want) = wmedian(revs.iter().map(|(r, c)| (r.rt60_s, *c)).collect()) {
        let spread = revs
            .iter()
            .any(|(r, _)| (r.rt60_s / want).ln().abs() > 1.3f32.ln());
        let (note, f) = shared(g, spread);
        let cur = fx_param(ctx, slot, &["param.dcy", "param.decay"]);
        let off = cur.as_ref().map(|(_, v)| (*v as f32 / want).ln().abs());
        if off.is_none_or(|o| o > th::DECAY_RATIO.ln() * s) {
            let change = cur
                .as_ref()
                .and_then(|(p, _)| ctx.value(slot, p, Value::Float(want as f64)));
            out.push(fx_item(
                ctx,
                slot,
                AdviceKind::Reverb,
                "reverb.decay",
                format!(
                    "{} ({}): decay {} → {want:.1} s to match the reference's RT60",
                    slot,
                    g.model,
                    cur.as_ref()
                        .map(|(_, v)| format!("{v:.1} s"))
                        .unwrap_or_else(|| "?".into())
                ),
                format!("RT60 of the reference stem's reverb (Schroeder); the model's DECAY is taken as its RT60; {note}"),
                vec![Evidence::num(
                    "RT60 / decay",
                    Some(want as f64),
                    cur.as_ref().map(|x| x.1),
                    "s",
                )],
                mean_conf * f,
                change,
            ));
        }
    }
    // pre-delay
    if let Some(want) = wmedian(
        revs.iter()
            .filter_map(|(r, c)| Some((r.predelay_ms?, *c)))
            .collect(),
    ) {
        let cur = fx_param(ctx, slot, &["param.pdel", "param.predelay"]);
        if cur
            .as_ref()
            .is_some_and(|(_, v)| (*v as f32 - want).abs() > th::PREDELAY_MS * s)
        {
            let (note, f) = shared(g, false);
            let (p, v) = cur.clone().expect("checked");
            out.push(fx_item(
                ctx,
                slot,
                AdviceKind::Reverb,
                "reverb.predelay",
                format!("{slot} ({}): pre-delay {v:.0} → {want:.0} ms", g.model),
                format!(
                    "gap between the dry hit and the reverb onset in the reference stem; {note}"
                ),
                vec![Evidence::num("pre-delay", Some(want as f64), Some(v), "ms")],
                mean_conf * f * 0.8,
                ctx.value(slot, &p, Value::Float(want as f64)),
            ));
        }
    }
    // HF damping
    if let Some(want) = wmedian(
        revs.iter()
            .filter_map(|(r, c)| Some((damping_for(r)?, *c)))
            .collect(),
    ) {
        if let Some((p, v)) = fx_param(ctx, slot, &["param.damp"]) {
            if (v as f32 / want).log2().abs() > th::DAMP_OCT * s {
                let (note, f) = shared(g, false);
                out.push(fx_item(
                    ctx,
                    slot,
                    AdviceKind::Reverb,
                    "reverb.damping",
                    format!(
                        "{slot} ({}): damping {} → {} ({} tail than yours)",
                        g.model,
                        hz(v as f32),
                        hz(want),
                        if want < v as f32 {
                            "darker"
                        } else {
                            "brighter"
                        }
                    ),
                    format!("ratio of the reference reverb's 4 kHz to 1 kHz decay; {note}"),
                    vec![Evidence::num("damping", Some(want as f64), Some(v), "Hz")],
                    mean_conf * f * 0.6,
                    ctx.value(slot, &p, Value::Float(want as f64)),
                ));
            }
        }
    }
    out
}

fn delay_items(ctx: &Ctx<'_>, slot: &StripId, g: &Group<'_>) -> Vec<AdviceItem> {
    let s = ctx.s();
    let mut out = Vec::new();
    let dl: Vec<(&DelaySummary, f32, Option<f32>)> = g
        .wants
        .iter()
        .filter_map(|w| {
            let d = w.delay.as_ref()?;
            Some((d, d.confidence * w.factor, w.tempo_bpm))
        })
        .collect();
    if dl.is_empty() {
        return out;
    }
    let mean_conf = dl.iter().map(|x| x.1).sum::<f32>() / dl.len() as f32;
    let (note, f) = shared(g, dl.len() > 1);
    // time
    let times: Vec<(f32, f32)> = dl
        .iter()
        .map(|(d, c, t)| (delay_time_ms(d, *t).0, *c))
        .collect();
    if let Some(want) = wmedian(times) {
        let at = dl
            .iter()
            .find_map(|(d, _, t)| delay_time_ms(d, *t).1)
            .unwrap_or_else(|| "the reference's time".into());
        let cur = fx_param(ctx, slot, &["param.time"]);
        if cur
            .as_ref()
            .is_none_or(|(_, v)| ((*v as f32 - want) / want).abs() > th::DELAY_TIME_FRAC * s)
        {
            out.push(fx_item(
                ctx,
                slot,
                AdviceKind::Delay,
                "delay.time",
                format!(
                    "{slot} ({}): delay time {} → {want:.0} ms ({at})",
                    g.model,
                    cur.as_ref()
                        .map(|(_, v)| format!("{v:.0} ms"))
                        .unwrap_or_else(|| "?".into())
                ),
                format!("echo spacing in the reference stem, re-timed to the live tempo when known; {note}"),
                vec![Evidence::num(
                    "delay time",
                    Some(want as f64),
                    cur.as_ref().map(|x| x.1),
                    "ms",
                )],
                mean_conf * f,
                cur.as_ref()
                    .and_then(|(p, _)| ctx.value(slot, p, Value::Float(want as f64))),
            ));
        }
    }
    // feedback
    if let Some(want) = wmedian(
        dl.iter()
            .map(|(d, c, _)| (d.feedback * 100.0, *c))
            .collect(),
    ) {
        if let Some((p, v)) = fx_param(ctx, slot, &["param.feed", "param.efl"]) {
            if (v as f32 - want).abs() > th::FEEDBACK_PCT * s {
                out.push(fx_item(
                    ctx,
                    slot,
                    AdviceKind::Delay,
                    "delay.feedback",
                    format!("{slot} ({}): feedback {v:.0} → {want:.0} % (repeats {} than the reference)", g.model,
                        if (v as f32) > want { "last longer" } else { "die faster" }),
                    format!("repeat-to-repeat level of the reference echo; {note}"),
                    vec![Evidence::num("feedback", Some(want as f64), Some(v), "%")],
                    mean_conf * f * 0.8,
                    ctx.value(slot, &p, Value::Float(want as f64)),
                ));
            }
        }
    }
    // repeat filtering
    if let Some(hf) = wmedian(dl.iter().map(|(d, c, _)| (d.repeat_hf_db, *c)).collect()) {
        if let Some((p, v)) = fx_param(ctx, slot, &["param.fhc", "param.hc"]) {
            let want = if hf < -10.0 {
                Some(3000.0)
            } else if hf < -6.0 {
                Some(4500.0)
            } else if hf > -2.0 && v < 6000.0 {
                Some(12_000.0)
            } else {
                None
            };
            if let Some(want) = want.filter(|w| (v as f32 / w).log2().abs() > 0.75 * s) {
                out.push(fx_item(
                    ctx,
                    slot,
                    AdviceKind::Delay,
                    "delay.filter",
                    format!(
                        "{slot} ({}): repeat hi-cut {} → {} (reference repeats are {:.0} dB {} in the highs)",
                        g.model,
                        hz(v as f32),
                        hz(want),
                        hf.abs(),
                        if hf < 0.0 { "darker" } else { "brighter" }
                    ),
                    format!("4-8 kHz of the repeats re 0.5-1.5 kHz in the reference echo; {note}"),
                    vec![Evidence::num("repeat HF", Some(hf as f64), None, "dB")],
                    mean_conf * f * 0.7,
                    ctx.value(slot, &p, Value::Float(want as f64)),
                ));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_medians() {
        assert_eq!(fx_kind("HALL"), Some(FxKind::Reverb));
        assert_eq!(fx_kind("ST-DL"), Some(FxKind::Delay));
        assert_eq!(fx_kind("CHORUS"), None);
        assert_eq!(
            wmedian(vec![(1.0, 1.0), (2.0, 0.5), (10.0, 0.1)]),
            Some(1.0)
        );
        assert_eq!(wmedian(vec![(1.0, 0.1), (2.0, 1.0)]), Some(2.0));
        let d = DelaySummary {
            time_ms: 375.0,
            note: Some("1/8D".into()),
            ..Default::default()
        };
        assert!((delay_time_ms(&d, Some(100.0)).0 - 450.0).abs() < 1e-3);
        assert_eq!(delay_time_ms(&d, None).0, 375.0);
    }
}
