//! M074 end-to-end: setup feedback on mix-sim's synthetic song with a deliberately mis-set lead vocal strip.
//!
//! The reference "lead vocal stem" is the reference scene's VOX channel (input 13: low cut 100 Hz, COMP 3:1 at
//! -12 dB) rendered post-processing; the user's console is the same song with VOX's low cut off and the compressor
//! slammed (10:1 at -40 dB). The VOX track gets a 45 Hz rumble so the low cut matters. mix-sim has no FX engine, so
//! the reverb half is injected: the reference stem's measured reverb is set to RT60 1.2 s / 40 ms pre-delay and the
//! captured console gets a HALL on bus 1 (fed from VOX) with a 4 s decay. The report must flag all three with the
//! right direction, and its actuatable items must apply as planner moves.

mod common;

use std::collections::BTreeMap;

use common::*;
use mix_core::ids::{ParamId, StripId};
use mix_core::setup::{ReverbSummary, StemSetup};
use mix_core::units::Unit;
use mix_core::value::Value;
use mix_core::{StemKind, StemQuality, StemTargets};
use mix_engine::plan::{ConsoleState, Remit};
use mix_engine::setup::{
    capture, report, Actuation, AdviceKind, CaptureTap, ChannelCapture, SetupConfig, SetupInput,
};
use mix_knowledge::KnowledgeBase;
use mix_sim::{SimSurface, TapPoint};
use mix_surface::model::{
    Block, FxCategory, FxSlotInfo, InsertInfo, ParamClass, ParamSpec, Strip, StripKind, Topology,
};
use mix_surface::remit::{
    detect_topology, effective_roles, RemitContext, RemitSession, ScoringDetector,
};
use mix_surface::Surface;

const VOX: u8 = 13;
const SECS: f64 = 6.0;

fn vox_post(sim: &SimSurface) -> Vec<f32> {
    sim.seek(0);
    let r = sim.render(SECS, &[TapPoint::InputPost(VOX)]);
    let t = r.tap(TapPoint::InputPost(VOX)).unwrap();
    t.left
        .iter()
        .zip(&t.right)
        .map(|(a, b)| 0.5 * (a + b))
        .collect()
}

/// The captured console plus a HALL on bus 1 (insert 1) fed from VOX at -10 dB.
fn with_reverb(mut st: ConsoleState, decay_s: f64) -> ConsoleState {
    let vox = StripId::new("input", VOX as u32);
    let bus = StripId::new("bus", 1);
    let fx = StripId::new("fx", 1);
    let mut strips = st.topology.strips.clone();
    for s in &mut strips {
        if s.id == vox {
            for snd in &mut s.sends {
                if snd.dest == bus {
                    snd.on = true;
                    snd.level_db = -10.0;
                }
            }
        }
        if s.id == bus {
            s.name = "VERB".into();
            s.inserts = vec![InsertInfo {
                point: Block::Insert(1),
                slot: Some(fx.clone()),
                on: true,
            }];
        }
    }
    let mut f = Strip::new(fx.clone(), StripKind::Fx, "");
    f.fx = Some(FxSlotInfo {
        model: "HALL".into(),
        category: FxCategory::Time,
    });
    strips.push(f);
    let context = st.topology.context.clone();
    st.topology = Topology::new(strips);
    st.topology.context = context;
    st.values.insert(
        ParamId::new(format!("{vox}/send/bus.1/on")),
        Value::Bool(true),
    );
    st.values.insert(
        ParamId::new(format!("{vox}/send/bus.1/level")),
        Value::Float(-10.0),
    );
    for (leaf, unit, lo, hi, v) in [
        ("param.dcy", Unit::Seconds, 0.2, 5.0, decay_s),
        ("param.pdel", Unit::Ms, 0.0, 200.0, 40.0),
        ("param.damp", Unit::Hz, 1000.0, 20000.0, 6000.0),
    ] {
        let id = format!("{fx}/{leaf}");
        st.specs.insert(
            ParamId::new(&id),
            ParamSpec::float(id.clone(), ParamClass::FxParam, unit, lo, hi),
        );
        st.values.insert(ParamId::new(id), Value::Float(v));
    }
    let id = format!("{fx}/model");
    st.specs.insert(
        ParamId::new(&id),
        ParamSpec::enumeration(id.clone(), ParamClass::FxModel, &["HALL", "PLATE"]),
    );
    st.values
        .insert(ParamId::new(id), Value::Enum("HALL".into()));
    st
}

#[test]
fn mis_set_vocal_strip_is_flagged_with_the_right_direction() {
    let kb = KnowledgeBase::embedded();
    let pair = song_pair(7, |p| {
        let sr = p.song.sample_rate as f32;
        for (i, x) in p.song.tracks[VOX as usize - 1].audio.iter_mut().enumerate() {
            *x += 0.08 * (std::f32::consts::TAU * 45.0 * i as f32 / sr).sin();
        }
    });
    let fs = pair.song.sample_rate as f32;

    // reference: the reference scene's VOX, post processing
    let ref_sim = pair.console(&pair.reference).unwrap();
    let r = vox_post(&ref_sim);
    let mut ref_summary = capture(&[&r], fs, "lead_vocal", None);
    ref_summary.reverb = Some(ReverbSummary {
        rt60_s: 1.2,
        rt60_bands: vec![(1000.0, Some(1.2)), (4000.0, Some(0.8))],
        predelay_ms: Some(40.0),
        direct_to_reverb_db: Some(8.0),
        tail_correlation: Some(0.2),
        confidence: 0.8,
    });
    let mut targets = StemTargets {
        model: "fine@sim".into(),
        ..Default::default()
    };
    targets.setup.insert(
        StemKind::LeadVocal,
        StemSetup {
            summary: ref_summary,
            sections: Vec::new(),
        },
    );
    targets.quality.insert(
        StemKind::LeadVocal,
        StemQuality {
            bleed_db: -30.0,
            confidence: 0.9,
        },
    );

    // yours: no low cut, compressor slammed
    let sim = pair.console(&pair.reference).unwrap();
    let p = |rest: &str| ParamId::new(format!("input.{VOX}/{rest}"));
    for (id, v) in [
        (p("filter/lowcut.on"), Value::Bool(false)),
        (p("dyn/ratio"), Value::Float(10.0)),
        (p("dyn/threshold"), Value::Float(-40.0)),
    ] {
        sim.write(&id, v).unwrap();
    }
    let y = vox_post(&sim);
    let state = with_reverb(ConsoleState::capture(&sim).unwrap(), 4.0);
    let (policy, _) = remit_parts(&sim);
    let det = ScoringDetector::new(policy.detection.clone());
    let found = detect_topology(&state.topology, &policy.detection, &det);
    let roles = effective_roles(&found, &BTreeMap::new());
    let ctx = RemitContext::from_topology(
        &state.topology,
        &roles,
        &policy,
        &sim.info().capabilities,
        false,
    );
    let session = RemitSession::default();
    let chans = [ChannelCapture {
        strip: StripId::new("input", VOX as u32),
        name: "VOX".into(),
        source: Some("lead_vocal".into()),
        tap: CaptureTap::Processed,
        summary: capture(&[&y], fs, "lead_vocal", None),
        wet: None,
        section: None,
        role_confidence: None,
        role_overridden: false,
        role_notes: Vec::new(),
        descriptor: None,
    }];
    let rep = report(
        &SetupInput {
            reference: Some(&targets),
            channels: &chans,
            state: &state,
            remit: Remit {
                policy: &policy,
                ctx: &ctx,
                session: &session,
            },
        },
        kb,
        &SetupConfig::default(),
    );
    for i in rep.items() {
        eprintln!("{:<32} {:.2} {}", i.id, i.confidence, i.title);
    }

    // 1. low cut: turn it on
    let lc = rep.item("setup:input.13:lowcut").expect("low cut item");
    let Actuation::Actuatable { action, .. } = &lc.actuation else {
        panic!("{lc:#?}")
    };
    assert!(action
        .changes
        .iter()
        .any(|c| c.param == p("filter/lowcut.on") && c.to == Value::Bool(true)));
    // 2. compressor: less
    let comp = rep
        .items()
        .find(|i| i.kind == AdviceKind::Compressor && i.id == "setup:input.13:comp")
        .expect("compressor item");
    assert!(comp.title.contains("less compression"), "{}", comp.title);
    let Actuation::Actuatable { action, .. } = &comp.actuation else {
        panic!("{comp:#?}")
    };
    for c in &action.changes {
        if c.param == p("dyn/ratio") {
            assert!(c.to.as_f64().unwrap() < 10.0, "{c:?}");
        }
        if c.param == p("dyn/threshold") {
            assert!(c.to.as_f64().unwrap() > -40.0, "{c:?}");
        }
    }
    // 3. reverb: shorter decay
    let d = rep.item("setup:fx.1:reverb.decay").expect("decay item");
    assert!(d.title.contains("4.0 s → 1.2 s"), "{}", d.title);
    // already-matching aspects stay quiet
    assert!(rep.item("setup:fx.1:reverb.predelay").is_none());

    // the actuatable items as planner moves, applied to the sim, close the gap
    let moves = rep.moves(Some(&["setup:input.13:lowcut", "setup:input.13:comp"]));
    assert_eq!(moves.len(), 2);
    for m in &moves {
        for c in &m.action.changes {
            sim.write(&c.param, c.to.clone()).unwrap();
        }
    }
    let after = capture(&[&vox_post(&sim)], fs, "lead_vocal", None);
    let before = &chans[0].summary;
    let refd = &targets.setup[&StemKind::LeadVocal].summary.dynamics;
    // comp_score saturates at 1 for a compressor this heavy: one step (ratio 10 → 5) leaves it there; it moved
    // only while the low cut over-cut (250 Hz against the reference's 100 Hz, before M078). The level spread and
    // the loudness range show the compression easing.
    assert!(
        (after.dynamics.comp_score - refd.comp_score).abs()
            <= (before.dynamics.comp_score - refd.comp_score).abs(),
        "comp score ref {} before {} after {}",
        refd.comp_score,
        before.dynamics.comp_score,
        after.dynamics.comp_score
    );
    for (what, r, b, a) in [
        (
            "level spread",
            refd.level_spread_db,
            before.dynamics.level_spread_db,
            after.dynamics.level_spread_db,
        ),
        (
            "LRA",
            refd.lra_db,
            before.dynamics.lra_db,
            after.dynamics.lra_db,
        ),
    ] {
        assert!(
            (a - r).abs() < (b - r).abs(),
            "{what}: ref {r} before {b} after {a}"
        );
    }
}
