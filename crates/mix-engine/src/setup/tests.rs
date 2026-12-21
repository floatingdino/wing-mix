//! Setup feedback unit tests: a WING-like generic console (no surface), synthetic sources from `mix_setup::synth`
//! measured with [`capture`], and per-kind edits of the measured summaries for the directions that are hard to
//! synthesise (compression, gating, drive, reverb, delay). Every advice kind is checked in both directions and
//! "already matches → no advice".

use std::collections::BTreeMap;

use mix_core::ids::{ParamId, StripId};
use mix_core::setup::{
    DelaySummary, DriveSummary, GateSummary, ReverbSummary, SectionSetup, SetupSummary, StemSetup,
};
use mix_core::units::Unit;
use mix_core::value::Value;
use mix_core::{StemKind, StemQuality, StemTargets};
use mix_knowledge::KnowledgeBase;
use mix_setup::eqfit::Band;
use mix_setup::synth;
use mix_setup::tone::ltas_centres;
use mix_surface::model::{
    Block, FxCategory, FxSlotInfo, InsertInfo, ParamClass, ParamSpec, SendInfo, SendTap, Strip,
    StripKind, Topology,
};
use mix_surface::remit::{
    detect_topology, effective_roles, Policy, RemitContext, RemitSession, ScoringDetector,
};
use mix_surface::surface::Capabilities;

use super::*;
use crate::plan::{ConsoleState, Remit};

const FS: f32 = 48_000.0;

fn sid(k: &str, n: u32) -> StripId {
    StripId::new(k, n)
}

fn policy() -> Policy {
    Policy::load(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../data/remit/wing-default.toml"),
    )
    .unwrap()
}

/// Channels of the test console.
const KICK: u32 = 1;
const VOX: u32 = 2;
const GTR: u32 = 3;
const OH: u32 = 4;
const SNARE: u32 = 5;

/// Console knobs for one test.
#[derive(Clone)]
struct Knobs {
    lowcut: (bool, f64),
    dyn_on: bool,
    ratio: &'static str,
    threshold: f64,
    attack: f64,
    gate_on: bool,
    gate_release: f64,
    decay_s: f64,
    predelay_ms: f64,
    damp_hz: f64,
    delay_ms: f64,
    feedback_pct: f64,
    fhc_hz: f64,
    gtr_verb_send_on: bool,
    noai_vox: bool,
    snare_no_sends: bool,
}

impl Default for Knobs {
    fn default() -> Self {
        Knobs {
            lowcut: (false, 80.0),
            dyn_on: false,
            ratio: "3.0",
            threshold: -20.0,
            attack: 10.0,
            gate_on: false,
            gate_release: 200.0,
            decay_s: 1.2,
            predelay_ms: 40.0,
            damp_hz: 6000.0,
            delay_ms: 450.0,
            feedback_pct: 50.0,
            fhc_hz: 4500.0,
            gtr_verb_send_on: false,
            noai_vox: false,
            snare_no_sends: false,
        }
    }
}

struct Console {
    state: ConsoleState,
    policy: Policy,
    ctx: RemitContext,
    session: RemitSession,
}

impl Console {
    fn remit(&self) -> Remit<'_> {
        Remit {
            policy: &self.policy,
            ctx: &self.ctx,
            session: &self.session,
        }
    }
}

fn console(k: &Knobs) -> Console {
    let f = |id: String, class, unit, lo, hi, v: f64| {
        (ParamSpec::float(id, class, unit, lo, hi), Value::Float(v))
    };
    let b = |id: String, class, v: bool| (ParamSpec::boolean(id, class), Value::Bool(v));
    let e = |id: String, class, opts: &[&str], v: &str| {
        (
            ParamSpec::enumeration(id, class, opts),
            Value::Enum(v.into()),
        )
    };
    let chain: Vec<Block> = [
        "in", "filter", "gate", "eq", "dyn", "insert.1", "fader", "pan",
    ]
    .iter()
    .map(|x| Block::parse(x))
    .collect();
    let send = |dest: StripId, on: bool, level_db: f64| SendInfo {
        dest,
        on,
        level_db,
        tap: SendTap::Post,
        tap_after: Block::Pan,
    };
    let mut strips = Vec::new();
    let mut params: Vec<(ParamSpec, Value)> = Vec::new();
    for (n, name) in [
        (KICK, "KICK"),
        (VOX, "VOX"),
        (GTR, "GTR"),
        (OH, "OH"),
        (SNARE, "SNARE"),
    ] {
        let id = sid("input", n);
        let mut s = Strip::new(id.clone(), StripKind::Input, name);
        s.chain = chain.clone();
        if n == VOX && k.noai_vox {
            s.tags = vec!["NOAI".into()];
        }
        let (verb_on, verb_lvl) = match n {
            VOX => (true, -10.0),
            OH => (true, -15.0),
            GTR => (
                k.gtr_verb_send_on,
                if k.gtr_verb_send_on { -12.0 } else { -144.0 },
            ),
            _ => (false, -144.0),
        };
        let (dly_on, dly_lvl) = if n == GTR {
            (true, -12.0)
        } else {
            (false, -144.0)
        };
        s.sends = vec![
            send(sid("bus", 1), verb_on, verb_lvl),
            send(sid("bus", 2), dly_on, dly_lvl),
            send(sid("main", 1), true, 0.0),
        ];
        if n == SNARE && k.snare_no_sends {
            s.sends.clear();
            s.sends.push(send(sid("main", 1), true, 0.0));
        }
        strips.push(s);
        let p = |rest: &str| format!("{id}/{rest}");
        params.extend([
            (
                ParamSpec::float(p("in/trim"), ParamClass::Trim, Unit::Db, -18.0, 18.0)
                    .with_step(0.1),
                Value::Float(0.0),
            ),
            b(p("filter/lowcut.on"), ParamClass::Filter, k.lowcut.0),
            f(
                p("filter/lowcut.freq"),
                ParamClass::Filter,
                Unit::Hz,
                20.0,
                2000.0,
                k.lowcut.1,
            ),
            e(
                p("filter/lowcut.slope"),
                ParamClass::Filter,
                &["6", "12", "18", "24"],
                "24",
            ),
            e(
                p("gate/model"),
                ParamClass::DynamicsModel,
                &["GATE"],
                "GATE",
            ),
            b(p("gate/on"), ParamClass::Dynamics, k.gate_on),
            f(
                p("gate/threshold"),
                ParamClass::Dynamics,
                Unit::Db,
                -80.0,
                0.0,
                -20.0,
            ),
            f(
                p("gate/range"),
                ParamClass::Dynamics,
                Unit::Db,
                3.0,
                60.0,
                60.0,
            ),
            f(
                p("gate/release"),
                ParamClass::Dynamics,
                Unit::Ms,
                4.0,
                4000.0,
                k.gate_release,
            ),
            e(p("eq/model"), ParamClass::EqModel, &["STD"], "STD"),
            b(p("eq/on"), ParamClass::Eq, true),
            e(p("eq/low.type"), ParamClass::Eq, &["PEQ", "SHV"], "SHV"),
            e(p("eq/high.type"), ParamClass::Eq, &["PEQ", "SHV"], "SHV"),
            e(p("dyn/model"), ParamClass::DynamicsModel, &["COMP"], "COMP"),
            b(p("dyn/on"), ParamClass::Dynamics, k.dyn_on),
            f(
                p("dyn/threshold"),
                ParamClass::Dynamics,
                Unit::Db,
                -60.0,
                0.0,
                k.threshold,
            ),
            e(
                p("dyn/ratio"),
                ParamClass::Dynamics,
                &["1.1", "1.5", "2.0", "3.0", "4.0", "6.0", "10", "20"],
                k.ratio,
            ),
            f(
                p("dyn/attack"),
                ParamClass::Dynamics,
                Unit::Ms,
                0.0,
                200.0,
                k.attack,
            ),
            f(
                p("dyn/release"),
                ParamClass::Dynamics,
                Unit::Ms,
                4.0,
                4000.0,
                150.0,
            ),
            f(
                p("dyn/makeup"),
                ParamClass::Dynamics,
                Unit::Db,
                -6.0,
                24.0,
                0.0,
            ),
            f(p("fader"), ParamClass::Fader, Unit::Db, -144.0, 10.0, 0.0),
            b(p("mute"), ParamClass::Mute, false),
            f(p("pan"), ParamClass::Pan, Unit::Pan, -100.0, 100.0, 0.0),
            f(
                p("send/bus.1/level"),
                ParamClass::SendLevel,
                Unit::Db,
                -144.0,
                10.0,
                verb_lvl,
            ),
            b(p("send/bus.1/on"), ParamClass::SendOn, verb_on),
            f(
                p("send/bus.2/level"),
                ParamClass::SendLevel,
                Unit::Db,
                -144.0,
                10.0,
                dly_lvl,
            ),
            b(p("send/bus.2/on"), ParamClass::SendOn, dly_on),
            b(p("send/main.1/on"), ParamClass::SendOn, true),
            f(
                p("send/main.1/level"),
                ParamClass::SendLevel,
                Unit::Db,
                -144.0,
                10.0,
                0.0,
            ),
        ]);
        for (slot, g, fr) in [("low", 0.0, 100.0), ("high", 0.0, 8000.0)] {
            params.push(f(
                p(&format!("eq/{slot}.gain")),
                ParamClass::Eq,
                Unit::Db,
                -15.0,
                15.0,
                g,
            ));
            params.push(f(
                p(&format!("eq/{slot}.freq")),
                ParamClass::Eq,
                Unit::Hz,
                20.0,
                20000.0,
                fr,
            ));
            params.push(f(
                p(&format!("eq/{slot}.q")),
                ParamClass::Eq,
                Unit::Q,
                0.44,
                10.0,
                0.7,
            ));
        }
        for band in 1..=4 {
            let fr = [200.0, 600.0, 2000.0, 6000.0][band - 1];
            params.push(f(
                p(&format!("eq/band.{band}.gain")),
                ParamClass::Eq,
                Unit::Db,
                -15.0,
                15.0,
                0.0,
            ));
            params.push(f(
                p(&format!("eq/band.{band}.freq")),
                ParamClass::Eq,
                Unit::Hz,
                20.0,
                20000.0,
                fr,
            ));
            params.push(f(
                p(&format!("eq/band.{band}.q")),
                ParamClass::Eq,
                Unit::Q,
                0.44,
                10.0,
                1.0,
            ));
        }
    }
    for (n, name, fx) in [(1, "VERB", 1), (2, "DLY", 2)] {
        let id = sid("bus", n);
        let mut s = Strip::new(id.clone(), StripKind::Bus, name);
        s.chain = vec![
            Block::In,
            Block::Eq,
            Block::Insert(1),
            Block::Fader,
            Block::Pan,
        ];
        s.inserts = vec![InsertInfo {
            point: Block::Insert(1),
            slot: Some(sid("fx", fx)),
            on: true,
        }];
        s.sends = vec![send(sid("main", 1), true, 0.0)];
        strips.push(s);
        params.push(f(
            format!("{id}/fader"),
            ParamClass::Fader,
            Unit::Db,
            -144.0,
            10.0,
            0.0,
        ));
        params.push(b(format!("{id}/send/main.1/on"), ParamClass::SendOn, true));
        params.push(f(
            format!("{id}/send/main.1/level"),
            ParamClass::SendLevel,
            Unit::Db,
            -144.0,
            10.0,
            0.0,
        ));
    }
    let mut main = Strip::new(sid("main", 1), StripKind::Main, "MAIN");
    main.chain = vec![Block::In, Block::Eq, Block::Dyn, Block::Fader];
    main.outputs = vec![mix_surface::model::OutputKind::Physical];
    strips.push(main);
    params.push(f(
        "main.1/fader".into(),
        ParamClass::Fader,
        Unit::Db,
        -144.0,
        10.0,
        0.0,
    ));
    for (n, model) in [(1, "HALL"), (2, "ST-DL")] {
        let id = sid("fx", n);
        let mut s = Strip::new(id.clone(), StripKind::Fx, "");
        s.fx = Some(FxSlotInfo {
            model: model.into(),
            category: FxCategory::Time,
        });
        strips.push(s);
        params.push(e(
            format!("{id}/model"),
            ParamClass::FxModel,
            &["HALL", "PLATE", "ST-DL"],
            model,
        ));
    }
    params.extend([
        f(
            "fx.1/param.dcy".into(),
            ParamClass::FxParam,
            Unit::Seconds,
            0.2,
            5.0,
            k.decay_s,
        ),
        f(
            "fx.1/param.pdel".into(),
            ParamClass::FxParam,
            Unit::Ms,
            0.0,
            200.0,
            k.predelay_ms,
        ),
        f(
            "fx.1/param.damp".into(),
            ParamClass::FxParam,
            Unit::Hz,
            1000.0,
            20000.0,
            k.damp_hz,
        ),
        f(
            "fx.2/param.time".into(),
            ParamClass::FxParam,
            Unit::Ms,
            1.0,
            3000.0,
            k.delay_ms,
        ),
        f(
            "fx.2/param.feed".into(),
            ParamClass::FxParam,
            Unit::Percent,
            0.0,
            100.0,
            k.feedback_pct,
        ),
        f(
            "fx.2/param.fhc".into(),
            ParamClass::FxParam,
            Unit::Hz,
            200.0,
            20000.0,
            k.fhc_hz,
        ),
    ]);
    let topo = Topology::new(strips);
    let policy = policy();
    let det = ScoringDetector::new(policy.detection.clone());
    let found = detect_topology(&topo, &policy.detection, &det);
    let roles = effective_roles(&found, &BTreeMap::new());
    let ctx = RemitContext::from_topology(&topo, &roles, &policy, &Capabilities::default(), false);
    Console {
        state: ConsoleState::from_parts(topo, params),
        policy,
        ctx,
        session: RemitSession::default(),
    }
}

// ------------------------------------------------------------------------------------------- sources

fn kick(f0: f32) -> SetupSummary {
    let x = synth::drum_track(&synth::DrumSpec::kick(f0), FS, 6.0, 0.5, 1);
    capture(&[&x], FS, "kick", Some(120.0))
}

/// A melodic source (plucked riff) for tone tests; `gain` scales the audio.
fn melodic(source: &str, gain: f32) -> SetupSummary {
    let x: Vec<f32> = synth::riff(&[220.0, 293.7, 392.0, 329.6], FS, 6.0, 0.5, 1.5, 4)
        .into_iter()
        .map(|v| v * gain)
        .collect();
    capture(&[&x], FS, source, Some(120.0))
}

fn add_curve(s: &mut SetupSummary, bands: &[Band]) {
    for (v, f) in s.tone.ltas_db.iter_mut().zip(ltas_centres()) {
        *v += bands.iter().map(|b| b.mag_db(FS, f)).sum::<f32>();
    }
}

fn stem(summary: SetupSummary) -> StemSetup {
    StemSetup {
        summary,
        sections: Vec::new(),
    }
}

fn targets(stems: Vec<(StemKind, StemSetup)>) -> StemTargets {
    let mut t = StemTargets {
        model: "fine@test".into(),
        ..Default::default()
    };
    for (k, s) in stems {
        t.quality.insert(
            k,
            StemQuality {
                bleed_db: -30.0,
                confidence: 0.9,
            },
        );
        t.setup.insert(k, s);
    }
    t
}

fn chan(
    n: u32,
    name: &str,
    source: &str,
    tap: CaptureTap,
    summary: SetupSummary,
) -> ChannelCapture {
    ChannelCapture {
        strip: sid("input", n),
        name: name.into(),
        source: Some(source.into()),
        tap,
        summary,
        wet: None,
        section: None,
        role_confidence: None,
        role_overridden: false,
        role_notes: Vec::new(),
        descriptor: None,
    }
}

fn run(
    c: &Console,
    t: Option<&StemTargets>,
    chans: &[ChannelCapture],
    cfg: &SetupConfig,
) -> SetupReport {
    let kb = KnowledgeBase::embedded();
    report(
        &SetupInput {
            reference: t,
            channels: chans,
            state: &c.state,
            remit: c.remit(),
        },
        kb,
        cfg,
    )
}

fn items_of(r: &SetupReport, kind: AdviceKind) -> Vec<&AdviceItem> {
    r.items().filter(|i| i.kind == kind).collect()
}

fn change<'a>(i: &'a AdviceItem, rest: &str) -> Option<&'a Value> {
    let Actuation::Actuatable { action, .. } = &i.actuation else {
        return None;
    };
    action
        .changes
        .iter()
        .find(|c| c.param.as_str().ends_with(rest))
        .map(|c| &c.to)
}

fn f64_of(v: Option<&Value>) -> f64 {
    v.and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
        .unwrap_or(f64::NAN)
}

// ------------------------------------------------------------------------------------------- tests

#[test]
fn drum_tuning_both_directions_and_match() {
    let c = console(&Knobs::default());
    let t = targets(vec![(StemKind::Kick, stem(kick(52.0)))]);
    for (yours, dir) in [(61.0, Some("down")), (45.0, Some("up")), (52.0, None)] {
        let r = run(
            &c,
            Some(&t),
            &[chan(
                KICK,
                "Kick",
                "kick",
                CaptureTap::Processed,
                kick(yours),
            )],
            &SetupConfig::default(),
        );
        assert_eq!(r.depth, ReferenceDepth::Fine);
        let tun = items_of(&r, AdviceKind::DrumTuning);
        match dir {
            Some(d) => {
                assert_eq!(tun.len(), 1, "{yours}: {r:#?}");
                let i = tun[0];
                assert_eq!(i.id, "setup:input.1:drum.tuning");
                assert!(i.title.contains(&format!("tune {d}")), "{}", i.title);
                assert!(
                    i.title.contains("52 Hz") && i.title.contains("G#1"),
                    "{}",
                    i.title
                );
                assert!(!i.actuation.is_actuatable());
                assert!(i.confidence > 0.3, "{}", i.confidence);
            }
            None => assert!(tun.is_empty(), "{tun:#?}"),
        }
    }
    // 61 → 52 Hz is ~2.8 semitones: "~3 semitones"
    let r = run(
        &c,
        Some(&t),
        &[chan(
            KICK,
            "Kick",
            "kick",
            CaptureTap::Processed,
            kick(61.0),
        )],
        &SetupConfig::default(),
    );
    assert!(
        r.items().any(|i| i.title.contains("~3 semitones")),
        "{r:#?}"
    );
}

/// M076: a reference kick 10 semitones away is not "tune down 10 semitones": too far to retune, EQ, half confidence.
#[test]
fn drum_tuning_too_far_to_retune() {
    let c = console(&Knobs::default());
    let t = targets(vec![(StemKind::Kick, stem(kick(36.0)))]);
    let near = targets(vec![(StemKind::Kick, stem(kick(55.0)))]);
    let yours = || chan(KICK, "Kick", "kick", CaptureTap::Processed, kick(64.0));
    let r = run(&c, Some(&t), &[yours()], &SetupConfig::default());
    let i = items_of(&r, AdviceKind::DrumTuning)[0];
    assert!(
        i.title.contains("too far to retune") && i.title.contains("36 Hz"),
        "{}",
        i.title
    );
    assert!(!i.title.contains("tune down"), "{}", i.title);
    let rn = run(&c, Some(&near), &[yours()], &SetupConfig::default());
    let n = items_of(&rn, AdviceKind::DrumTuning)[0];
    assert!(n.title.contains("tune down ~3 semitones"), "{}", n.title);
    assert!(
        i.confidence < 0.6 * n.confidence,
        "{} vs {}",
        i.confidence,
        n.confidence
    );
}

#[test]
fn drum_damping_both_directions() {
    let c = console(&Knobs::default());
    let mut r0 = kick(52.0);
    let d = r0.drum.as_mut().unwrap();
    d.ring_t60_ms = 200.0;
    let t = targets(vec![(StemKind::Kick, stem(r0.clone()))]);
    for (ring, word) in [(600.0, "more damping"), (60.0, "less damping"), (220.0, "")] {
        let mut y = r0.clone();
        y.drum.as_mut().unwrap().ring_t60_ms = ring;
        let r = run(
            &c,
            Some(&t),
            &[chan(KICK, "Kick", "kick", CaptureTap::Processed, y)],
            &SetupConfig::default(),
        );
        let d = items_of(&r, AdviceKind::DrumDamping);
        if word.is_empty() {
            assert!(d.is_empty(), "{d:#?}");
        } else {
            assert_eq!(d.len(), 1);
            assert!(d[0].title.contains(word), "{}", d[0].title);
            assert!(!d[0].actuation.is_actuatable());
        }
    }
}

#[test]
fn trim_both_directions_and_nominal_without_stems() {
    let c = console(&Knobs::default());
    for (gain, dir) in [(0.05, Some("up")), (4.0, Some("down")), (0.9, None)] {
        let y = melodic("lead_vocal", gain);
        let r = run(
            &c,
            None,
            &[chan(VOX, "Vox", "lead_vocal", CaptureTap::Input, y.clone())],
            &SetupConfig::default(),
        );
        assert_eq!(r.depth, ReferenceDepth::None);
        assert!(r.notes.iter().any(|n| n.contains("only gain staging")));
        let tr = items_of(&r, AdviceKind::Trim);
        match dir {
            Some(d) => {
                assert_eq!(tr.len(), 1, "gain {gain}: {:?}", y.gain);
                assert!(
                    tr[0].title.contains(&format!("trim {d}")),
                    "{}",
                    tr[0].title
                );
                let v = f64_of(change(tr[0], "in/trim"));
                assert_eq!(v > 0.0, d == "up", "{v}");
                if d == "up" {
                    // M076: up only to -12 dBFS peaks
                    assert!(
                        v <= f64::from(-12.0 - y.gain.true_peak_dbtp) + 1e-3,
                        "{v} {:?}",
                        y.gain
                    );
                }
                // the remit envelope (6 dB per session) clamps big trims
                assert!(v.abs() <= 6.0 + 1e-9, "{v}");
            }
            None => assert!(tr.is_empty(), "gain {gain}: {tr:#?} {:?}", y.gain),
        }
        // no stems: nothing but gain staging
        assert!(r.items().all(|i| i.kind == AdviceKind::Trim));
    }
}

#[test]
fn low_cut_both_directions_and_match() {
    let base = melodic("lead_vocal", 0.3);
    let mut refv = base.clone();
    add_curve(
        &mut refv,
        &[Band::LowCut {
            freq: 150.0,
            slope: 24,
        }],
    );
    let t = targets(vec![(StemKind::LeadVocal, stem(refv.clone()))]);
    // yours: no low cut, extra low end
    let mut rumble = base.clone();
    add_curve(
        &mut rumble,
        &[Band::LowShelf {
            freq: 120.0,
            gain_db: 18.0,
        }],
    );
    let c = console(&Knobs::default());
    let r = run(
        &c,
        Some(&t),
        &[chan(
            VOX,
            "Vox",
            "lead_vocal",
            CaptureTap::Processed,
            rumble,
        )],
        &SetupConfig::default(),
    );
    let lc = items_of(&r, AdviceKind::LowCut);
    assert_eq!(lc.len(), 1, "{r:#?}");
    assert_eq!(lc[0].id, "setup:input.2:lowcut");
    assert_eq!(change(lc[0], "lowcut.on"), Some(&Value::Bool(true)));
    let f = f64_of(change(lc[0], "lowcut.freq"));
    assert!((60.0..=200.0).contains(&f), "{f}");
    // yours: low cut far too high (400 Hz) on a processed capture → lower it
    let c = console(&Knobs {
        lowcut: (true, 400.0),
        ..Knobs::default()
    });
    let mut thin = base.clone();
    add_curve(
        &mut thin,
        &[Band::LowCut {
            freq: 400.0,
            slope: 24,
        }],
    );
    let r = run(
        &c,
        Some(&t),
        &[chan(VOX, "Vox", "lead_vocal", CaptureTap::Processed, thin)],
        &SetupConfig::default(),
    );
    let lc = items_of(&r, AdviceKind::LowCut);
    assert_eq!(lc.len(), 1, "{r:#?}");
    assert!(lc[0].title.contains("lower the low cut"), "{}", lc[0].title);
    assert!(f64_of(change(lc[0], "lowcut.freq")) < 400.0);
    // matches: same low end
    let c = console(&Knobs {
        lowcut: (true, 150.0),
        ..Knobs::default()
    });
    let r = run(
        &c,
        Some(&t),
        &[chan(
            VOX,
            "Vox",
            "lead_vocal",
            CaptureTap::Processed,
            refv.clone(),
        )],
        &SetupConfig::default(),
    );
    assert!(items_of(&r, AdviceKind::LowCut).is_empty(), "{r:#?}");
    assert!(items_of(&r, AdviceKind::Eq).is_empty(), "{r:#?}");
    // an input-tap capture of the raw source with the console's 150 Hz low cut also matches
    let r = run(
        &c,
        Some(&t),
        &[chan(
            VOX,
            "Vox",
            "lead_vocal",
            CaptureTap::Input,
            base.clone(),
        )],
        &SetupConfig::default(),
    );
    assert!(items_of(&r, AdviceKind::LowCut).is_empty(), "{r:#?}");
}

#[test]
fn eq_moves_both_directions_and_match() {
    let base = melodic("electric_guitar", 0.3);
    let t = targets(vec![(StemKind::Guitar, stem(base.clone()))]);
    let c = console(&Knobs::default());
    // yours has a +6 dB bell at 2.5 kHz → cut there
    let mut harsh = base.clone();
    add_curve(
        &mut harsh,
        &[Band::Peak {
            freq: 2500.0,
            gain_db: 6.0,
            q: 1.4,
        }],
    );
    let r = run(
        &c,
        Some(&t),
        &[chan(
            GTR,
            "Gtr",
            "electric_guitar",
            CaptureTap::Processed,
            harsh,
        )],
        &SetupConfig::default(),
    );
    let eq = items_of(&r, AdviceKind::Eq);
    assert!(!eq.is_empty(), "{r:#?}");
    let main = eq
        .iter()
        .max_by(|a, b| {
            a.evidence[0]
                .yours
                .unwrap()
                .abs()
                .total_cmp(&b.evidence[0].yours.unwrap().abs())
        })
        .unwrap();
    assert!(main.id.starts_with("setup:input.3:eq:"), "{}", main.id);
    assert!(main.evidence[0].yours.unwrap() < -3.0, "{main:#?}");
    let Actuation::Actuatable { action, phase, .. } = &main.actuation else {
        panic!("{main:#?}")
    };
    assert_eq!(phase, "tonal_eq");
    let g = action
        .changes
        .iter()
        .find(|c| c.param.leaf().ends_with(".gain"))
        .and_then(|c| c.to.as_f64())
        .unwrap();
    let fr = action
        .changes
        .iter()
        .find(|c| c.param.leaf().ends_with(".freq"))
        .and_then(|c| c.to.as_f64())
        .unwrap();
    assert!(g < -3.0 && (1500.0..4000.0).contains(&fr), "{action:?}");
    // yours lacks 400 Hz body → boost there
    let mut thin = base.clone();
    add_curve(
        &mut thin,
        &[Band::Peak {
            freq: 400.0,
            gain_db: -6.0,
            q: 1.0,
        }],
    );
    let r = run(
        &c,
        Some(&t),
        &[chan(
            GTR,
            "Gtr",
            "electric_guitar",
            CaptureTap::Processed,
            thin,
        )],
        &SetupConfig::default(),
    );
    let eq = items_of(&r, AdviceKind::Eq);
    assert!(
        eq.iter()
            .any(|i| i.evidence[0].yours.unwrap() > 3.0 && i.id.ends_with("lowmid")),
        "{eq:#?}"
    );
    // matches
    let r = run(
        &c,
        Some(&t),
        &[chan(
            GTR,
            "Gtr",
            "electric_guitar",
            CaptureTap::Processed,
            base.clone(),
        )],
        &SetupConfig::default(),
    );
    assert!(items_of(&r, AdviceKind::Eq).is_empty(), "{r:#?}");
    // stricter scrutiny finds a 2 dB difference the default ignores
    let mut slight = base.clone();
    add_curve(
        &mut slight,
        &[Band::Peak {
            freq: 2500.0,
            gain_db: 2.5,
            q: 1.0,
        }],
    );
    let ch = [chan(
        GTR,
        "Gtr",
        "electric_guitar",
        CaptureTap::Processed,
        slight,
    )];
    assert!(items_of(
        &run(&c, Some(&t), &ch, &SetupConfig::default()),
        AdviceKind::Eq
    )
    .is_empty());
    let strict = SetupConfig {
        scrutiny: 0.5,
        ..Default::default()
    };
    assert!(!items_of(&run(&c, Some(&t), &ch, &strict), AdviceKind::Eq).is_empty());
}

fn with_comp(mut s: SetupSummary, score: f32, gr: f32, crest: f32) -> SetupSummary {
    s.dynamics.comp_score = score;
    s.dynamics.gr_proxy_db = gr;
    s.dynamics.crest_db = crest;
    s.dynamics.comp_confidence = 0.8;
    s
}

#[test]
fn compressor_both_directions_and_match() {
    let base = melodic("lead_vocal", 0.3);
    let t = targets(vec![(
        StemKind::LeadVocal,
        stem(with_comp(base.clone(), 0.7, 8.0, 10.0)),
    )]);
    // under-compressed, compressor off → on, ratio from the reference's score
    let c = console(&Knobs::default());
    let r = run(
        &c,
        Some(&t),
        &[chan(
            VOX,
            "Vox",
            "lead_vocal",
            CaptureTap::Processed,
            with_comp(base.clone(), 0.1, 1.0, 18.0),
        )],
        &SetupConfig::default(),
    );
    let cp = items_of(&r, AdviceKind::Compressor);
    assert_eq!(cp.len(), 1, "{r:#?}");
    assert_eq!(cp[0].id, "setup:input.2:comp");
    assert_eq!(change(cp[0], "dyn/on"), Some(&Value::Bool(true)));
    assert!(f64_of(change(cp[0], "dyn/ratio")) >= 3.0);
    // over-compressed, compressor on at 10:1 → less
    let c = console(&Knobs {
        dyn_on: true,
        ratio: "10",
        threshold: -35.0,
        ..Knobs::default()
    });
    let r = run(
        &c,
        Some(&t),
        &[chan(
            VOX,
            "Vox",
            "lead_vocal",
            CaptureTap::Processed,
            with_comp(base.clone(), 0.98, 18.0, 5.0),
        )],
        &SetupConfig::default(),
    );
    let cp = items_of(&r, AdviceKind::Compressor);
    let i = cp
        .iter()
        .find(|i| i.id == "setup:input.2:comp")
        .expect("comp item");
    assert!(i.title.contains("less compression"), "{}", i.title);
    assert!(f64_of(change(i, "dyn/ratio")) < 10.0);
    assert!(f64_of(change(i, "dyn/threshold")) > -35.0);
    // matches
    let r = run(
        &c,
        Some(&t),
        &[chan(
            VOX,
            "Vox",
            "lead_vocal",
            CaptureTap::Processed,
            with_comp(base.clone(), 0.72, 8.5, 10.0),
        )],
        &SetupConfig::default(),
    );
    assert!(items_of(&r, AdviceKind::Compressor).is_empty(), "{r:#?}");
    // input-tap capture with the compressor on: not judged
    let r = run(
        &c,
        Some(&t),
        &[chan(
            VOX,
            "Vox",
            "lead_vocal",
            CaptureTap::Input,
            with_comp(base.clone(), 0.1, 1.0, 18.0),
        )],
        &SetupConfig::default(),
    );
    assert!(items_of(&r, AdviceKind::Compressor).is_empty());
    assert!(r.channels[0]
        .notes
        .iter()
        .any(|n| n.contains("compressor on")));
}

#[test]
fn compressor_attack_both_directions() {
    let base = melodic("lead_vocal", 0.3);
    let mut refv = with_comp(base.clone(), 0.6, 6.0, 10.0);
    refv.dynamics.transient_to_body_db = Some(8.0);
    let t = targets(vec![(StemKind::LeadVocal, stem(refv))]);
    let c = console(&Knobs {
        dyn_on: true,
        ratio: "4.0",
        attack: 10.0,
        ..Knobs::default()
    });
    for (ttb, slower) in [(2.0, Some(true)), (14.0, Some(false)), (8.5, None)] {
        let mut y = with_comp(base.clone(), 0.62, 6.0, 10.0);
        y.dynamics.transient_to_body_db = Some(ttb);
        let r = run(
            &c,
            Some(&t),
            &[chan(VOX, "Vox", "lead_vocal", CaptureTap::Processed, y)],
            &SetupConfig::default(),
        );
        let a: Vec<_> = r
            .items()
            .filter(|i| i.id.ends_with("comp.attack"))
            .collect();
        match slower {
            Some(s) => {
                assert_eq!(a.len(), 1, "{r:#?}");
                let v = f64_of(change(a[0], "dyn/attack"));
                assert_eq!(v > 10.0, s, "{v}");
            }
            None => assert!(a.is_empty(), "{a:#?}"),
        }
    }
}

#[test]
fn section_aware_compression() {
    let base = melodic("lead_vocal", 0.3);
    let mut s = stem(with_comp(base.clone(), 0.4, 4.0, 12.0));
    let mut chorus = s.summary.dynamics.clone();
    chorus.comp_score = 0.85;
    chorus.gr_proxy_db = 10.0;
    s.sections = vec![SectionSetup {
        index: 1,
        label: "Chorus".into(),
        start_s: 30.0,
        end_s: 60.0,
        active_rms_dbfs: -20.0,
        dynamics: chorus,
    }];
    let t = targets(vec![(StemKind::LeadVocal, s)]);
    let c = console(&Knobs::default());
    let y = with_comp(base.clone(), 0.42, 4.0, 12.0);
    // whole-song comparison: matches
    let mut ch = chan(VOX, "Vox", "lead_vocal", CaptureTap::Processed, y);
    let r = run(
        &c,
        Some(&t),
        std::slice::from_ref(&ch),
        &SetupConfig::default(),
    );
    assert!(items_of(&r, AdviceKind::Compressor).is_empty());
    // captured in the chorus: the reference compresses the chorus harder
    ch.section = Some("chorus".into());
    let r = run(&c, Some(&t), &[ch], &SetupConfig::default());
    let cp = items_of(&r, AdviceKind::Compressor);
    assert_eq!(cp.len(), 1, "{r:#?}");
    assert_eq!(cp[0].section.as_deref(), Some("Chorus"));
    assert!(cp[0].title.contains("in the Chorus"), "{}", cp[0].title);
}

fn with_gate(
    mut s: SetupSummary,
    gated: bool,
    floor_rel: f32,
    cut_ms: Option<f32>,
) -> SetupSummary {
    s.dynamics.gate = Some(GateSummary {
        floor_dbfs: s.gain.peak_dbfs + floor_rel,
        floor_rel_peak_db: floor_rel,
        truncated_fraction: if gated { 0.9 } else { 0.0 },
        truncation_ms: cut_ms,
        likely_gated: gated,
        confidence: 0.8,
    });
    s
}

#[test]
fn gate_both_directions_and_match() {
    let base = synth::drum_track(&synth::DrumSpec::snare(190.0), FS, 6.0, 0.5, 2);
    let base = capture(&[&base], FS, "snare_top", Some(120.0));
    let mut refs = with_gate(base.clone(), true, -60.0, Some(180.0));
    refs.drum.as_mut().unwrap().ring_t60_ms = 400.0;
    let t = targets(vec![(StemKind::Snare, stem(refs))]);
    // reference gated, yours bleeds (floor -25 dB) → gate on
    let c = console(&Knobs::default());
    let r = run(
        &c,
        Some(&t),
        &[chan(
            SNARE,
            "Snare",
            "snare_top",
            CaptureTap::Processed,
            with_gate(base.clone(), false, -25.0, None),
        )],
        &SetupConfig::default(),
    );
    let g = items_of(&r, AdviceKind::Gate);
    assert_eq!(g.len(), 1, "{r:#?}");
    assert_eq!(change(g[0], "gate/on"), Some(&Value::Bool(true)));
    let thr = f64_of(change(g[0], "gate/threshold"));
    let peak = base.gain.peak_dbfs as f64;
    assert!(thr < peak && thr > peak - 25.0, "{thr} vs peak {peak}");
    assert!((f64_of(change(g[0], "gate/release")) - 126.0).abs() < 1.0);
    // yours gated hard (cut at 60 ms), reference rings naturally → longer release
    let mut natural = with_gate(base.clone(), false, -60.0, None);
    natural.drum.as_mut().unwrap().ring_t60_ms = 400.0;
    let t2 = targets(vec![(StemKind::Snare, stem(natural))]);
    let c = console(&Knobs {
        gate_on: true,
        gate_release: 50.0,
        ..Knobs::default()
    });
    let r = run(
        &c,
        Some(&t2),
        &[chan(
            SNARE,
            "Snare",
            "snare_top",
            CaptureTap::Processed,
            with_gate(base.clone(), true, -60.0, Some(60.0)),
        )],
        &SetupConfig::default(),
    );
    let g = items_of(&r, AdviceKind::Gate);
    assert_eq!(g.len(), 1, "{r:#?}");
    assert!(f64_of(change(g[0], "gate/release")) > 50.0);
    // both gated alike: nothing
    let r = run(
        &c,
        Some(&t),
        &[chan(
            SNARE,
            "Snare",
            "snare_top",
            CaptureTap::Processed,
            with_gate(base.clone(), true, -58.0, Some(170.0)),
        )],
        &SetupConfig::default(),
    );
    assert!(items_of(&r, AdviceKind::Gate).is_empty(), "{r:#?}");
}

fn with_drive(mut s: SetupSummary, class: &str, score: f32) -> SetupSummary {
    s.drive = Some(DriveSummary {
        class: class.into(),
        score,
        confidence: 0.8,
        line: true,
    });
    s
}

#[test]
fn drive_both_directions_and_match() {
    let base = melodic("electric_guitar", 0.3);
    let t = targets(vec![(
        StemKind::Guitar,
        stem(with_drive(base.clone(), "crunch", 0.6)),
    )]);
    let c = console(&Knobs::default());
    for (class, score, want) in [
        ("clean", 0.1, Some("more amp gain")),
        ("high_gain", 0.9, Some("less amp gain")),
        ("crunch", 0.55, None),
    ] {
        let r = run(
            &c,
            Some(&t),
            &[chan(
                GTR,
                "Gtr",
                "electric_guitar",
                CaptureTap::Processed,
                with_drive(base.clone(), class, score),
            )],
            &SetupConfig::default(),
        );
        let d = items_of(&r, AdviceKind::Drive);
        match want {
            Some(w) => {
                assert_eq!(d.len(), 1);
                assert!(
                    d[0].title.contains(w) && d[0].title.contains("don't fix this with EQ"),
                    "{}",
                    d[0].title
                );
                assert!(
                    d[0].title.contains("ref is crunch (0.6)")
                        || d[0].title.contains("reference is crunch (0.6)")
                );
                assert!(!d[0].actuation.is_actuatable());
            }
            None => assert!(d.is_empty(), "{d:#?}"),
        }
    }
}

fn verb(rt60: f32, predelay: f32, hf_ratio: f32, dr: f32) -> ReverbSummary {
    ReverbSummary {
        rt60_s: rt60,
        rt60_bands: vec![(1000.0, Some(rt60)), (4000.0, Some(rt60 * hf_ratio))],
        predelay_ms: Some(predelay),
        direct_to_reverb_db: Some(dr),
        tail_correlation: Some(0.2),
        confidence: 0.8,
    }
}

#[test]
fn reverb_fx_both_directions_and_match() {
    let mut refv = melodic("lead_vocal", 0.3);
    refv.reverb = Some(verb(1.2, 40.0, 0.6, 6.0));
    let t = targets(vec![(StemKind::LeadVocal, stem(refv))]);
    let y = melodic("lead_vocal", 0.3);
    let vox = || chan(VOX, "Vox", "lead_vocal", CaptureTap::Processed, y.clone());
    // decay too long, no pre-delay, too bright
    let c = console(&Knobs {
        decay_s: 4.0,
        predelay_ms: 0.0,
        damp_hz: 16000.0,
        ..Knobs::default()
    });
    let r = run(&c, Some(&t), &[vox()], &SetupConfig::default());
    assert_eq!(r.fx.len(), 1, "{r:#?}");
    let fx = &r.fx[0];
    assert_eq!(
        (fx.slot.clone(), fx.kind, fx.model.as_str()),
        (sid("fx", 1), FxKind::Reverb, "HALL")
    );
    let by = |id: &str| fx.items.iter().find(|i| i.id == id);
    let d = by("setup:fx.1:reverb.decay").expect("decay");
    assert!(
        (f64_of(change(d, "param.dcy")) - 1.2).abs() < 0.05,
        "{d:#?}"
    );
    let p = by("setup:fx.1:reverb.predelay").expect("predelay");
    assert!((f64_of(change(p, "param.pdel")) - 40.0).abs() < 1.0);
    let dm = by("setup:fx.1:reverb.damping").expect("damping");
    assert!(f64_of(change(dm, "param.damp")) < 10000.0);
    assert!(d.actuation.is_actuatable());
    // too short
    let c = console(&Knobs {
        decay_s: 0.4,
        ..Knobs::default()
    });
    let r = run(&c, Some(&t), &[vox()], &SetupConfig::default());
    let d = r.item("setup:fx.1:reverb.decay").expect("decay");
    assert!(f64_of(change(d, "param.dcy")) > 0.4);
    // matches (defaults: 1.2 s, 40 ms, 6 kHz)
    let r = run(&c_default(), Some(&t), &[vox()], &SetupConfig::default());
    assert!(r.fx.is_empty(), "{r:#?}");
    // reverb=None in the reference (dense material): no evidence, no advice
    let t0 = targets(vec![(
        StemKind::LeadVocal,
        stem(melodic("lead_vocal", 0.3)),
    )]);
    let c = console(&Knobs {
        decay_s: 4.0,
        ..Knobs::default()
    });
    let r = run(&c, Some(&t0), &[vox()], &SetupConfig::default());
    assert!(
        r.fx.is_empty() && items_of(&r, AdviceKind::Reverb).is_empty(),
        "{r:#?}"
    );
}

fn c_default() -> Console {
    console(&Knobs::default())
}

#[test]
fn reverb_send_level_and_missing_reverb() {
    let mut refv = melodic("lead_vocal", 0.3);
    refv.reverb = Some(verb(1.2, 40.0, 0.6, 6.0));
    let t = targets(vec![
        (StemKind::LeadVocal, stem(refv.clone())),
        (StemKind::Guitar, stem(refv.clone())),
    ]);
    let c = c_default();
    // wet capture: yours is 12 dB direct-to-reverb (drier) vs 6 → send up 6 dB
    let mut wet = melodic("lead_vocal", 0.3);
    wet.reverb = Some(verb(1.2, 40.0, 0.6, 12.0));
    let mut vox = chan(
        VOX,
        "Vox",
        "lead_vocal",
        CaptureTap::Processed,
        melodic("lead_vocal", 0.3),
    );
    vox.wet = Some(wet.clone());
    let r = run(&c, Some(&t), &[vox.clone()], &SetupConfig::default());
    let s = r.item("setup:input.2:reverb.send").expect("send item");
    assert!(
        (f64_of(change(s, "send/bus.1/level")) - (-4.0)).abs() < 0.1,
        "{s:#?}"
    );
    // wetter than the reference → down
    wet.reverb = Some(verb(1.2, 40.0, 0.6, 0.0));
    vox.wet = Some(wet);
    let r = run(&c, Some(&t), &[vox], &SetupConfig::default());
    let s = r.item("setup:input.2:reverb.send").expect("send item");
    assert!(f64_of(change(s, "send/bus.1/level")) < -10.0);
    // the guitar's reverb send is off: turn it on (a revive: conditional in the default remit)
    let gtr = chan(
        GTR,
        "Gtr",
        "electric_guitar",
        CaptureTap::Processed,
        melodic("electric_guitar", 0.3),
    );
    let r = run(
        &c,
        Some(&t),
        std::slice::from_ref(&gtr),
        &SetupConfig::default(),
    );
    let m = r.item("setup:input.3:reverb.missing").expect("missing");
    assert_eq!(change(m, "send/bus.1/on"), Some(&Value::Bool(true)));
    let Actuation::Actuatable {
        needs_confirmation, ..
    } = &m.actuation
    else {
        panic!()
    };
    assert!(!needs_confirmation.is_empty(), "revive needs confirmation");
    // a snare with no send to any reverb: advisory (the assistant does not patch)
    let snare = || {
        let x = synth::drum_track(&synth::DrumSpec::snare(190.0), FS, 6.0, 0.5, 2);
        capture(&[&x], FS, "snare_top", Some(120.0))
    };
    let mut sref = snare();
    sref.reverb = Some(verb(0.8, 10.0, 0.6, 8.0));
    let ts = targets(vec![(StemKind::Snare, stem(sref))]);
    let c = console(&Knobs {
        snare_no_sends: true,
        ..Knobs::default()
    });
    let r = run(
        &c,
        Some(&ts),
        &[chan(
            SNARE,
            "Snare",
            "snare_top",
            CaptureTap::Processed,
            snare(),
        )],
        &SetupConfig::default(),
    );
    let m = r.item("setup:input.5:reverb.missing").expect("missing");
    assert!(!m.actuation.is_actuatable());
    // M076: kick (and bass) are kept dry: a reverb measured on the kick stem is not advised, the note says why
    let mut kref = kick(52.0);
    kref.reverb = Some(verb(1.2, 10.0, 0.6, 8.0));
    let tk = targets(vec![(StemKind::Kick, stem(kref))]);
    let r = run(
        &c_default(),
        Some(&tk),
        &[chan(
            KICK,
            "Kick",
            "kick",
            CaptureTap::Processed,
            kick(52.0),
        )],
        &SetupConfig::default(),
    );
    assert!(items_of(&r, AdviceKind::Reverb).is_empty(), "{r:#?}");
    assert!(r.channels[0].notes.iter().any(|n| n.contains("kept dry")));
}

#[test]
fn delay_fx_time_at_live_tempo_feedback_filter() {
    let mut refg = melodic("electric_guitar", 0.3);
    refg.delay = Some(DelaySummary {
        time_ms: 375.0,
        note: Some("1/8D".into()),
        feedback: 0.5,
        first_repeat_db: -8.0,
        repeat_hf_db: -8.0,
        repeat_lf_db: 0.0,
        confidence: 0.8,
    });
    let t = targets(vec![(StemKind::Guitar, stem(refg))]);
    let gtr = || {
        chan(
            GTR,
            "Gtr",
            "electric_guitar",
            CaptureTap::Processed,
            melodic("electric_guitar", 0.3),
        )
    };
    let cfg = SetupConfig {
        tempo_bpm: Some(100.0),
        ..Default::default()
    };
    // live at 100 BPM: 1/8D = 450 ms; console at 300 ms, 10 % feedback, open repeats
    let c = console(&Knobs {
        delay_ms: 300.0,
        feedback_pct: 10.0,
        fhc_hz: 18000.0,
        ..Knobs::default()
    });
    let r = run(&c, Some(&t), &[gtr()], &cfg);
    assert_eq!(r.fx.len(), 1, "{r:#?}");
    let fx = &r.fx[0];
    assert_eq!(fx.kind, FxKind::Delay);
    let tm = r.item("setup:fx.2:delay.time").expect("time");
    assert!(
        (f64_of(change(tm, "param.time")) - 450.0).abs() < 1.0,
        "{tm:#?}"
    );
    assert!(tm.title.contains("1/8D at 100 BPM"), "{}", tm.title);
    let fb = r.item("setup:fx.2:delay.feedback").expect("feedback");
    // the remit's FX envelope limits one step; the title carries the recommendation
    assert!(f64_of(change(fb, "param.feed")) > 10.0, "{fb:#?}");
    assert!(fb.title.contains("→ 50 %"), "{}", fb.title);
    let fl = r.item("setup:fx.2:delay.filter").expect("filter");
    assert!(f64_of(change(fl, "param.fhc")) < 6000.0);
    // too much feedback → down
    let c = console(&Knobs {
        feedback_pct: 90.0,
        ..Knobs::default()
    });
    let r = run(&c, Some(&t), &[gtr()], &cfg);
    let fb = r.item("setup:fx.2:delay.feedback").expect("feedback");
    assert!(f64_of(change(fb, "param.feed")) < 90.0);
    // matches (450 ms, 50 %, 4.5 kHz)
    let r = run(&c_default(), Some(&t), &[gtr()], &cfg);
    assert!(r.fx.is_empty(), "{r:#?}");
    // without a live tempo the reference's own time is used
    let r = run(&c_default(), Some(&t), &[gtr()], &SetupConfig::default());
    let tm = r.item("setup:fx.2:delay.time").expect("time");
    let want = f64_of(change(tm, "param.time"));
    assert!(
        (want - 375.0).abs() < 1.0 || tm.title.contains("BPM"),
        "{tm:#?}"
    );
}

#[test]
fn coarse_stems_fewer_lower_confidence_and_low_confidence_stems_skipped() {
    let kref = kick(52.0);
    // coarse only: the kick channel is compared with the whole drums stem for space only
    let mut drums = kref.clone();
    drums.reverb = Some(verb(1.0, 20.0, 0.6, 6.0));
    let mut t = targets(vec![(StemKind::Drums, stem(drums))]);
    let c = c_default();
    let r = run(
        &c,
        Some(&t),
        &[chan(
            KICK,
            "Kick",
            "kick",
            CaptureTap::Processed,
            kick(61.0),
        )],
        &SetupConfig::default(),
    );
    assert_eq!(r.depth, ReferenceDepth::Coarse);
    assert!(r.notes.iter().any(|n| n.contains("coarse")));
    assert!(items_of(&r, AdviceKind::DrumTuning).is_empty(), "{r:#?}");
    let ch = &r.channels[0];
    let m = ch.stem.as_ref().unwrap();
    assert!(!m.fine && m.factor < 0.5 && m.stem == StemKind::Drums);
    assert!(ch.notes.iter().any(|n| n.contains("only space")));
    // the fine kick stem below the confidence floor: never advised from (not replaced by its parent)
    t.setup.insert(StemKind::Kick, stem(kref));
    t.quality.insert(
        StemKind::Kick,
        StemQuality {
            bleed_db: -3.0,
            confidence: 0.1,
        },
    );
    let r = run(
        &c,
        Some(&t),
        &[chan(
            KICK,
            "Kick",
            "kick",
            CaptureTap::Processed,
            kick(61.0),
        )],
        &SetupConfig::default(),
    );
    // only the reference-free gain check remains
    assert!(
        r.channels[0]
            .items
            .iter()
            .all(|i| i.kind == AdviceKind::Trim),
        "{r:#?}"
    );
    assert!(
        r.channels[0].notes.iter().any(|n| n.contains("below")),
        "{:?}",
        r.channels[0].notes
    );
}

#[test]
fn overheads_compare_space_only() {
    let mut drums = kick(52.0);
    drums.reverb = Some(verb(1.0, 20.0, 0.6, 6.0));
    let t = targets(vec![
        (StemKind::Drums, stem(drums)),
        (StemKind::Kick, stem(kick(52.0))),
    ]);
    let c = console(&Knobs {
        decay_s: 3.0,
        ..Knobs::default()
    });
    let mut y = kick(61.0);
    add_curve(
        &mut y,
        &[Band::Peak {
            freq: 3000.0,
            gain_db: 8.0,
            q: 1.0,
        }],
    );
    let r = run(
        &c,
        Some(&t),
        &[chan(OH, "OH", "overheads", CaptureTap::Processed, y)],
        &SetupConfig::default(),
    );
    // trim (clipping) is reference-free; nothing else is judged from the whole-kit stem
    assert!(
        r.channels[0]
            .items
            .iter()
            .all(|i| matches!(i.kind, AdviceKind::Reverb | AdviceKind::Trim)),
        "{r:#?}"
    );
    let d = r
        .item("setup:fx.1:reverb.decay")
        .expect("decay from the drums stem");
    assert!(d.confidence < 0.6, "{}", d.confidence);
}

#[test]
fn remit_decides_actuatable_vs_advisory() {
    let base = melodic("lead_vocal", 0.3);
    let mut refv = base.clone();
    add_curve(
        &mut refv,
        &[Band::LowCut {
            freq: 150.0,
            slope: 24,
        }],
    );
    let t = targets(vec![(StemKind::LeadVocal, stem(refv))]);
    let mut y = base.clone();
    add_curve(
        &mut y,
        &[Band::LowShelf {
            freq: 120.0,
            gain_db: 18.0,
        }],
    );
    let ch = [chan(VOX, "Vox", "lead_vocal", CaptureTap::Processed, y)];
    let r = run(&c_default(), Some(&t), &ch, &SetupConfig::default());
    assert!(r
        .item("setup:input.2:lowcut")
        .unwrap()
        .actuation
        .is_actuatable());
    // the engineer tagged the vocal NOAI: every console change on it is forbidden → advisory with the reason
    let c = console(&Knobs {
        noai_vox: true,
        ..Knobs::default()
    });
    let r = run(&c, Some(&t), &ch, &SetupConfig::default());
    let i = r.item("setup:input.2:lowcut").unwrap();
    let Actuation::Advisory { reason } = &i.actuation else {
        panic!("{i:#?}")
    };
    assert!(reason.contains("outside the remit"), "{reason}");
    assert!(r.moves(None).is_empty());
}

#[test]
fn moves_follow_workflow_order_and_ids_are_stable() {
    let base = melodic("lead_vocal", 0.03);
    let mut refv = with_comp(base.clone(), 0.7, 8.0, 10.0);
    add_curve(
        &mut refv,
        &[Band::LowCut {
            freq: 150.0,
            slope: 24,
        }],
    );
    let t = targets(vec![(StemKind::LeadVocal, stem(refv))]);
    let mut y = with_comp(base.clone(), 0.1, 1.0, 18.0);
    add_curve(
        &mut y,
        &[Band::LowShelf {
            freq: 120.0,
            gain_db: 18.0,
        }],
    );
    let ch = [chan(VOX, "Vox", "lead_vocal", CaptureTap::Input, y)];
    let c = c_default();
    let r1 = run(&c, Some(&t), &ch, &SetupConfig::default());
    let r2 = run(&c, Some(&t), &ch, &SetupConfig::default());
    let ids1: Vec<&str> = r1.items().map(|i| i.id.as_str()).collect();
    let ids2: Vec<&str> = r2.items().map(|i| i.id.as_str()).collect();
    assert_eq!(ids1, ids2);
    for want in [
        "setup:input.2:trim",
        "setup:input.2:lowcut",
        "setup:input.2:comp",
    ] {
        assert!(ids1.contains(&want), "{want} in {ids1:?}");
    }
    let moves = r1.moves(None);
    let phases: Vec<&str> = moves.iter().map(|m| m.phase.as_str()).collect();
    let pos = |p: &str| phases.iter().position(|x| *x == p).unwrap();
    assert!(
        pos("gain_staging") < pos("cleanup_filter") && pos("cleanup_filter") < pos("dynamics"),
        "{phases:?}"
    );
    assert!(moves
        .iter()
        .all(|m| m.problem.starts_with("setup:") && m.benefit > 0.0));
    let only = r1.moves(Some(&["setup:input.2:lowcut"]));
    assert_eq!(only.len(), 1);
    assert_eq!(only[0].strip, sid("input", VOX));
    // JSON round trip of the report (GUI/daemon wire format)
    let j = serde_json::to_string(&r1).unwrap();
    let back: SetupReport = serde_json::from_str(&j).unwrap();
    assert_eq!(
        back.items().map(|i| &i.id).collect::<Vec<_>>(),
        r1.items().map(|i| &i.id).collect::<Vec<_>>()
    );
    assert_eq!(back.moves(None).len(), moves.len());
}

#[test]
fn role_to_stem_table() {
    assert_eq!(
        stem_for_role("kick"),
        Some((Some(StemKind::Kick), StemKind::Drums))
    );
    assert_eq!(
        stem_for_role("tom_floor"),
        Some((Some(StemKind::Toms), StemKind::Drums))
    );
    assert_eq!(
        stem_for_role("lead_vocal"),
        Some((Some(StemKind::LeadVocal), StemKind::Vocals))
    );
    assert_eq!(stem_for_role("bass_di"), Some((None, StemKind::Bass)));
    assert_eq!(
        stem_for_role("keys_synth"),
        Some((Some(StemKind::OtherRest), StemKind::Other))
    );
    assert_eq!(stem_for_role("speech"), None);
    let _ = ParamId::new("x");
}

/// M076 (real multitrack): drum mics through a song the drummer sat out peaked at -43..-56 dBFS and got "trim up
/// 49 dB" plus tuning/EQ items measured on bleed. An idle input says so (advisory, low confidence) and is not
/// compared.
#[test]
fn idle_input_is_flagged_not_compared() {
    let t = targets(vec![(
        StemKind::Guitar,
        stem(melodic("electric_guitar", 0.3)),
    )]);
    let quiet = melodic("electric_guitar", 0.004); // peaks ~-48 dBFS
    assert!(quiet.gain.peak_dbfs < -40.0, "{:?}", quiet.gain);
    let r = run(
        &c_default(),
        Some(&t),
        &[chan(
            GTR,
            "Gtr",
            "electric_guitar",
            CaptureTap::Input,
            quiet,
        )],
        &SetupConfig::default(),
    );
    let ch = &r.channels[0];
    assert_eq!(ch.items.len(), 1, "{ch:#?}");
    let i = &ch.items[0];
    assert_eq!(i.kind, AdviceKind::Trim);
    assert!(i.title.contains("barely any signal"), "{}", i.title);
    assert!(!i.actuation.is_actuatable() && i.confidence <= 0.3);
    assert!(
        ch.notes.iter().any(|n| n.contains("idle")),
        "{:?}",
        ch.notes
    );
    // a processed (post-fader) capture can be quiet for other reasons: still compared
    let r = run(
        &c_default(),
        Some(&t),
        &[chan(
            GTR,
            "Gtr",
            "electric_guitar",
            CaptureTap::Processed,
            melodic("electric_guitar", 0.004),
        )],
        &SetupConfig::default(),
    );
    assert!(!r.channels[0].notes.iter().any(|n| n.contains("idle")));
}

/// M076: a channel 15-25 dB RMS away from its stem (a tom mic full of cymbals) gets no EQ items, a note instead;
/// a moderate difference keeps its items at a lower confidence than a small one.
#[test]
fn eq_needs_comparable_spectra() {
    let base = melodic("electric_guitar", 0.3);
    let t = targets(vec![(StemKind::Guitar, stem(base.clone()))]);
    let with = |bands: &[Band]| {
        let mut y = base.clone();
        add_curve(&mut y, bands);
        chan(GTR, "Gtr", "electric_guitar", CaptureTap::Processed, y)
    };
    let pk = |freq: f32, gain_db: f32| Band::Peak {
        freq,
        gain_db,
        q: 0.7,
    };
    // comb-like ±18 dB every half octave: not something three bands describe
    let mut w = base.clone();
    for (v, f) in w.tone.ltas_db.iter_mut().zip(ltas_centres()) {
        *v += if (f.log2() * 2.0).floor() as i32 % 2 == 0 {
            18.0
        } else {
            -18.0
        };
    }
    let wild = chan(GTR, "Gtr", "electric_guitar", CaptureTap::Processed, w);
    let r = run(&c_default(), Some(&t), &[wild], &SetupConfig::default());
    assert!(items_of(&r, AdviceKind::Eq).is_empty(), "{r:#?}");
    assert!(r.channels[0]
        .notes
        .iter()
        .any(|n| n.contains("too different")));
    let conf_of = |bands: &[Band]| {
        let r = run(
            &c_default(),
            Some(&t),
            &[with(bands)],
            &SetupConfig::default(),
        );
        items_of(&r, AdviceKind::Eq)
            .iter()
            .map(|i| i.confidence)
            .fold(0.0f32, f32::max)
    };
    let small = conf_of(&[pk(2500.0, 6.0)]);
    let big = conf_of(&[pk(300.0, 12.0), pk(3000.0, -12.0)]);
    assert!(small > 0.0 && big > 0.0 && big < small, "{big} vs {small}");
}

/// M076: a kick mic peaking at -10.5 dBFS (average -32) was told "trim up 5 dB" (to -6 dBFS peaks) from one song;
/// trimming up stops at -12 dBFS peaks, so a source already peaking around -10 dBFS is left alone.
#[test]
fn no_trim_up_into_the_last_12_db() {
    let one = melodic("lead_vocal", 1.0);
    let g = 10f32.powf((-10.0 - one.gain.true_peak_dbtp) / 20.0);
    let y = melodic("lead_vocal", g);
    assert!((y.gain.true_peak_dbtp + 10.0).abs() < 0.5, "{:?}", y.gain);
    assert!(y.gain.recommended_trim_db > 3.0, "{:?}", y.gain);
    let r = run(
        &c_default(),
        None,
        &[chan(VOX, "Vox", "lead_vocal", CaptureTap::Input, y)],
        &SetupConfig::default(),
    );
    assert!(items_of(&r, AdviceKind::Trim).is_empty(), "{r:#?}");
}

/// M076 (real multitrack): the snare mic's pitch (139 Hz) sat on the rack tom's (136 Hz) while the same snare read
/// 181 Hz in the FOH mix: the tom rings in the snare mic. Such a snare reading is not compared; on its own it is.
#[test]
fn snare_pitch_on_a_toms_is_not_compared() {
    let drum = |spec: synth::DrumSpec, role: &str| {
        let x = synth::drum_track(&spec, FS, 6.0, 0.5, 2);
        capture(&[&x], FS, role, Some(120.0))
    };
    let t = targets(vec![(
        StemKind::Snare,
        stem(drum(synth::DrumSpec::snare(181.0), "snare")),
    )]);
    let snare = chan(
        SNARE,
        "Snare",
        "snare_top",
        CaptureTap::Processed,
        drum(synth::DrumSpec::snare(139.0), "snare_top"),
    );
    let tom = chan(
        6,
        "Tom 1",
        "tom_rack",
        CaptureTap::Processed,
        drum(synth::DrumSpec::tom(136.0), "tom_rack"),
    );
    let c = c_default();
    let alone = run(
        &c,
        Some(&t),
        std::slice::from_ref(&snare),
        &SetupConfig::default(),
    );
    assert!(
        alone
            .item("setup:input.5:drum.tuning")
            .is_some_and(|i| i.title.contains("tune up")),
        "{alone:#?}"
    );
    let both = run(&c, Some(&t), &[snare, tom], &SetupConfig::default());
    assert!(both.item("setup:input.5:drum.tuning").is_none());
    let ch = both.channels.iter().find(|c| c.name == "Snare").unwrap();
    assert!(
        ch.notes.iter().any(|n| n.contains("Tom 1")),
        "{:?}",
        ch.notes
    );
}

/// A reference toms stem measured as one drum (median pitch) with its clusters (M082).
fn toms_stem(median_hz: f32, clusters: &[(f32, usize, f32)]) -> StemSetup {
    let x = synth::drum_track(&synth::DrumSpec::tom(median_hz), FS, 6.0, 0.5, 3);
    let mut s = capture(&[&x], FS, "tom_rack", Some(120.0));
    let d = s.drum.as_mut().expect("drum");
    d.toms = clusters
        .iter()
        .map(|&(hz, n_hits, confidence)| mix_core::setup::TomSummary {
            fundamental_hz: hz,
            note: format!("{hz:.0}"),
            n_hits,
            spread_cents: 40.0,
            separation: 8.0,
            confidence,
        })
        .collect();
    stem(s)
}

fn tom_chan(n: u32, name: &str, role: &str, hz: f32) -> ChannelCapture {
    let x = synth::drum_track(&synth::DrumSpec::tom(hz), FS, 6.0, 0.5, n as u64);
    chan(
        n,
        name,
        role,
        CaptureTap::Processed,
        capture(&[&x], FS, role, Some(120.0)),
    )
}

/// The reference pitch quoted in a tom's tuning item (evidence "fundamental", reference side).
fn ref_pitch(r: &SetupReport, strip: &str) -> Option<f64> {
    r.item(&format!("setup:{strip}:drum.tuning"))?
        .evidence
        .iter()
        .find(|e| e.what == "fundamental")?
        .reference
}

/// M082: each tom channel is compared with its own cluster of the toms stem (lowest ↔ lowest), not the stem's
/// median; a snare-bleed cluster is not a tom; a kit with more toms than clusters leaves the extra one uncompared.
#[test]
fn each_tom_is_matched_to_its_cluster() {
    // the kit: floor 64 Hz, rack 103 Hz, rack 141 Hz; the reference: 70, 100, 152 and the snare's bleed at 181
    let snare = {
        let x = synth::drum_track(&synth::DrumSpec::snare(181.0), FS, 6.0, 0.5, 2);
        stem(capture(&[&x], FS, "snare", Some(120.0)))
    };
    let t = targets(vec![
        (
            StemKind::Toms,
            toms_stem(
                76.0,
                &[
                    (70.0, 170, 0.9),
                    (100.0, 12, 0.8),
                    (152.0, 8, 0.7),
                    (181.0, 60, 0.9),
                ],
            ),
        ),
        (StemKind::Snare, snare),
    ]);
    let kit = [
        tom_chan(6, "Tom 1", "tom_rack", 141.0),
        tom_chan(7, "Tom 2", "tom_rack", 103.0),
        tom_chan(8, "Tom 3", "tom_floor", 64.0),
    ];
    let r = run(&c_default(), Some(&t), &kit, &SetupConfig::default());
    let p = |n: u32| ref_pitch(&r, &format!("input.{n}"));
    assert!((p(6).unwrap() - 152.0).abs() < 0.5, "{r:#?}");
    // 103 vs 100 Hz is within a semitone: no item for Tom 2 (its own cluster; the median would have said ~76)
    assert!(p(7).is_none(), "{:?}", p(7));
    assert!((p(8).unwrap() - 70.0).abs() < 0.5, "{r:#?}");
    let tune = r.item("setup:input.8:drum.tuning").unwrap();
    assert!(tune.title.contains("tune up"), "{}", tune.title);
    assert!(tune.detail.contains("#1 of 3"), "{}", tune.detail);
    // confidence follows the cluster's: the weak 152 Hz cluster is trusted less than the 70 Hz one
    assert!(
        r.item("setup:input.6:drum.tuning").unwrap().confidence < tune.confidence,
        "{r:#?}"
    );

    // two clusters for three toms: the rack tom farthest from any cluster is left out, with a note
    let t2 = targets(vec![(
        StemKind::Toms,
        toms_stem(76.0, &[(70.0, 170, 0.9), (100.0, 12, 0.8)]),
    )]);
    let r2 = run(&c_default(), Some(&t2), &kit, &SetupConfig::default());
    let left_out: Vec<_> = r2
        .channels
        .iter()
        .filter(|c| c.notes.iter().any(|n| n.contains("resolves 2 toms")))
        .collect();
    assert_eq!(left_out.len(), 1, "{r2:#?}");
    assert_eq!(left_out[0].name, "Tom 1");
    assert!(r2.item("setup:input.6:drum.tuning").is_none());

    // no clusters (older summary / too few hits): the stem's median, as before
    let t3 = targets(vec![(StemKind::Toms, toms_stem(76.0, &[]))]);
    let r3 = run(&c_default(), Some(&t3), &kit[2..], &SetupConfig::default());
    assert!(
        ref_pitch(&r3, "input.8").is_some_and(|p| (p - 76.0).abs() < 3.0),
        "{r3:#?}"
    );
}

/// `"NAME: bell -12.0 dB at 3.9 kHz vs ..."` → the band (Q 1 for bells: the title carries none).
fn band_of_title(title: &str) -> Option<Band> {
    let rest = title.split_once(": ")?.1;
    let (shape, rest) = ["low shelf", "high shelf", "bell"]
        .iter()
        .find_map(|s| rest.strip_prefix(s).map(|r| (*s, r.trim_start())))?;
    let w: Vec<&str> = rest.split_whitespace().collect();
    let gain_db: f32 = w.first()?.parse().ok()?;
    let v: f32 = w.get(3)?.parse().ok()?;
    let freq = if w.get(4) == Some(&"kHz") {
        v * 1000.0
    } else {
        v
    };
    Some(match shape {
        "low shelf" => Band::LowShelf { freq, gain_db },
        "high shelf" => Band::HighShelf { freq, gain_db },
        _ => Band::Peak {
            freq,
            gain_db,
            q: 1.0,
        },
    })
}

/// M078 (real kick against a record's kick stem): 24 dB more below 31 Hz than the reference was answered "low
/// cut at 20 Hz" (0.6 × the reference's corner, clamped). The corner now follows the excess: it clears it up to
/// where it starts, inside the kick's 30-60 Hz range.
#[test]
fn kick_low_cut_follows_the_excess() {
    let k = kick(60.0);
    let mut refk = k.clone();
    add_curve(
        &mut refk,
        &[Band::LowCut {
            freq: 40.0,
            slope: 24,
        }],
    );
    let t = targets(vec![(StemKind::Kick, stem(refk))]);
    // yours: a sub / rumble shelf under the drum
    let mut y = k.clone();
    add_curve(
        &mut y,
        &[Band::LowShelf {
            freq: 32.0,
            gain_db: 20.0,
        }],
    );
    let r = run(
        &console(&Knobs::default()),
        Some(&t),
        &[chan(KICK, "Kick", "kick", CaptureTap::Processed, y)],
        &SetupConfig::default(),
    );
    let lc = items_of(&r, AdviceKind::LowCut);
    assert_eq!(lc.len(), 1, "{r:#?}");
    let f = f64_of(change(lc[0], "lowcut.freq"));
    assert!((30.0..=50.0).contains(&f), "{f}: {}", lc[0].title);
}

/// M078: the corner from the excess's shape, directly: a kick with +24 dB below ~31 Hz (the M076 fixture) cuts at
/// 30-40 Hz; a vocal whose excess starts under the reference's 140 Hz corner cuts below it, in 80-150 Hz; the
/// instrument range keeps a thin reference vocal (content from 400 Hz) from asking for a 300 Hz cut.
#[test]
fn low_cut_corner_from_the_excess_slope() {
    use super::channel::{low_cut_corner, low_cut_range};
    let c = ltas_centres();
    // band power (dB) → LTAS density
    let ltas = |bp: &dyn Fn(f32) -> f32| -> Vec<f32> {
        c.iter().map(|&f| bp(f) - 10.0 * f.log10()).collect()
    };
    let hp = |fc: f32| {
        move |f: f32| {
            Band::LowCut {
                freq: fc,
                slope: 24,
            }
            .mag_db(FS, f)
        }
    };
    let body = |f: f32| -6.0 * (f / 300.0).log2().abs();
    // kick: reference content from ~35 Hz; yours 24 dB up below 31 Hz, falling steeply to 0 at 35 Hz
    let refk = ltas(&|f| body(f / 0.2) + hp(35.0)(f));
    let yk = ltas(&|f| {
        let ex = if f < 31.0 {
            24.0
        } else {
            (24.0 - 60.0 * (f / 31.0).log2()).max(0.0)
        };
        body(f / 0.2) + hp(35.0)(f) + ex
    });
    let kick = low_cut_corner(&refk, &yk, 31.0, 24).clamp(30.0, 60.0);
    assert!((30.0..=40.0).contains(&kick), "{kick}");
    assert_eq!(low_cut_range("kick"), (30.0, 60.0));
    // vocal: reference from 140 Hz; yours 20 dB more below 120 Hz
    let refv = ltas(&|f| body(f) + hp(140.0)(f));
    let yv = ltas(&|f| body(f) + hp(140.0)(f).max(-6.0 * (120.0 / f).log2().max(0.0) - 0.0));
    let (lo, hi) = low_cut_range("lead_vocal");
    let v = low_cut_corner(&refv, &yv, 140.0, 24).clamp(lo, hi);
    assert!((80.0..=150.0).contains(&v), "{v}");
    // thin reference vocal: the range caps the corner
    let thin = ltas(&|f| body(f * 0.6) + hp(400.0)(f));
    let yt = ltas(&|f| body(f * 0.6) - 3.0 * (400.0 / f).log2().max(0.0));
    let v = low_cut_corner(&thin, &yt, 400.0, 24).clamp(lo, hi);
    assert!(v <= 200.0, "{v}");
}

/// M078 (raw vocal mics against produced vocals): the fit paired −12 dB shelves with +6 dB bells near 1 kHz and
/// cut −12 dB at 3-4 kHz on every voice. The EQ items of a vocal never cancel each other, and their number and
/// depth follow the trust in the match.
#[test]
fn vocal_eq_items_do_not_fight_each_other() {
    use super::channel::{eq_max_bands, eq_max_cut_db};
    let base = melodic("lead_vocal", 0.3);
    let t = targets(vec![(StemKind::LeadVocal, stem(base.clone()))]);
    // yours = reference − (−12 dB low shelf at 1 kHz + 6 dB bell at 1 kHz − 8 dB bell at 3.5 kHz)
    let mut y = base.clone();
    add_curve(
        &mut y,
        &[
            Band::LowShelf {
                freq: 1000.0,
                gain_db: 12.0,
            },
            Band::Peak {
                freq: 1000.0,
                gain_db: -6.0,
                q: 1.0,
            },
            Band::Peak {
                freq: 3500.0,
                gain_db: 8.0,
                q: 1.5,
            },
        ],
    );
    let r = run(
        &console(&Knobs::default()),
        Some(&t),
        &[chan(VOX, "Vox", "lead_vocal", CaptureTap::Processed, y)],
        &SetupConfig::default(),
    );
    let eq = items_of(&r, AdviceKind::Eq);
    assert!(!eq.is_empty() && eq.len() <= 3, "{r:#?}");
    let bands: Vec<Band> = eq.iter().filter_map(|i| band_of_title(&i.title)).collect();
    assert_eq!(bands.len(), eq.len());
    for i in 0..bands.len() {
        assert!(band_gain_of(&bands[i]) >= -12.0 - 1e-3, "{bands:?}");
        for j in i + 1..bands.len() {
            let o = mix_setup::eqfit::opposing_overlap_db(&bands[i], &bands[j], FS);
            assert!(o <= 2.0, "{o}: {bands:?}");
        }
    }
    // trust → budget
    assert_eq!(eq_max_bands(0.0), 1);
    assert_eq!(eq_max_bands(0.5), 2);
    assert_eq!(eq_max_bands(1.0), 3);
    assert_eq!(eq_max_cut_db(0.0), 6.0);
    assert_eq!(eq_max_cut_db(1.0), 12.0);
}

fn band_gain_of(b: &Band) -> f32 {
    match *b {
        Band::LowCut { .. } => 0.0,
        Band::LowShelf { gain_db, .. }
        | Band::HighShelf { gain_db, .. }
        | Band::Peak { gain_db, .. } => gain_db,
    }
}

fn stem_profile(level_p50: f32) -> mix_core::StemProfile {
    let s = |v: f32| mix_core::features::Stat {
        p10: v - 6.0,
        p50: v,
        p90: v + 4.0,
    };
    mix_core::StemProfile {
        level_rel_mix_db: s(level_p50),
        erb_rel_db: vec![s(-20.0); 40],
        crest_db: [s(12.0); 6],
        width_db: s(-20.0),
        onset_rate_hz: s(2.0),
    }
}

#[test]
fn role_confidence_gates_part_specific_advice() {
    // M079: a lead/backing guess is compared with the whole vocals stem (with a note), a confident or user-set
    // role with its own stem, and another guessed role at lower confidence
    let refv = melodic("lead_vocal", 0.3);
    let mut t = targets(vec![
        (StemKind::LeadVocal, stem(refv.clone())),
        (StemKind::BackingVocal, stem(refv.clone())),
        (StemKind::Vocals, stem(refv.clone())),
        (StemKind::Kick, stem(kick(52.0))),
    ]);
    let c = c_default();
    let vox = |conf: Option<f32>, overridden: bool| {
        let mut ch = chan(
            VOX,
            "VOX 2",
            "lead_vocal",
            CaptureTap::Processed,
            melodic("lead_vocal", 0.3),
        );
        ch.role_confidence = conf;
        ch.role_overridden = overridden;
        ch.role_notes =
            vec!["lead or backing unclear: 3 vocal channels sing a similar share".into()];
        ch
    };
    let stem_of = |r: &SetupReport| r.channels[0].stem.clone().unwrap();
    let r = run(
        &c,
        Some(&t),
        &[vox(Some(0.4), false)],
        &SetupConfig::default(),
    );
    let m = stem_of(&r);
    assert_eq!(m.stem, StemKind::Vocals);
    assert!(!m.fine);
    let notes = &r.channels[0].notes;
    assert!(notes[0].contains("3 vocal channels"), "{notes:?}");
    assert!(notes
        .iter()
        .any(|n| n.contains("compared with the whole vocals stem")));
    assert_eq!(r.channels[0].source.as_deref(), Some("lead_vocal"));
    for (conf, ov) in [(Some(0.7), false), (None, false), (Some(0.4), true)] {
        let r = run(&c, Some(&t), &[vox(conf, ov)], &SetupConfig::default());
        assert_eq!(stem_of(&r).stem, StemKind::LeadVocal, "{conf:?} {ov}");
    }
    // a guessed kick: its own stem, confidence scaled, said so
    let mut k = chan(KICK, "28", "kick", CaptureTap::Processed, kick(61.0));
    let sure = run(&c, Some(&t), &[k.clone()], &SetupConfig::default());
    k.role_confidence = Some(0.3);
    let guess = run(&c, Some(&t), &[k], &SetupConfig::default());
    assert_eq!(stem_of(&guess).stem, StemKind::Kick);
    assert!((stem_of(&guess).factor - 0.6).abs() < 1e-4);
    assert!(guess.channels[0]
        .notes
        .iter()
        .any(|n| n.contains("is a guess")));
    let tune = |r: &SetupReport| items_of(r, AdviceKind::DrumTuning)[0].confidence;
    assert!(
        tune(&guess) < tune(&sure) * 0.7,
        "{} vs {}",
        tune(&guess),
        tune(&sure)
    );

    // the reference's split inverted (backing 16 dB over lead, M076 FOH Holy): even a confident lead is compared
    // with the whole vocals stem, and the report says why
    t.fine.insert(StemKind::LeadVocal, stem_profile(-21.1));
    t.fine.insert(StemKind::BackingVocal, stem_profile(-5.2));
    let r = run(
        &c,
        Some(&t),
        &[vox(Some(0.8), false)],
        &SetupConfig::default(),
    );
    assert_eq!(stem_of(&r).stem, StemKind::Vocals);
    assert!(
        r.notes.iter().any(|n| n.contains("looks inverted")),
        "{:?}",
        r.notes
    );
    assert!(r.channels[0]
        .notes
        .iter()
        .any(|n| n.contains("looks inverted")));
    // a plausible split (lead over backing, the records) is used as is
    t.fine.insert(StemKind::LeadVocal, stem_profile(-7.7));
    t.fine.insert(StemKind::BackingVocal, stem_profile(-11.5));
    let r = run(
        &c,
        Some(&t),
        &[vox(Some(0.8), false)],
        &SetupConfig::default(),
    );
    assert_eq!(stem_of(&r).stem, StemKind::LeadVocal);
    assert!(!r.notes.iter().any(|n| n.contains("inverted")));
}

// ------------------------------------------------------------------------------------------- show (M081)

fn show(c: &Console, songs: &[(&str, Option<&StemTargets>, Vec<ChannelCapture>)]) -> ShowReport {
    let s: Vec<ShowSong<'_>> = songs
        .iter()
        .map(|(l, t, ch)| ShowSong {
            label: l,
            reference: *t,
            channels: ch,
        })
        .collect();
    show_report(
        &ShowInput {
            songs: &s,
            state: &c.state,
            remit: c.remit(),
        },
        KnowledgeBase::embedded(),
        &SetupConfig::default(),
    )
}

fn spread<'a>(r: &'a ShowReport, aspect: &str) -> &'a AspectSpread {
    r.spreads
        .iter()
        .find(|s| s.aspect == aspect)
        .unwrap_or_else(|| panic!("no spread for {aspect}: {:#?}", r.spreads))
}

/// A kick reference ringing `ring` ms, and your kick ringing `yours` ms.
fn ring_pair(ring: f32, yours: f32) -> (StemTargets, ChannelCapture) {
    let mut r0 = kick(52.0);
    r0.drum.as_mut().unwrap().ring_t60_ms = ring;
    let mut y = r0.clone();
    y.drum.as_mut().unwrap().ring_t60_ms = yours;
    (
        targets(vec![(StemKind::Kick, stem(r0))]),
        chan(KICK, "Kick", "kick", CaptureTap::Processed, y),
    )
}

#[test]
fn show_damping_from_the_median_only_when_the_songs_agree() {
    let c = console(&Knobs::default());
    // M076 toms: every reference rings shorter (431 / 838 ms vs your 2.3 / 2.0 s): one "more damping" for the show
    let (ta, ca) = ring_pair(431.0, 2300.0);
    let (tb, cb) = ring_pair(838.0, 2032.0);
    let r = show(
        &c,
        &[("A", Some(&ta), vec![ca]), ("B", Some(&tb), vec![cb])],
    );
    let d = items_of(&r.report, AdviceKind::DrumDamping);
    assert_eq!(d.len(), 1, "{:#?}", r.report);
    assert!(d[0].title.contains("more damping"), "{}", d[0].title);
    assert!(d[0].detail.contains("median of 2 songs"), "{}", d[0].detail);
    let sp = spread(&r, "drum.damping");
    assert_eq!(sp.verdict, Verdict::Advised);
    assert_eq!(
        sp.songs.iter().map(|v| v.direction).collect::<Vec<_>>(),
        [-1, -1]
    );
    assert!((sp.reference_median.unwrap() - 634.5).abs() < 1e-3);
    // M076 snare: I Know's record rings 866 ms (2.7× yours: "less damping"), Holy's 420 ms (1.3×): the songs agree
    // on the way but the show's median (643 vs 330 ms) is within 2×: no advice, where song A alone said "less"
    let (ta, ca) = ring_pair(866.0, 325.0);
    let (tb, cb) = ring_pair(420.0, 335.0);
    let r = show(
        &c,
        &[("A", Some(&ta), vec![ca]), ("B", Some(&tb), vec![cb])],
    );
    assert_eq!(
        items_of(&r.songs[0].report, AdviceKind::DrumDamping).len(),
        1
    );
    assert!(items_of(&r.report, AdviceKind::DrumDamping).is_empty());
    assert_eq!(spread(&r, "drum.damping").verdict, Verdict::Within);
    // opposite directions: never averaged into advice, a note names the spread
    let (ta, ca) = ring_pair(200.0, 600.0);
    let (tb, cb) = ring_pair(1800.0, 600.0);
    let r = show(
        &c,
        &[("A", Some(&ta), vec![ca]), ("B", Some(&tb), vec![cb])],
    );
    assert!(items_of(&r.report, AdviceKind::DrumDamping).is_empty());
    assert_eq!(spread(&r, "drum.damping").verdict, Verdict::Inconsistent);
    let ch = &r.report.channels[0];
    assert!(
        ch.notes.iter().any(|n| n.contains("damping not advised")
            && n.contains("200 ms (A)")
            && n.contains("1800 ms (B)")),
        "{:?}",
        ch.notes
    );
}

#[test]
fn show_tuning_from_the_median_pitch() {
    let c = console(&Knobs::default());
    let t = |f0: f32| targets(vec![(StemKind::Kick, stem(kick(f0)))]);
    let (ta, tb, tc) = (t(47.0), t(50.0), t(62.0));
    let y = || {
        vec![chan(
            KICK,
            "Kick",
            "kick",
            CaptureTap::Processed,
            kick(62.0),
        )]
    };
    let r = show(
        &c,
        &[
            ("A", Some(&ta), y()),
            ("B", Some(&tb), y()),
            ("C", Some(&tc), y()),
        ],
    );
    let tu = items_of(&r.report, AdviceKind::DrumTuning);
    assert_eq!(tu.len(), 1, "{:#?}", r.spreads);
    assert!(tu[0].title.contains("tune down"), "{}", tu[0].title);
    let sp = spread(&r, "drum.tuning");
    // the median reference is B's
    assert!((sp.reference_median.unwrap() - 50.0).abs() < 1.5, "{sp:?}");
    // two of three songs point down, one matches: confidence × 2/3 of the median song's
    let one = items_of(&r.songs[1].report, AdviceKind::DrumTuning)[0].confidence;
    assert!(
        tu[0].confidence <= one * 0.67 + 1e-3,
        "{} vs {one}",
        tu[0].confidence
    );
}

#[test]
fn show_trim_from_the_loudest_song() {
    let c = console(&Knobs::default());
    let v = |gain: f32| {
        vec![chan(
            VOX,
            "Vox",
            "lead_vocal",
            CaptureTap::Input,
            melodic("lead_vocal", gain),
        )]
    };
    // quiet song says "trim up", the loud one "trim down": the show stages for the loud one
    let r = show(&c, &[("quiet", None, v(0.05)), ("loud", None, v(4.0))]);
    assert!(items_of(&r.songs[0].report, AdviceKind::Trim)[0]
        .title
        .contains("trim up"));
    let tr = items_of(&r.report, AdviceKind::Trim);
    assert_eq!(tr.len(), 1, "{:#?}", r.report);
    assert!(
        tr[0].title.contains("trim down") && tr[0].title.contains("loudest in loud"),
        "{}",
        tr[0].title
    );
    let sp = spread(&r, "trim");
    assert_eq!(
        sp.songs.iter().map(|s| s.direction).collect::<Vec<_>>(),
        [1, -1]
    );
    assert_eq!(sp.verdict, Verdict::Advised);
    // quiet song + nominal song: nothing (the per-song "trim up" was the quiet song's level)
    let r = show(&c, &[("quiet", None, v(0.05)), ("nominal", None, v(0.9))]);
    assert!(
        items_of(&r.report, AdviceKind::Trim).is_empty(),
        "{:#?}",
        r.report
    );
    assert_eq!(spread(&r, "trim").verdict, Verdict::Within);
    // idle in one song: staged from the other, no idle item
    let r = show(&c, &[("idle", None, v(0.0005)), ("nominal", None, v(0.9))]);
    assert!(
        items_of(&r.report, AdviceKind::Trim).is_empty(),
        "{:#?}",
        r.report
    );
    let ch = &r.report.channels[0];
    assert!(
        ch.notes.iter().any(|n| n.contains("idle in idle")),
        "{:?}",
        ch.notes
    );
    // idle everywhere: the idle item
    let r = show(&c, &[("a", None, v(0.0005)), ("b", None, v(0.0004))]);
    let tr = items_of(&r.report, AdviceKind::Trim);
    assert!(
        tr.len() == 1 && tr[0].title.contains("barely any signal"),
        "{tr:#?}"
    );
}

#[test]
fn show_items_need_half_of_the_songs_and_no_opposition() {
    let base = melodic("lead_vocal", 0.3);
    let mut refv = base.clone();
    add_curve(
        &mut refv,
        &[Band::LowCut {
            freq: 150.0,
            slope: 24,
        }],
    );
    let t = targets(vec![(StemKind::LeadVocal, stem(refv))]);
    let mut rumble = base.clone();
    add_curve(
        &mut rumble,
        &[Band::LowShelf {
            freq: 120.0,
            gain_db: 18.0,
        }],
    );
    let c = console(&Knobs::default());
    let v = |s: &SetupSummary| {
        vec![chan(
            VOX,
            "Vox",
            "lead_vocal",
            CaptureTap::Processed,
            s.clone(),
        )]
    };
    // rumble in two of three songs: advised at 2/3 of its confidence
    let r = show(
        &c,
        &[
            ("A", Some(&t), v(&rumble)),
            ("B", Some(&t), v(&rumble)),
            ("C", Some(&t), v(&refv_of(&t))),
        ],
    );
    let lc = items_of(&r.report, AdviceKind::LowCut);
    assert_eq!(lc.len(), 1, "{:#?}", r.spreads);
    let one = items_of(&r.songs[0].report, AdviceKind::LowCut)[0].confidence;
    assert!((lc[0].confidence - one * 2.0 / 3.0).abs() < 1e-3);
    assert!(
        lc[0].detail.contains("2 of 3 songs (A, B)"),
        "{}",
        lc[0].detail
    );
    assert_eq!(lc[0].id, "setup:input.2:lowcut");
    // in one of three: a note, no item
    let r = show(
        &c,
        &[
            ("A", Some(&t), v(&rumble)),
            ("B", Some(&t), v(&refv_of(&t))),
            ("C", Some(&t), v(&refv_of(&t))),
        ],
    );
    assert!(items_of(&r.report, AdviceKind::LowCut).is_empty());
    assert_eq!(spread(&r, "lowcut").verdict, Verdict::Minority);
    assert!(r.report.channels[0]
        .notes
        .iter()
        .any(|n| n.contains("lowcut: only in A")));
}

fn refv_of(t: &StemTargets) -> SetupSummary {
    t.setup[&StemKind::LeadVocal].summary.clone()
}

#[test]
fn show_drive_disagreement_is_a_note() {
    let base = melodic("electric_guitar", 0.3);
    let t = |class: &str, score: f32| {
        targets(vec![(
            StemKind::Guitar,
            stem(with_drive(base.clone(), class, score)),
        )])
    };
    let (ta, tb) = (t("clean", 0.05), t("high_gain", 0.9));
    let y = || {
        vec![chan(
            GTR,
            "Gtr",
            "electric_guitar",
            CaptureTap::Processed,
            with_drive(base.clone(), "crunch", 0.5),
        )]
    };
    let c = console(&Knobs::default());
    let r = show(&c, &[("A", Some(&ta), y()), ("B", Some(&tb), y())]);
    assert_eq!(items_of(&r.songs[0].report, AdviceKind::Drive).len(), 1);
    assert_eq!(items_of(&r.songs[1].report, AdviceKind::Drive).len(), 1);
    assert!(items_of(&r.report, AdviceKind::Drive).is_empty());
    assert_eq!(spread(&r, "drive").verdict, Verdict::Inconsistent);
    assert!(r.report.channels[0]
        .notes
        .iter()
        .any(|n| n.contains("drive not advised")));
    // both references cleaner: one "less amp gain" from the median
    let (ta, tb) = (t("clean", 0.05), t("clean", 0.15));
    let r = show(&c, &[("A", Some(&ta), y()), ("B", Some(&tb), y())]);
    let d = items_of(&r.report, AdviceKind::Drive);
    assert!(
        d.len() == 1 && d[0].title.contains("less amp gain"),
        "{d:#?}"
    );
    // a reference read from the crest alone (chords) is not compared: no drive spread for that song
    let mut chords = with_drive(base.clone(), "high_gain", 0.9);
    chords.drive.as_mut().unwrap().line = false;
    let tc = targets(vec![(StemKind::Guitar, stem(chords))]);
    let r = show(&c, &[("A", Some(&ta), y()), ("B", Some(&tc), y())]);
    assert_eq!(spread(&r, "drive").songs.len(), 1);
    assert_eq!(spread(&r, "drive").verdict, Verdict::Advised);
}

#[test]
fn a_show_of_one_song_is_that_song() {
    let c = console(&Knobs::default());
    let (t, ch) = ring_pair(200.0, 600.0);
    let mut y = melodic("lead_vocal", 0.05);
    add_curve(
        &mut y,
        &[Band::LowShelf {
            freq: 120.0,
            gain_db: 18.0,
        }],
    );
    let chans = vec![ch, chan(VOX, "Vox", "lead_vocal", CaptureTap::Input, y)];
    let r = show(&c, &[("only", Some(&t), chans.clone())]);
    let song = run(&c, Some(&t), &chans, &SetupConfig::default());
    let ids = |r: &SetupReport| {
        r.items()
            .map(|i| (i.id.clone(), i.kind))
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&r.report), ids(&song));
    for (a, b) in r.report.items().zip(song.items()) {
        assert!((a.confidence - b.confidence).abs() < 1e-5, "{a:#?} {b:#?}");
    }
}

/// M081: a drive reading from the crest alone (a stem of strummed / layered parts) is not compared.
#[test]
fn drive_from_the_crest_alone_is_not_compared() {
    let base = melodic("electric_guitar", 0.3);
    let mut r = with_drive(base.clone(), "clean", 0.05);
    r.drive.as_mut().unwrap().line = false;
    let t = targets(vec![(StemKind::Guitar, stem(r))]);
    let rep = run(
        &console(&Knobs::default()),
        Some(&t),
        &[chan(
            GTR,
            "Gtr",
            "electric_guitar",
            CaptureTap::Processed,
            with_drive(base, "crunch", 0.6),
        )],
        &SetupConfig::default(),
    );
    assert!(items_of(&rep, AdviceKind::Drive).is_empty());
    assert!(rep.channels[0]
        .notes
        .iter()
        .any(|n| n.contains("drive not compared") && n.contains("reference's reading")));
}

/// M081 × M082: in a show each song matches its own tom cluster; the show's tuning is the median of the matched
/// pitches (not of the stems' medians), with the clusters' trust.
#[test]
fn show_tom_tuning_from_each_songs_matched_cluster() {
    let kit = || {
        vec![
            tom_chan(6, "Tom 1", "tom_rack", 141.0),
            tom_chan(8, "Tom 3", "tom_floor", 64.0),
        ]
    };
    // both references: the floor tom's cluster ~71 Hz (stem medians 90 / 110 Hz: the median would say "tune up a lot")
    let ta = targets(vec![(
        StemKind::Toms,
        toms_stem(90.0, &[(70.0, 170, 0.9), (150.0, 12, 0.8)]),
    )]);
    let tb = targets(vec![(
        StemKind::Toms,
        toms_stem(110.0, &[(72.0, 150, 0.9), (154.0, 10, 0.7)]),
    )]);
    let c = c_default();
    let r = show(&c, &[("A", Some(&ta), kit()), ("B", Some(&tb), kit())]);
    let sp = r
        .spreads
        .iter()
        .find(|s| s.strip.to_string() == "input.8" && s.aspect == "drum.tuning")
        .expect("floor tom tuning spread");
    let refs: Vec<f64> = sp.songs.iter().filter_map(|v| v.reference).collect();
    assert!(refs.iter().all(|f| (68.0..74.0).contains(f)), "{refs:?}");
    let it = r
        .report
        .item("setup:input.8:drum.tuning")
        .expect("floor tom tuning");
    assert!(it.title.contains("tune up"), "{}", it.title);
    let p = ref_pitch(&r.report, "input.8").unwrap();
    assert!((p - 71.0).abs() < 1.5, "{p}");
    assert!(it.detail.contains("matched"), "{}", it.detail);
}

/// M083 (Show / Holy: vocal low cuts pinned at the 200 Hz cap, snare at 120 Hz): the separated reference vocal has
/// nothing below 250-315 Hz, so the cut asked for the instrument's cap whatever the channel held. For a separated
/// reference the cut stays within a margin above the channel's own low corner; other roles are unchanged.
#[test]
fn low_cut_never_above_the_channels_own_low_corner() {
    use super::channel::{low_band_trust, low_corner, LOW_CUT_MARGIN};
    let hp = |fc: f32| Band::LowCut {
        freq: fc,
        slope: 24,
    };
    // a vocal channel whose content starts around 100 Hz, a
    // reference with nothing under 315 Hz
    let low: Vec<f32> = synth::riff(&[110.0, 123.5, 146.8, 130.8], FS, 6.0, 0.5, 1.5, 4)
        .into_iter()
        .map(|v| v * 0.3)
        .collect();
    let yours = capture(&[&low], FS, "lead_vocal", Some(120.0));
    let own = low_corner(&yours.tone.ltas_db).expect("own corner");
    let mut refv = melodic("lead_vocal", 0.3);
    add_curve(&mut refv, &[hp(315.0)]);
    let cut_of = |role: &str, stem_kind: StemKind| {
        let t = targets(vec![(stem_kind, stem(refv.clone()))]);
        let r = run(
            &console(&Knobs::default()),
            Some(&t),
            &[chan(VOX, "Vox", role, CaptureTap::Processed, yours.clone())],
            &SetupConfig::default(),
        );
        items_of(&r, AdviceKind::LowCut)
            .first()
            .map(|i| (f64_of(change(i, "lowcut.freq")), i.confidence))
    };
    let (f, c_voc) = cut_of("lead_vocal", StemKind::LeadVocal).expect("a vocal low cut");
    assert!(
        f <= (own * LOW_CUT_MARGIN) as f64 + 1.0,
        "cut {f} Hz, own corner {own} Hz"
    );
    assert!(f < 200.0, "{f}");
    // a role whose reference low end is trusted keeps the old answer, up to the range cap
    assert_eq!(low_band_trust("electric_guitar"), 1.0);
    assert!(low_band_trust("lead_vocal") < 1.0 && low_band_trust("snare_top") < 1.0);
    let (g, c_gtr) = cut_of("electric_guitar", StemKind::Guitar).expect("a guitar low cut");
    assert!(g > f, "guitar {g} Hz vs vocal {f} Hz");
    assert!(c_voc < c_gtr, "{c_voc} vs {c_gtr}");
}

/// M084 (show: VOX 3 got a 200 Hz cut although its own corner in one song is 99 Hz): the show's low cut is the
/// lowest of the songs' cuts, so it never takes more off than any song's own ceiling allows (the median song's item
/// is ranked by excess, not by the cut).
#[test]
fn show_low_cut_stays_under_every_songs_ceiling() {
    use super::channel::{low_corner, LOW_CUT_MARGIN};
    let hp = |fc: f32| Band::LowCut {
        freq: fc,
        slope: 24,
    };
    // song B's record has even less low end: its gap (reference corner − yours) is the larger one
    let rec = |fc: f32| {
        let mut refv = melodic("lead_vocal", 0.3);
        add_curve(&mut refv, &[hp(fc)]);
        targets(vec![(StemKind::LeadVocal, stem(refv))])
    };
    let (ta, tb) = (rec(250.0), rec(700.0));
    let song = |notes: &[f32]| {
        let x: Vec<f32> = synth::riff(notes, FS, 6.0, 0.5, 1.5, 4)
            .into_iter()
            .map(|v| v * 0.3)
            .collect();
        vec![chan(
            VOX,
            "Vox",
            "lead_vocal",
            CaptureTap::Processed,
            capture(&[&x], FS, "lead_vocal", Some(120.0)),
        )]
    };
    let low = song(&[110.0, 123.5, 146.8, 130.8]);
    let high = song(&[185.0, 207.7, 233.1, 220.0]);
    let corner =
        |ch: &Vec<ChannelCapture>| low_corner(&ch[0].summary.tone.ltas_db).expect("corner");
    assert!(
        corner(&high) > corner(&low) * 1.5,
        "fixture: the songs' own corners differ"
    );
    let c = console(&Knobs::default());
    let r = show(
        &c,
        &[
            ("A", Some(&ta), low.clone()),
            ("B", Some(&tb), high.clone()),
        ],
    );
    let cut = |r: &SetupReport| {
        items_of(r, AdviceKind::LowCut)
            .first()
            .map(|i| f64_of(change(i, "lowcut.freq")))
    };
    let a = cut(&r.songs[0].report).expect("song A cut");
    let b = cut(&r.songs[1].report).expect("song B cut");
    assert!(a < b, "fixture: A's cut {a} Hz, B's {b} Hz");
    let s = cut(&r.report).unwrap_or_else(|| {
        panic!(
            "a show cut: {:#?} {:?}",
            r.spreads, r.report.channels[0].notes
        )
    });
    assert!(
        s <= (corner(&low) * LOW_CUT_MARGIN) as f64 + 1.0,
        "show cut {s} Hz, A's own corner {} Hz, per song {a} / {b}",
        corner(&low)
    );
}

/// M083: a keys channel whose rest-of-the-band reference stem is unreliable (FOH I Know: 0.17) is compared with
/// the piano stem instead; with both fine, the other/rest stem stays; with neither there is no comparison.
#[test]
fn keys_fall_back_to_the_piano_stem() {
    let cfg = SetupConfig::default();
    let mut t = targets(vec![
        (StemKind::OtherRest, stem(melodic("keys_synth", 0.3))),
        (StemKind::Piano, stem(melodic("piano", 0.3))),
    ]);
    let mut notes = Vec::new();
    let (m, _, _) = match_stem("keys_synth", &t, &cfg, &mut notes).expect("rest");
    assert_eq!(m.stem, StemKind::OtherRest);
    assert!(notes.is_empty());
    t.quality.get_mut(&StemKind::OtherRest).unwrap().confidence = 0.17;
    let (m, _, _) = match_stem("keys_synth", &t, &cfg, &mut notes).expect("piano");
    assert_eq!(m.stem, StemKind::Piano);
    assert!(m.factor < 1.0);
    assert!(notes.iter().any(|n| n.contains("piano stem")), "{notes:?}");
    t.quality.get_mut(&StemKind::Piano).unwrap().confidence = 0.1;
    let mut notes = Vec::new();
    assert!(match_stem("keys_synth", &t, &cfg, &mut notes).is_none());
    // no other/rest stem at all
    let t2 = targets(vec![(StemKind::Piano, stem(melodic("piano", 0.3)))]);
    let (m, _, _) = match_stem("keys", &t2, &cfg, &mut Vec::new()).expect("piano");
    assert_eq!(m.stem, StemKind::Piano);
    // a guitar is not given the piano stem
    assert!(match_stem("electric_guitar", &t2, &cfg, &mut Vec::new()).is_none());
}

/// M083 (Holy Forever, real kit): the floor tom went to a 10-hit 61 Hz cluster rather than the 111-hit 76 Hz one.
/// The clusters' hit shares weigh the assignment.
#[test]
fn floor_tom_takes_the_dominant_cluster() {
    // the kit's floor tom reads 66 Hz: nearer 61 Hz (1.3 st) than 76 Hz (2.4 st)
    let t = targets(vec![(
        StemKind::Toms,
        toms_stem(
            80.0,
            &[
                (61.0, 10, 0.6),
                (76.0, 111, 0.9),
                (104.0, 40, 0.8),
                (140.0, 30, 0.8),
            ],
        ),
    )]);
    let kit = [
        tom_chan(6, "Tom 1", "tom_rack", 140.0),
        tom_chan(7, "Tom 2", "tom_rack", 104.0),
        tom_chan(8, "Tom 3", "tom_floor", 66.0),
    ];
    let r = run(&c_default(), Some(&t), &kit, &SetupConfig::default());
    let p = ref_pitch(&r, "input.8").expect("floor tom compared");
    assert!((p - 76.0).abs() < 0.5, "{p}: {r:#?}");
}
