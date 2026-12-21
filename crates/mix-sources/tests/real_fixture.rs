//! Real live multitrack (local fixture, skipped when absent): file-name labels are the ground truth.
//!
//! Tracks without a label are excluded, as are ch 43 (empty), 52/53 (FOH main mix L/R) and 55/56 (video mix L/R),
//! which are not console input sources, and labels whose type features cannot judge (TX playback, MD talkback).

use mix_fixtures::Fixture;
use mix_sources::{Descriptor, FeatureClass, Identifier, SourceType, StripInput};

const NOT_SOURCES: [u32; 5] = [43, 52, 53, 55, 56];
/// (start s, duration s): the four representative windows (looked at while writing prototypes) + five unseen.
const WINDOWS: [(f64, f64); 9] = [
    (1500.0, 10.0),
    (3900.0, 10.0),
    (3420.0, 10.0),
    (4080.0, 10.0),
    (900.0, 10.0),
    (2100.0, 10.0),
    (2700.0, 10.0),
    (4500.0, 10.0),
    (5100.0, 10.0),
];

#[test]
#[ignore = "slow: needs the local real multitrack fixture; run with make check-full"]
fn real_fixture_accuracy_against_file_names() {
    let Some(fx) = Fixture::open_default() else {
        eprintln!("real fixture absent: skipped");
        return;
    };
    let fx = fx.expect("fixture opens");
    let id = Identifier::default();
    let (mut ok, mut n, mut abstained, mut combined_ok) = (0, 0, 0, 0);
    let (mut ok_unseen, mut n_unseen) = (0, 0);
    let mut lines = Vec::new();
    for (wi, (start, dur)) in WINDOWS.into_iter().enumerate() {
        let ex = fx.excerpt(start, dur).expect("excerpt");
        for (t, audio) in fx.tracks.iter().zip(&ex.audio) {
            if t.label.trim().is_empty() || NOT_SOURCES.contains(&t.channel) {
                continue;
            }
            let Some(want_type) = id.classify(&StripInput::named(t.label.clone())).source() else {
                continue;
            };
            let Some(want) = want_type.feature_class() else {
                continue;
            };
            let d = Descriptor::from_mono(audio, ex.sample_rate).expect("analysis");
            let feat = id.classify(&StripInput::named("").with_descriptor(d.clone()));
            let both = id.classify(&StripInput::named(t.label.clone()).with_descriptor(d.clone()));
            if both.source() == Some(want_type) {
                combined_ok += 1;
            } else {
                lines.push(format!(
                    "{start:>5} ch{:02} {:<9} names+features gave {:?}",
                    t.channel,
                    t.label,
                    both.best().map(|c| (c.source, c.confidence))
                ));
            }
            let Some(v) = &feat.features else {
                abstained += 1;
                lines.push(format!(
                    "{start:>5} ch{:02} {:<9} abstain",
                    t.channel, t.label
                ));
                continue;
            };
            let got: FeatureClass = v.best();
            n += 1;
            if got == want {
                ok += 1;
            }
            if wi >= 4 {
                n_unseen += 1;
                if got == want {
                    ok_unseen += 1;
                }
            }
            lines.push(format!(
                "{start:>5} ch{:02} {:<9} want {:<10} got {:<10} p={:.2} {} {}",
                t.channel,
                t.label,
                want.to_string(),
                got.to_string(),
                v.prob(got),
                if got == want { "" } else { "MISS" },
                if got == want {
                    String::new()
                } else {
                    format!("{d:?}")
                }
            ));
        }
    }
    let total = n + abstained;
    println!("{}", lines.join("\n"));
    println!(
        "real fixture: features-only {ok}/{n} = {:.1}% (abstained on {abstained} silent/bleed captures); \
         unseen windows only {ok_unseen}/{n_unseen}; names+features {combined_ok}/{total} = {:.1}%",
        100.0 * ok as f64 / n.max(1) as f64,
        100.0 * combined_ok as f64 / total.max(1) as f64
    );
    assert_eq!(
        combined_ok, total,
        "features must never overturn a correct, confident name"
    );
    assert!(
        ok as f64 / n.max(1) as f64 >= 0.5,
        "feature-only accuracy regressed"
    );
}

/// Songs of the live set (M016 alignment, multitrack seconds): (name, start, duration).
const SONGS: [(&str, f64, f64); 3] = [
    ("I Know That I Know", 169.0, 270.0),
    ("Holy Forever", 829.0, 328.0),
    ("Show me Your Face", 1245.0, 74.0),
];

#[test]
#[ignore = "slow: needs the local real multitrack fixture; run with make check-full"]
fn real_fixture_show_roles_keys_and_lead_vocal() {
    // M079: the unnamed channels 28/29 (keys) are not a bass DI, and of the vocal channels at most one is lead
    // (M076: 28/29 were bass_di; VOX 1-3 and the unnamed 33 were all lead_vocal).
    let Some(fx) = Fixture::open_default() else {
        eprintln!("real fixture absent: skipped");
        return;
    };
    let fx = fx.expect("fixture opens");
    let id = Identifier::default();
    for (song, start, dur) in SONGS {
        let ex = fx.excerpt(start, dur).expect("excerpt");
        let mut inputs = Vec::new();
        let mut chans = Vec::new();
        for (t, audio) in fx.tracks.iter().zip(&ex.audio) {
            if NOT_SOURCES.contains(&t.channel) {
                continue;
            }
            // as the CLI names a multitrack strip: the file label, else the channel number
            let name = if t.label.trim().is_empty() {
                t.channel.to_string()
            } else {
                t.label.clone()
            };
            let d = Descriptor::from_mono(audio, ex.sample_rate).expect("analysis");
            let mut s = StripInput::named(name).with_descriptor(d);
            s.id = Some(mix_surface::StripId::new("input", t.channel));
            inputs.push(s);
            chans.push(t.channel);
        }
        drop(ex);
        let cls = id.classify_show(&inputs);
        let role = |ch: u32| {
            let i = chans.iter().position(|&c| c == ch).unwrap();
            cls[i].best().map(|b| (b.source, b.confidence))
        };
        let mut line = format!("{song}:");
        for (ch, c) in chans.iter().zip(&cls) {
            line.push_str(&format!(
                " {ch}={}",
                c.best().map_or("-".to_string(), |b| format!(
                    "{}:{:.2}",
                    b.source, b.confidence
                ))
            ));
        }
        println!("{line}");
        for ch in [28, 29] {
            let r = role(ch);
            assert!(
                !matches!(r, Some((SourceType::BassDi | SourceType::BassAmp, _))),
                "{song}: ch {ch} is {r:?}"
            );
            assert_eq!(r.map(|r| r.0.family()), Some("keys"), "{song}: ch {ch}");
        }
        let leads: Vec<u32> = chans
            .iter()
            .zip(&cls)
            .filter(|(_, c)| c.source() == Some(SourceType::LeadVocal))
            .map(|(ch, _)| *ch)
            .collect();
        assert!(leads.len() <= 1, "{song}: lead vocals on {leads:?}");
        for ch in [38, 39, 40] {
            assert_eq!(
                role(ch).map(|r| r.0.family()),
                Some("vocal"),
                "{song}: ch {ch}"
            );
        }
    }
}
