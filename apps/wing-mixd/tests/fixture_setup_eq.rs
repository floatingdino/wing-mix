//! Real-fixture regression for the setup EQ fit and low cut (M078), without separating anything: the report is
//! rebuilt from saved measurements of the show's multitrack (`setup-report --measurements`) and the reference's
//! cached profile (the stem summaries `setup-report` caches under `--cache-dir`), both local and git-ignored
//! (they are derived from copyrighted recordings; only the numbers this test prints go into the docs).
//!
//! Data: a directory with `<run>.meas.json` + `<run>.profile.json` per run, from `$WINGMIX_SETUP_RUNS` or
//! `<fixtures>/setup-runs` (`mix_fixtures::locate`). Skips when absent. Runs: `ref-iknow`, `ref-show`, `ref-holy`
//! (the three records) and `foh-*` (the FOH recording of the same section as the reference) when present.
//!
//! Checks (M078 acceptance): no opposing shelf + bell pair on any vocal channel (an EQ that cancels itself), and on
//! the records a kick low cut, when advised, at ≥ 30 Hz.

use std::collections::BTreeMap;
use std::path::PathBuf;

use mix_engine::setup::{AdviceKind, ChannelCapture, SetupConfig, SetupReport};
use mix_knowledge::KnowledgeBase;
use mix_setup::eqfit::{opposing_overlap_db, Band};
use mix_sim::{SimConfig, SimSurface};

const RUNS: [&str; 6] = [
    "ref-iknow",
    "ref-show",
    "ref-holy",
    "foh-iknow",
    "foh-show",
    "foh-holy",
];

fn data_dir() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("WINGMIX_SETUP_RUNS") {
        return Some(PathBuf::from(p)).filter(|p| p.is_dir());
    }
    mix_fixtures::locate()
        .map(|f| f.join("setup-runs"))
        .filter(|p| p.is_dir())
}

fn run(dir: &std::path::Path, tag: &str) -> Option<(Vec<ChannelCapture>, SetupReport)> {
    let meas = std::fs::read_to_string(dir.join(format!("{tag}.meas.json"))).ok()?;
    let prof = std::fs::read_to_string(dir.join(format!("{tag}.profile.json"))).ok()?;
    let chans: Vec<ChannelCapture> = serde_json::from_str(&meas).expect("measurements");
    let stems = mix_reference::profile_from_json(&prof)
        .expect("profile")
        .stems;
    let n = chans
        .iter()
        .filter_map(|c| c.strip.index())
        .max()
        .unwrap_or(1);
    let sim = SimSurface::new(SimConfig {
        channels: n as u8,
        ..SimConfig::default()
    })
    .expect("sim");
    for c in &chans {
        sim.set_wing(
            &format!("ch/{}/name", c.strip.index().unwrap_or(1)),
            &c.name,
        )
        .expect("name");
    }
    let policy = wing_mixd::daemon::default_policy_for("sim").expect("policy");
    let rep = wing_mixd::setup::assemble(
        KnowledgeBase::embedded(),
        stems.as_ref(),
        &chans,
        &sim,
        &policy,
        &BTreeMap::new(),
        &SetupConfig::default(),
    )
    .expect("report");
    Some((chans, rep))
}

/// The EQ bands of a channel's items, rebuilt from their parameter changes' titles (shape, gain, frequency).
fn bands_of(rep: &SetupReport, strip: &mix_core::ids::StripId) -> Vec<(Band, String)> {
    rep.items()
        .filter(|i| &i.strip == strip && i.kind == AdviceKind::Eq)
        .filter_map(|i| parse_band(&i.title).map(|b| (b, i.title.clone())))
        .collect()
}

/// `"NAME: bell -12.0 dB at 3.9 kHz vs ..."` → the band (bells at Q 1.4 when the title carries no Q).
fn parse_band(title: &str) -> Option<Band> {
    let rest = title.split_once(": ")?.1;
    let (shape, rest) = ["low shelf", "high shelf", "bell"]
        .iter()
        .find_map(|s| rest.strip_prefix(s).map(|r| (*s, r.trim_start())))?;
    let mut w = rest.split_whitespace();
    let gain: f32 = w.next()?.parse().ok()?;
    w.next(); // dB
    w.next(); // at
    let v: f32 = w.next()?.parse().ok()?;
    let freq = match w.next()? {
        "kHz" => v * 1000.0,
        _ => v,
    };
    Some(match shape {
        "low shelf" => Band::LowShelf {
            freq,
            gain_db: gain,
        },
        "high shelf" => Band::HighShelf {
            freq,
            gain_db: gain,
        },
        _ => Band::Peak {
            freq,
            gain_db: gain,
            q: 1.4,
        },
    })
}

fn low_cut_hz(title: &str) -> Option<f32> {
    let t = title.rsplit_once("low cut at ")?.1;
    let mut w = t.split_whitespace();
    let v: f32 = w.next()?.parse().ok()?;
    Some(if w.next() == Some("kHz") {
        v * 1000.0
    } else {
        v
    })
}

#[test]
fn vocal_eq_and_kick_low_cut_on_the_real_fixtures() {
    let Some(dir) = data_dir() else {
        eprintln!("no setup-runs data (WINGMIX_SETUP_RUNS / <fixtures>/setup-runs): skipped");
        return;
    };
    let mut failures: Vec<String> = Vec::new();
    for tag in RUNS {
        let Some((chans, rep)) = run(&dir, tag) else {
            eprintln!("{tag}: no data, skipped");
            continue;
        };
        let n_eq = rep.items().filter(|i| i.kind == AdviceKind::Eq).count();
        let n_lc = rep.items().filter(|i| i.kind == AdviceKind::LowCut).count();
        eprintln!(
            "== {tag}: {} items, {n_eq} EQ, {n_lc} low cut",
            rep.items().count()
        );
        // per run: vocal EQ items, opposing pairs (shelf + bell / any), bells ≤ −10 dB at 2-5 kHz, deepest vocal
        // cut, vocal low-cut range, kick low cut
        let (mut v_items, mut opp_sb, mut opp_any, mut presence) = (0, 0, 0, 0);
        let mut deepest = 0.0f32;
        let mut v_lc: Vec<f32> = Vec::new();
        let mut k_lc: Vec<f32> = Vec::new();
        for c in &chans {
            let role = c.source.as_deref().unwrap_or("");
            let vocal = role.contains("vocal");
            let kick = role == "kick";
            if role.starts_with("tom") {
                // M083: each tom's matched reference cluster (tuning item evidence)
                for i in rep
                    .items()
                    .filter(|i| i.strip == c.strip && i.id.ends_with("drum.tuning"))
                {
                    let e = i.evidence.iter().find(|e| e.what == "fundamental");
                    eprintln!(
                        "   TOM {} fundamental ref {:?} yours {:?}: {}",
                        c.name,
                        e.and_then(|e| e.reference),
                        e.and_then(|e| e.yours),
                        i.detail
                    );
                }
                if !rep
                    .items()
                    .any(|i| i.strip == c.strip && i.id.ends_with("drum.tuning"))
                {
                    eprintln!("   TOM {} no tuning item", c.name);
                }
            }
            let keys = role.starts_with("keys") || role == "piano";
            if keys {
                // M083: a keys channel is compared with a stem (OtherRest, else Piano) on every run
                let adv = rep.channels.iter().find(|a| a.strip == c.strip);
                let compared = adv.is_some_and(|a| a.stem.is_some());
                eprintln!(
                    "   KEYS notes {:?} stem {:?}",
                    adv.map(|a| &a.notes),
                    adv.and_then(|a| a.stem.as_ref())
                );
                if !compared {
                    failures.push(format!("{tag} {}: keys channel not compared", c.name));
                }
                eprintln!(
                    "   KEYS {} compared={compared} items={}",
                    c.name,
                    rep.items().filter(|i| i.strip == c.strip).count()
                );
            }
            if !vocal && !kick && role != "snare_top" {
                continue;
            }
            for i in rep.items().filter(|i| i.strip == c.strip) {
                if matches!(i.kind, AdviceKind::Eq | AdviceKind::LowCut) {
                    eprintln!("   {} ({:.2})", i.title, i.confidence);
                }
                if i.kind == AdviceKind::LowCut {
                    // M083: a vocal / snare cut at its range cap needs content of the channel's own up there
                    let cap = if vocal { 200.0 } else { 120.0 };
                    let own = i
                        .evidence
                        .iter()
                        .find(|e| e.what == "low corner")
                        .and_then(|e| e.yours);
                    if let (Some(f), Some(own)) = (low_cut_hz(&i.title), own) {
                        if f >= cap - 1.0 && own * 1.122 < cap as f64 {
                            failures.push(format!(
                                "{tag} {}: cut {f} Hz at the cap, own corner {own:.0} Hz",
                                c.name
                            ));
                        }
                    }
                    for e in &i.evidence {
                        eprintln!(
                            "      {}: ref {:?} yours {:?} {}",
                            e.what, e.reference, e.yours, e.unit
                        );
                    }
                }
            }
            if vocal {
                let b = bands_of(&rep, &c.strip);
                v_items += b.len();
                for (band, _) in &b {
                    if let Band::Peak { freq, gain_db, .. } = band {
                        if (2000.0..=5000.0).contains(freq) && *gain_db <= -10.0 {
                            presence += 1;
                        }
                    }
                    if let Band::Peak { gain_db, .. }
                    | Band::LowShelf { gain_db, .. }
                    | Band::HighShelf { gain_db, .. } = band
                    {
                        deepest = deepest.min(*gain_db);
                    }
                }
                v_lc.extend(
                    rep.items()
                        .filter(|i| i.strip == c.strip && i.kind == AdviceKind::LowCut)
                        .filter_map(|i| low_cut_hz(&i.title)),
                );
                for x in 0..b.len() {
                    for y in x + 1..b.len() {
                        let shelf_bell = matches!(
                            (b[x].0, b[y].0),
                            (
                                Band::LowShelf { .. } | Band::HighShelf { .. },
                                Band::Peak { .. }
                            ) | (
                                Band::Peak { .. },
                                Band::LowShelf { .. } | Band::HighShelf { .. }
                            )
                        );
                        let ov = opposing_overlap_db(&b[x].0, &b[y].0, 48_000.0);
                        if ov > 2.0 {
                            opp_any += 1;
                        }
                        if shelf_bell && ov > 2.0 {
                            opp_sb += 1;
                            failures.push(format!(
                                "{tag} {}: opposing pair ({ov:.1} dB): `{}` / `{}`",
                                c.name, b[x].1, b[y].1
                            ));
                        }
                    }
                }
            }
            if kick {
                for i in rep
                    .items()
                    .filter(|i| i.strip == c.strip && i.kind == AdviceKind::LowCut)
                {
                    let f = low_cut_hz(&i.title);
                    k_lc.extend(f);
                    match f {
                        Some(f) if f >= 30.0 || !tag.starts_with("ref-") => {}
                        f => failures.push(format!("{tag} kick low cut {f:?}: {}", i.title)),
                    }
                }
            }
        }
        let range = |v: &[f32]| {
            if v.is_empty() {
                "-".to_string()
            } else {
                let lo = v.iter().cloned().fold(f32::MAX, f32::min);
                let hi = v.iter().cloned().fold(f32::MIN, f32::max);
                format!("{lo:.0}-{hi:.0} Hz")
            }
        };
        eprintln!(
            "SUMMARY {tag}: items {} | EQ {n_eq} | vocal EQ {v_items} | opposing shelf+bell {opp_sb} (any {opp_any}) | \
             bells <= -10 dB at 2-5 kHz {presence} | deepest vocal band {deepest:.1} dB | vocal low cut {} | kick low \
             cut {}",
            rep.items().count(),
            range(&v_lc),
            range(&k_lc)
        );
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
