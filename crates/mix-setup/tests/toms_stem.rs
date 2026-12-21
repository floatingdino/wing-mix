//! M082 exploration/regression on cached reference toms stems (local only: `WINGMIX_TOMS_STEMS` = a directory of
//! `<name>/drums_toms.wav`, or skip). Prints per-hit pitches and the clustering.
use mix_setup::drums;
use mix_setup::onsets::{detect, OnsetParams};
use mix_setup::Instrument;

fn read_mono(path: &std::path::Path) -> (Vec<f32>, f32) {
    let mut r = hound::WavReader::open(path).expect("wav");
    let spec = r.spec();
    let ch = spec.channels as usize;
    let v: Vec<f32> = r.samples::<f32>().map(|s| s.unwrap()).collect();
    let m = v
        .chunks(ch)
        .map(|c| c.iter().sum::<f32>() / ch as f32)
        .collect();
    (m, spec.sample_rate as f32)
}

#[test]
#[ignore = "slow: reads local cached stems (WINGMIX_TOMS_STEMS)"]
fn toms_stems() {
    let Ok(dir) = std::env::var("WINGMIX_TOMS_STEMS") else {
        eprintln!("WINGMIX_TOMS_STEMS unset: skipped");
        return;
    };
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    names.sort();
    for p in names {
        let f = p.join("drums_toms.wav");
        if !f.exists() {
            continue;
        }
        let (x, fs) = read_mono(&f);
        let hits = detect(&x, fs, &OnsetParams::for_instrument(Instrument::Tom));
        let r = drums::analyse(&x, fs, Instrument::Tom, &hits, 1.0);
        let Some(r) = r else {
            eprintln!("{p:?}: none");
            continue;
        };
        eprintln!(
            "== {:?}: {} hits, median {:.1}",
            p.file_name().unwrap(),
            r.n_hits,
            r.fundamental_hz
        );
        for c in &r.toms {
            println!(
                "{:.8} tom {:.1} Hz ({}) n={} share={:.2} sd={:.0}c sep={:?} conf={:.2}",
                p.file_name().unwrap().to_string_lossy(),
                c.fundamental_hz,
                c.note.name,
                c.n_hits,
                c.share,
                c.spread_cents,
                c.separation,
                c.confidence
            );
        }
    }
}

/// M082 on the real kit: the FOH mix's toms stem (I Know That I Know; `WINGMIX_TOMS_FOH_IKNOW` = its
/// `drums_toms.wav`) is clustered and each of the kit's three tom channels (multitrack fixtures, channels 6-8) gets
/// its own cluster at its own pitch (M076: 136.7 / 120.5 / 67.5 Hz). The cluster at the snare's pitch (~180 Hz,
/// bleed) is left out as the setup advice does.
#[test]
#[ignore = "slow: reads the local multitrack fixtures and a cached stem (WINGMIX_TOMS_FOH_IKNOW)"]
fn kit_toms_get_their_own_reference_toms() {
    let (Ok(stem), Some(fx)) = (
        std::env::var("WINGMIX_TOMS_FOH_IKNOW"),
        mix_fixtures::Fixture::open_default(),
    ) else {
        eprintln!("stem or fixtures absent: skipped");
        return;
    };
    let fx = fx.expect("fixture");
    let ex = fx.excerpt(165.0, 110.0).expect("excerpt");
    let fs = ex.sample_rate as f32;
    let mut kit = Vec::new();
    for (ch, inst) in [
        (6u32, Instrument::Tom),
        (7, Instrument::Tom),
        (8, Instrument::FloorTom),
    ] {
        let x = &ex.audio[fx.track_for_channel(ch).expect("channel")];
        let hits = detect(x, fs, &OnsetParams::for_instrument(inst));
        kit.push(
            drums::analyse(x, fs, inst, &hits, 1.0)
                .expect("report")
                .fundamental_hz,
        );
    }
    let (x, sfs) = read_mono(std::path::Path::new(&stem));
    let hits = detect(&x, sfs, &OnsetParams::for_instrument(Instrument::Tom));
    let r = drums::analyse(&x, sfs, Instrument::Tom, &hits, 1.0).expect("stem report");
    let clusters: Vec<f32> = r
        .toms
        .iter()
        .map(|c| c.fundamental_hz)
        .filter(|f| *f < 170.0)
        .collect();
    let m = drums::match_toms(&kit, &clusters);
    eprintln!("kit {kit:?} clusters {clusters:?} match {m:?}");
    let mut used = Vec::new();
    for (y, k) in kit.iter().zip(&m) {
        let k = k.expect("every tom has a reference cluster");
        assert!(!used.contains(&k));
        used.push(k);
        let st = 12.0 * (clusters[k] / y).log2();
        assert!(st.abs() < 1.5, "{y:.1} Hz vs cluster {:.1} Hz", clusters[k]);
    }
}
