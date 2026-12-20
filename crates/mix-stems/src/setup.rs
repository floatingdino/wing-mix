//! M074: setup measurements of the separated reference stems (`StemTargets.setup`).
//!
//! Every coarse and fine stem is measured with `mix_setup` (gain, tone, dynamics, drum tuning, drive, reverb,
//! delay) on its loudest stretch of at most [`MAX_ANALYSE_S`], plus its dynamics per reference section. The result
//! is stored in the profile, so it is cached with it (the profile cache key includes the provider id, which names
//! the summary version) and the stem audio is never needed again during live control. Confidences are scaled by
//! the stem's bleed estimate once every stem's quality is known ([`apply_bleed`]).

use mix_core::setup::{SetupSummary, StemSetup};
use mix_core::{SectionRef, StemKind, StemQuality};
use mix_setup::{summary, Instrument, SetupOptions};

/// Longest stretch of a stem the full measurement set runs on (s); section dynamics use the whole sections.
pub const MAX_ANALYSE_S: f64 = 90.0;

/// Instrument hint of a stem.
pub fn stem_instrument(kind: StemKind) -> Instrument {
    use StemKind::*;
    match kind {
        Vocals | LeadVocal => Instrument::LeadVocal,
        BackingVocal => Instrument::BackingVocal,
        // the whole kit: percussive, no single drum to tune
        Drums => Instrument::Overheads,
        Bass => Instrument::Bass,
        Guitar => Instrument::ElectricGuitar,
        Piano => Instrument::Piano,
        Kick => Instrument::Kick,
        Snare => Instrument::Snare,
        Toms => Instrument::Tom,
        HiHat => Instrument::HiHat,
        Cymbals => Instrument::Cymbals,
        OtherRest => Instrument::Keys,
        Other => Instrument::Other,
    }
}

/// Deinterleave `samples` (`channels` 1 or 2).
fn split(samples: &[f32], channels: usize) -> Vec<Vec<f32>> {
    let ch = channels.max(1);
    (0..ch)
        .map(|c| samples.iter().skip(c).step_by(ch).copied().collect())
        .collect()
}

/// Start frame of the loudest `len`-frame stretch (1 s hops).
fn loudest_start(x: &[f32], fs: f32, len: usize) -> usize {
    if x.len() <= len {
        return 0;
    }
    let hop = fs as usize;
    let blocks: Vec<f64> = x
        .chunks(hop)
        .map(|b| b.iter().map(|v| (*v as f64).powi(2)).sum())
        .collect();
    let n = len / hop;
    let mut best = (0usize, f64::MIN);
    let mut acc: f64 = blocks.iter().take(n).sum();
    for k in 0..=blocks.len().saturating_sub(n) {
        if k > 0 {
            acc += blocks.get(k + n - 1).copied().unwrap_or(0.0) - blocks[k - 1];
        }
        if acc > best.1 {
            best = (k, acc);
        }
    }
    (best.0 * hop).min(x.len() - len)
}

/// Measure one stem (interleaved `samples`, `channels`, `sample_rate`).
pub fn stem_setup(
    samples: &[f32],
    channels: usize,
    sample_rate: f32,
    kind: StemKind,
    tempo_bpm: Option<f32>,
    sections: &[SectionRef],
) -> StemSetup {
    let chans = split(samples, channels);
    let refs: Vec<&[f32]> = chans.iter().map(Vec::as_slice).collect();
    let inst = stem_instrument(kind);
    let opts = SetupOptions {
        tempo_bpm,
        ..SetupOptions::default()
    };
    let len = (MAX_ANALYSE_S * sample_rate as f64) as usize;
    let mono = mix_setup::util::mono(&refs);
    let start = loudest_start(&mono, sample_rate, len);
    let end = (start + len).min(mono.len());
    let win: Vec<&[f32]> = refs.iter().map(|c| &c[start..end.min(c.len())]).collect();
    let summary = summary::summarise(&win, sample_rate, inst, &opts);
    let secs: Vec<(u32, String, f64, f64)> = sections
        .iter()
        .map(|s| (s.index, s.label.clone(), s.start_s, s.end_s))
        .collect();
    let sections = summary::section_dynamics(&refs, sample_rate, inst, None, &secs);
    StemSetup { summary, sections }
}

/// Scale every confidence of a summary by `f`.
pub fn scale_confidence(s: &mut SetupSummary, f: f32) {
    s.gain.confidence *= f;
    s.tone.confidence *= f;
    s.dynamics.comp_confidence *= f;
    if let Some(g) = s.dynamics.gate.as_mut() {
        g.confidence *= f;
    }
    for c in [
        s.drum.as_mut().map(|d| &mut d.confidence),
        s.drive.as_mut().map(|d| &mut d.confidence),
        s.reverb.as_mut().map(|d| &mut d.confidence),
        s.delay.as_mut().map(|d| &mut d.confidence),
    ]
    .into_iter()
    .flatten()
    {
        *c *= f;
    }
}

/// Scale the stems' setup confidences by their bleed estimates (M072 `StemQuality.bleed_db`).
pub fn apply_bleed(
    setup: &mut std::collections::BTreeMap<StemKind, StemSetup>,
    quality: &std::collections::BTreeMap<StemKind, StemQuality>,
) {
    for (k, s) in setup.iter_mut() {
        if let Some(q) = quality.get(k) {
            let f = mix_setup::bleed_factor(Some(q.bleed_db));
            scale_confidence(&mut s.summary, f);
            for sec in &mut s.sections {
                sec.dynamics.comp_confidence *= f;
                if let Some(g) = sec.dynamics.gate.as_mut() {
                    g.confidence *= f;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mix_setup::synth;

    #[test]
    fn instruments_and_loudest_window() {
        assert_eq!(stem_instrument(StemKind::Kick), Instrument::Kick);
        assert_eq!(stem_instrument(StemKind::Drums), Instrument::Overheads);
        let fs = 1000.0;
        let mut x = vec![0.0f32; 10_000];
        for v in &mut x[6000..8000] {
            *v = 1.0;
        }
        assert_eq!(loudest_start(&x, fs, 2000), 6000);
        assert_eq!(loudest_start(&x[..500], fs, 2000), 0);
    }

    #[test]
    fn kick_stem_setup_and_bleed_scaling() {
        let fs = 44100.0;
        let x = synth::drum_track(&synth::DrumSpec::kick(52.0), fs, 6.0, 0.5, 3);
        let st: Vec<f32> = x.iter().flat_map(|&v| [v, v]).collect();
        let secs = [SectionRef {
            index: 0,
            label: "Verse".into(),
            start_s: 0.0,
            end_s: 6.0,
        }];
        let mut s = stem_setup(&st, 2, fs, StemKind::Kick, Some(120.0), &secs);
        let d = s.summary.drum.clone().expect("drum");
        assert!((d.fundamental_hz - 52.0).abs() < 2.0, "{d:?}");
        assert_eq!(s.sections.len(), 1);
        let c0 = d.confidence;
        let mut m = std::collections::BTreeMap::from([(StemKind::Kick, s.clone())]);
        let q = std::collections::BTreeMap::from([(
            StemKind::Kick,
            StemQuality {
                bleed_db: -12.0,
                confidence: 0.5,
            },
        )]);
        apply_bleed(&mut m, &q);
        s = m.remove(&StemKind::Kick).unwrap();
        assert!((s.summary.drum.unwrap().confidence - c0 * 0.25).abs() < 1e-4);
    }
}
