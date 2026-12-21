//! Benches for the heavier setup measurements (10 s of 48 kHz audio unless noted).

use criterion::{black_box, criterion_group, criterion_main, Criterion};
use mix_setup::synth::{
    burst_track, drum_track, feedback_delay, reverb_hits, riff, tanh_drive, DrumSpec, ReverbSpec,
};
use mix_setup::{drive, drums, eqfit, onsets, space, tone, Instrument, SetupOptions};

const FS: f32 = 48000.0;

fn bench(c: &mut Criterion) {
    let kick = drum_track(&DrumSpec::kick(55.0), FS, 10.0, 0.5, 1);
    c.bench_function("drums_kick_10s", |b| {
        b.iter(|| {
            let hits = onsets::detect(
                black_box(&kick),
                FS,
                &onsets::OnsetParams::for_instrument(Instrument::Kick),
            );
            drums::analyse(&kick, FS, Instrument::Kick, &hits, 1.0)
        })
    });
    // M082: clustering 600 loud-hit pitches (the worst a toms stem of a full song gives) into toms
    let pitches: Vec<f32> = (0..600)
        .map(|i| [68.0, 122.0, 137.0, 181.0][i % 4] * (1.0 + 0.01 * ((i * 7) % 11) as f32 / 5.0))
        .collect();
    c.bench_function("cluster_toms_600_hits", |b| {
        b.iter(|| drums::cluster_toms(black_box(&pitches)))
    });
    let f = tone::ltas_centres();
    let truth = [
        eqfit::Band::LowShelf {
            freq: 120.0,
            gain_db: 4.0,
        },
        eqfit::Band::Peak {
            freq: 400.0,
            gain_db: -6.0,
            q: 2.0,
        },
        eqfit::Band::Peak {
            freq: 3000.0,
            gain_db: 5.0,
            q: 1.0,
        },
        eqfit::Band::HighShelf {
            freq: 9000.0,
            gain_db: -3.0,
        },
    ];
    let t: Vec<f32> = f
        .iter()
        .map(|&x| truth.iter().map(|b| b.mag_db(FS, x)).sum())
        .collect();
    c.bench_function("eq_fit_4_bands", |b| {
        b.iter(|| eqfit::fit(black_box(&f), &t, None, &eqfit::EqFitOptions::default()))
    });
    // M078: the regularised fit the setup report uses (smoothing, band budget, opposition / overshoot / gain
    // penalties)
    let reg = eqfit::EqFitOptions {
        max_peaks: 3,
        max_gain_db: 12.0,
        max_boost_db: Some(6.0),
        q_min: 0.5,
        q_max: 3.0,
        target_rms_db: 0.75,
        max_bands: 3,
        low_shelf_max_hz: 500.0,
        high_shelf_min_hz: 1500.0,
        opposition_weight: 1.0,
        overshoot_weight: 1.0,
        gain_weight: 0.02,
        boost_weight: 2.0,
        smooth_oct: 1.0 / 3.0,
        ..eqfit::EqFitOptions::default()
    };
    c.bench_function("eq_fit_regularised", |b| {
        b.iter(|| eqfit::fit(black_box(&f), &t, None, &reg))
    });
    c.bench_function("ltas_10s", |b| {
        b.iter(|| tone::ltas_db(black_box(&kick), FS))
    });
    let gtr = tanh_drive(&riff(&[82.4, 110.0, 146.8], FS, 10.0, 0.8, 1.5, 3), 6.0);
    c.bench_function("drive_10s", |b| {
        b.iter(|| drive::analyse(black_box(&gtr), FS, 1.0))
    });
    let spec = ReverbSpec {
        rt60_low_s: 1.2,
        rt60_high_s: 1.2,
        split_hz: 1000.0,
        predelay_s: 0.02,
        dr_db: 3.0,
        decorrelated: true,
    };
    let (l, r) = reverb_hits(&spec, FS, 10.0, 2.4, 2);
    let m = mix_setup::util::mono(&[&l, &r]);
    let hits = onsets::detect(&m, FS, &onsets::OnsetParams::default());
    c.bench_function("reverb_10s_stereo", |b| {
        b.iter(|| space::reverb(&[black_box(&l), &r], FS, &hits, 1.0))
    });
    let dl = feedback_delay(&burst_track(FS, 10.0, 1.1, 4), FS, 0.375, 0.6, 0.5, None);
    c.bench_function("delay_10s", |b| {
        b.iter(|| space::delay(black_box(&dl), FS, Some(120.0), 1.0))
    });
    let mut g = c.benchmark_group("full");
    g.sample_size(10);
    g.bench_function("analyse_guitar_10s", |b| {
        b.iter(|| {
            mix_setup::analyse(
                &[black_box(&gtr)],
                FS,
                Instrument::ElectricGuitar,
                &SetupOptions::default(),
            )
        })
    });
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
