//! Ground truth rendered through the real WING blocks (wing-blocks, pinned wing-simulator rev): a known channel
//! EQ (+ low cut) is recovered from the spectra within ±1.5 dB, and a WING compressor is ranked as more
//! compressed than the dry source.

use mix_setup::eqfit::EqFitOptions;
use mix_setup::onsets::{detect, OnsetParams};
use mix_setup::synth::{drum_hit, DrumSpec, Rng, LEAD_IN};
use mix_setup::{dynamics, tone};
use wing_blocks::dynamics::{DynParams, Dynamics, Envelope};
use wing_blocks::eq::{BandParams, BandType, EqParams, EqVariant, StdEq};
use wing_blocks::filter::{FilterBlock, FilterParams, LcSlope};

const FS: f32 = 48000.0;

fn noise(n: usize, seed: u64) -> Vec<f32> {
    // Pink-ish: white through a gentle one-pole tilt (content at every band, like a real source).
    let mut r = Rng::new(seed);
    let mut lp = 0.0f32;
    (0..n)
        .map(|_| {
            let w = r.bipolar();
            lp = 0.97 * lp + 0.03 * w;
            0.1 * w + 1.5 * lp
        })
        .collect()
}

#[test]
fn wing_channel_eq_is_recovered_within_1_5_db() {
    let n = (FS * 8.0) as usize;
    let dry = noise(n, 5);
    let mut p = EqParams::defaults(EqVariant::Channel);
    p.on = true;
    p.low_type = BandType::Shv;
    p.low = BandParams::new(4.0, 120.0, 1.0);
    p.bands[0] = BandParams::new(-6.0, 400.0, 2.0);
    p.bands[1] = BandParams::new(3.0, 1200.0, 3.0);
    p.bands[2] = BandParams::new(5.0, 3000.0, 1.0);
    p.bands[3] = BandParams::new(0.0, 6000.0, 1.0);
    p.high_type = BandType::Shv;
    p.high = BandParams::new(-3.0, 9000.0, 1.0);
    let mut eq = StdEq::new(EqVariant::Channel);
    eq.prepare(FS as f64, 1024);
    eq.set_params(&p);
    let mut l = dry.clone();
    let mut r = dry.clone();
    for (a, b) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        eq.process(a, b);
    }
    let skip = (FS * 0.5) as usize;
    let fit = tone::compare(
        &tone::ltas_db(&dry[skip..], FS),
        &tone::ltas_db(&l[skip..], FS),
        &EqFitOptions::default(),
    );
    let mut worst = 0.0f32;
    for f in tone::ltas_centres()
        .into_iter()
        .filter(|f| (30.0..=16000.0).contains(f))
    {
        let e = (fit.curve_db(f) - eq.magnitude_db(f as f64) as f32).abs();
        worst = worst.max(e);
    }
    eprintln!("WING EQ recovery: worst {worst:.2} dB, {fit:?}");
    assert!(worst <= 1.5, "worst {worst} dB: {fit:?}");
}

#[test]
fn wing_low_cut_is_recovered() {
    let n = (FS * 6.0) as usize;
    let dry = noise(n, 6);
    let mut f = FilterBlock::new();
    f.prepare(FS as f64, 1024);
    f.set_params(&FilterParams {
        lc_on: true,
        lc_freq: 120.0,
        lc_slope: LcSlope::Db24,
        ..FilterParams::default()
    });
    let mut l = dry.clone();
    let mut r = dry.clone();
    for (a, b) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        f.process(a, b);
    }
    let skip = (FS * 0.5) as usize;
    let fit = tone::compare(
        &tone::ltas_db(&dry[skip..], FS),
        &tone::ltas_db(&l[skip..], FS),
        &EqFitOptions::default(),
    );
    let mut worst = 0.0f32;
    for fr in tone::ltas_centres()
        .into_iter()
        .filter(|x| (40.0..=16000.0).contains(x))
    {
        let truth = f.magnitude_db(fr as f64) as f32;
        if truth > -30.0 {
            worst = worst.max((fit.curve_db(fr) - truth).abs());
        }
    }
    eprintln!("WING low cut recovery: worst {worst:.2} dB, {fit:?}");
    assert!(worst <= 1.5, "worst {worst} dB: {fit:?}");
    assert!(
        matches!(fit.bands[0], mix_setup::eqfit::Band::LowCut { .. }),
        "{fit:?}"
    );
}

/// Snare hits every 0.5 s with velocities spread over 24 dB.
fn snare_track(seed: u64) -> Vec<f32> {
    let n = (FS * 12.0) as usize + LEAD_IN;
    let mut x = vec![0.0f32; n];
    let mut r = Rng::new(seed);
    for k in 0..23 {
        let s = LEAD_IN + k * (FS * 0.5) as usize;
        let vel = 0.7 * 10f32.powf(-24.0 * r.uniform() / 20.0);
        for (i, v) in drum_hit(&DrumSpec::snare(200.0), FS, vel, k as u64)
            .iter()
            .enumerate()
        {
            if s + i < n {
                x[s + i] += v;
            }
        }
    }
    x
}

fn comp(x: &[f32], thr: f32, ratio: f32) -> Vec<f32> {
    let mut d = Dynamics::new(DynParams {
        thr_db: thr,
        ratio,
        att_ms: 10.0,
        rel_ms: 120.0,
        auto: false,
        env: Envelope::Log,
        ..DynParams::comp()
    });
    d.prepare(FS as f64, 1);
    let mut y = x.to_vec();
    for c in y.chunks_mut(256) {
        d.process_mono(c, None);
    }
    y
}

#[test]
fn wing_compressor_is_ranked_above_the_dry_source() {
    let dry = snare_track(3);
    let hits = detect(&dry, FS, &OnsetParams::default());
    assert!(hits.len() >= 20, "{}", hits.len());
    let score = |x: &[f32]| {
        let h = detect(x, FS, &OnsetParams::default());
        dynamics::compression(x, FS, &h)
    };
    let c0 = score(&dry);
    let c1 = score(&comp(&dry, -30.0, 3.0));
    let c2 = score(&comp(&dry, -30.0, 8.0));
    eprintln!("dry {c0:?}\nratio 3 {c1:?}\nratio 8 {c2:?}");
    assert!(c0.score < 0.15, "{c0:?}");
    assert!(c1.score > c0.score + 0.2, "{c1:?} vs {c0:?}");
    assert!(c2.gr_proxy_db > c1.gr_proxy_db, "{c2:?} vs {c1:?}");
}
