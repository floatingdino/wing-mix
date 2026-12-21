//! Real-fixture regression for show-level setup advice (M081), without measuring or separating anything: the show
//! report is rebuilt from a saved multi-song measurement (`setup-report A B C --multitrack .. --measurements FILE`:
//! `[{label, channels}]`) and each song's cached reference profile, both local and git-ignored (derived from
//! copyrighted recordings; only the numbers this test prints go into the docs).
//!
//! Data: a directory with `<show>.meas.json` and `<label>.json` (the reference profile of each song label) from
//! `$WINGMIX_SETUP_SHOW` or `<fixtures>/setup-show`; skips when absent. Shows: `ref` (the three records) and `foh`
//! (the FOH recordings of the same sections) when present.
//!
//! Checks (M081 acceptance): the show's trim, damping, tuning and drive directions per channel do not flip when any
//! one song is left out (every 2-song subset and the whole show agree), and the lead vocal is the same channel in
//! every song.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use mix_core::StemTargets;
use mix_engine::setup::{AdviceKind, ChannelCapture, SetupConfig, ShowReport};
use mix_knowledge::KnowledgeBase;
use mix_sim::{SimConfig, SimSurface};
use serde::Deserialize;

#[derive(Deserialize)]
struct Song {
    label: String,
    channels: Vec<ChannelCapture>,
}

fn data_dir() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("WINGMIX_SETUP_SHOW") {
        return Some(PathBuf::from(p)).filter(|p| p.is_dir());
    }
    mix_fixtures::locate()
        .map(|f| f.join("setup-show"))
        .filter(|p| p.is_dir())
}

fn load(dir: &Path, show: &str) -> Option<Vec<(Song, Option<StemTargets>)>> {
    let meas = std::fs::read_to_string(dir.join(format!("{show}.meas.json"))).ok()?;
    let songs: Vec<Song> = serde_json::from_str(&meas).expect("measurements");
    Some(
        songs
            .into_iter()
            .map(|s| {
                let prof = std::fs::read_to_string(dir.join(format!("{}.json", s.label)))
                    .unwrap_or_else(|e| panic!("profile of {}: {e}", s.label));
                let stems = mix_reference::profile_from_json(&prof)
                    .expect("profile")
                    .stems;
                (s, stems)
            })
            .collect(),
    )
}

fn show_of(songs: &[&(Song, Option<StemTargets>)]) -> ShowReport {
    let n = songs
        .iter()
        .flat_map(|s| s.0.channels.iter())
        .filter_map(|c| c.strip.index())
        .max()
        .unwrap_or(1);
    let sim = SimSurface::new(SimConfig {
        channels: n as u8,
        ..SimConfig::default()
    })
    .expect("sim");
    for s in songs {
        for c in &s.0.channels {
            sim.set_wing(
                &format!("ch/{}/name", c.strip.index().unwrap_or(1)),
                &c.name,
            )
            .expect("name");
        }
    }
    let policy = wing_mixd::daemon::default_policy_for("sim").expect("policy");
    let list: Vec<(String, Option<&StemTargets>, &[ChannelCapture])> = songs
        .iter()
        .map(|s| (s.0.label.clone(), s.1.as_ref(), s.0.channels.as_slice()))
        .collect();
    wing_mixd::setup::assemble_show(
        KnowledgeBase::embedded(),
        &list,
        &sim,
        &policy,
        &BTreeMap::new(),
        &SetupConfig::default(),
    )
    .expect("show")
}

/// (channel, aspect) → direction word of the show's items.
fn directions(r: &ShowReport) -> BTreeMap<(String, &'static str), &'static str> {
    let mut out = BTreeMap::new();
    for ch in &r.report.channels {
        for i in &ch.items {
            let (aspect, words): (&str, [&str; 2]) = match i.kind {
                AdviceKind::Trim => ("trim", ["trim up", "trim down"]),
                AdviceKind::DrumDamping => ("damping", ["more damping", "less damping"]),
                AdviceKind::DrumTuning => ("tuning", ["tune up", "tune down"]),
                AdviceKind::Drive => ("drive", ["more amp gain", "less amp gain"]),
                _ => continue,
            };
            if let Some(w) = words.iter().find(|w| i.title.contains(*w)) {
                out.insert((ch.name.clone(), aspect), *w);
            }
        }
    }
    out
}

#[test]
fn show_advice_is_stable_across_the_songs() {
    let Some(dir) = data_dir() else {
        eprintln!("no setup-show data (WINGMIX_SETUP_SHOW / <fixtures>/setup-show): skipped");
        return;
    };
    let mut failures = Vec::new();
    for show in ["ref", "foh"] {
        let Some(songs) = load(&dir, show) else {
            eprintln!("{show}: no data, skipped");
            continue;
        };
        // every subset of at least two songs
        let n = songs.len();
        let mut subsets: Vec<Vec<usize>> = Vec::new();
        for mask in 1u32..(1 << n) {
            let s: Vec<usize> = (0..n).filter(|i| mask & (1 << i) != 0).collect();
            if s.len() >= 2 {
                subsets.push(s);
            }
        }
        let mut seen: BTreeMap<(String, &str), Vec<(String, &str)>> = BTreeMap::new();
        for s in &subsets {
            let sel: Vec<&(Song, Option<StemTargets>)> = s.iter().map(|&i| &songs[i]).collect();
            let r = show_of(&sel);
            let tag = s
                .iter()
                .map(|&i| songs[i].0.label.as_str())
                .collect::<Vec<_>>()
                .join("+");
            if s.len() == n {
                let v = &r.report;
                eprintln!(
                    "SUMMARY {show}: {} songs, {} items (per song: {:?})",
                    n,
                    v.items().count(),
                    r.songs
                        .iter()
                        .map(|x| x.report.items().count())
                        .collect::<Vec<_>>()
                );
                for (k, w) in directions(&r) {
                    eprintln!("   {show} {:12} {:8} {w}", k.0, k.1);
                }
                for sp in &r.spreads {
                    if matches!(
                        sp.kind,
                        AdviceKind::Trim
                            | AdviceKind::DrumDamping
                            | AdviceKind::DrumTuning
                            | AdviceKind::Drive
                    ) {
                        eprintln!(
                            "   spread {show} {:12} {:13} {:?} {:?}",
                            sp.name,
                            sp.aspect,
                            sp.verdict,
                            sp.songs
                                .iter()
                                .map(|v| (v.reference, v.yours, v.direction))
                                .collect::<Vec<_>>()
                        );
                    }
                }
            }
            for (k, w) in directions(&r) {
                seen.entry(k).or_default().push((tag.clone(), w));
            }
        }
        for (k, ws) in &seen {
            let mut kinds: Vec<&str> = ws.iter().map(|x| x.1).collect();
            kinds.sort();
            kinds.dedup();
            if kinds.len() > 1 {
                failures.push(format!("{show} {} {}: {ws:?}", k.0, k.1));
            }
        }
        // the lead vocal is one channel all night
        let leads: Vec<Vec<&str>> = songs
            .iter()
            .map(|(s, _)| {
                s.channels
                    .iter()
                    .filter(|c| c.source.as_deref() == Some("lead_vocal"))
                    .map(|c| c.name.as_str())
                    .collect()
            })
            .collect();
        eprintln!("{show} leads per song: {leads:?}");
        if leads.windows(2).any(|w| w[0] != w[1]) {
            failures.push(format!(
                "{show}: the lead vocal changes between songs: {leads:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
