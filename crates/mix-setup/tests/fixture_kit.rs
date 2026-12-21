//! Real-multitrack regression (M076): the same drum kit, measured in two songs of the show, reads the same
//! pitches. Uses the local, git-ignored fixtures (`WINGMIX_FIXTURES`); skips when they are absent.
//!
//! M076 numbers (these windows): kick 62.4 / 63.7 Hz, snare 173.0 / 174.6 Hz (168 / 139 Hz before the early snare
//! window: the rack tom ringing in the snare mic), toms 136.2 / 136.7, 118.4 / 118.5 and 64.1 / 63.9 Hz in
//! I Know That I Know / Holy Forever.

use mix_fixtures::Fixture;
use mix_setup::drums;
use mix_setup::onsets::{detect, OnsetParams};
use mix_setup::Instrument;

/// (WING channel, instrument, plausible fundamental range Hz).
const KIT: [(u32, Instrument, f32, f32); 5] = [
    (3, Instrument::Kick, 45.0, 90.0),
    (4, Instrument::Snare, 120.0, 260.0),
    (6, Instrument::Tom, 90.0, 250.0),
    (7, Instrument::Tom, 80.0, 220.0),
    (8, Instrument::FloorTom, 50.0, 130.0),
];

/// Two full-band windows: I Know That I Know (verse 4) and Holy Forever (chorus 1).
const WINDOWS: [(f64, f64); 2] = [(272.0, 45.0), (966.0, 45.0)];

fn pitches(fx: &Fixture, start: f64, dur: f64) -> Vec<f32> {
    let ex = fx.excerpt(start, dur).expect("excerpt");
    let fs = ex.sample_rate as f32;
    KIT.iter()
        .map(|&(ch, inst, lo, hi)| {
            let x = &ex.audio[fx.track_for_channel(ch).expect("channel")];
            let hits = detect(x, fs, &OnsetParams::for_instrument(inst));
            let r = drums::analyse(x, fs, inst, &hits, 1.0).expect("drum report");
            eprintln!(
                "{start:.0} s ch {ch} {inst:?}: {:.1} Hz ({} of {} hits)",
                r.fundamental_hz, r.n_pitched, r.n_hits
            );
            assert!(
                (lo..=hi).contains(&r.fundamental_hz),
                "ch {ch} {inst:?}: {:.1} Hz outside {lo}..{hi}",
                r.fundamental_hz
            );
            r.fundamental_hz
        })
        .collect()
}

#[test]
#[ignore = "slow: run with make check-full (reads the local multitrack fixtures)"]
fn same_kit_same_pitches_across_songs() {
    let Some(fx) = Fixture::open_default() else {
        eprintln!("fixtures absent: skipped");
        return;
    };
    let fx = fx.expect("fixture");
    let a = pitches(&fx, WINDOWS[0].0, WINDOWS[0].1);
    let b = pitches(&fx, WINDOWS[1].0, WINDOWS[1].1);
    for ((x, y), (ch, inst, ..)) in a.iter().zip(&b).zip(KIT) {
        let cents = 1200.0 * (x / y).log2();
        assert!(
            cents.abs() < 50.0,
            "ch {ch} {inst:?}: {x:.1} vs {y:.1} Hz ({cents:.0} cents)"
        );
    }
    // the snare is not read at the rack tom's pitch (its sympathetic ring)
    for p in [&a, &b] {
        assert!((1200.0 * (p[1] / p[2]).log2()).abs() > 100.0, "{p:?}");
    }
}
