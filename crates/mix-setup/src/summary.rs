//! M074: [`SetupReport`] → the serialisable [`mix_core::setup::SetupSummary`] (what reference stems store and what
//! the setup-feedback engine compares), plus per-section dynamics for a source.

use mix_core::setup::{
    DelaySummary, DriveSummary, DrumSummary, DynamicsSummary, GainSummary, GateSummary,
    ReverbSummary, SectionSetup, SetupSummary, TomSummary, ToneSummary, SETUP_SUMMARY_VERSION,
};

use crate::drive::DriveClass;
use crate::{analyse, dynamics, gain, onsets, util, Instrument, SetupOptions, SetupReport};

impl Instrument {
    /// Stable name (`kick`, `lead_vocal`, ...), the inverse of [`Instrument::from_name`].
    pub fn name(self) -> &'static str {
        match self {
            Instrument::Kick => "kick",
            Instrument::Snare => "snare",
            Instrument::Tom => "tom",
            Instrument::FloorTom => "floor_tom",
            Instrument::HiHat => "hihat",
            Instrument::Cymbals => "cymbals",
            Instrument::Overheads => "overheads",
            Instrument::Room => "room",
            Instrument::Bass => "bass",
            Instrument::ElectricGuitar => "electric_guitar",
            Instrument::AcousticGuitar => "acoustic_guitar",
            Instrument::LeadVocal => "lead_vocal",
            Instrument::BackingVocal => "backing_vocal",
            Instrument::Piano => "piano",
            Instrument::Keys => "keys",
            Instrument::Other => "other",
        }
    }

    /// Parse a [`name`](Instrument::name) exactly (else [`Instrument::from_role`]'s heuristics).
    pub fn from_name(s: &str) -> Instrument {
        const ALL: [Instrument; 16] = [
            Instrument::Kick,
            Instrument::Snare,
            Instrument::Tom,
            Instrument::FloorTom,
            Instrument::HiHat,
            Instrument::Cymbals,
            Instrument::Overheads,
            Instrument::Room,
            Instrument::Bass,
            Instrument::ElectricGuitar,
            Instrument::AcousticGuitar,
            Instrument::LeadVocal,
            Instrument::BackingVocal,
            Instrument::Piano,
            Instrument::Keys,
            Instrument::Other,
        ];
        ALL.into_iter()
            .find(|i| i.name() == s)
            .unwrap_or_else(|| Instrument::from_role(s))
    }
}

/// Stable drive class name.
pub fn drive_class_name(c: DriveClass) -> &'static str {
    match c {
        DriveClass::Clean => "clean",
        DriveClass::EdgeOfBreakup => "edge",
        DriveClass::Crunch => "crunch",
        DriveClass::HighGain => "high_gain",
    }
}

fn dyn_summary(d: &dynamics::DynamicsReport) -> DynamicsSummary {
    DynamicsSummary {
        crest_db: d.crest_db,
        lra_db: d.lra_db,
        transient_to_body_db: d.transient_to_body_db,
        comp_score: d.compression.score,
        gr_proxy_db: d.compression.gr_proxy_db,
        level_spread_db: d.compression.level_spread_db,
        comp_confidence: d.compression.confidence,
        gate: d.gate.as_ref().map(|g| GateSummary {
            floor_dbfs: g.floor_dbfs,
            floor_rel_peak_db: g.floor_rel_peak_db,
            truncated_fraction: g.truncated_fraction,
            truncation_ms: g.truncation_ms,
            likely_gated: g.likely_gated,
            confidence: g.confidence,
        }),
    }
}

impl From<&SetupReport> for SetupSummary {
    fn from(r: &SetupReport) -> Self {
        SetupSummary {
            version: SETUP_SUMMARY_VERSION,
            instrument: r.instrument.name().into(),
            sample_rate: r.sample_rate,
            duration_s: r.duration_s,
            gain: GainSummary {
                peak_dbfs: r.gain.peak_dbfs,
                true_peak_dbtp: r.gain.true_peak_dbtp,
                active_rms_dbfs: r.gain.active_rms_dbfs,
                noise_floor_dbfs: r.gain.noise_floor_dbfs,
                crest_db: r.gain.crest_db,
                recommended_trim_db: r.gain.recommended_trim_db,
                confidence: r.gain.confidence,
            },
            tone: ToneSummary {
                ltas_db: r.tone.ltas_db.clone(),
                centroid_hz: r.tone.centroid_hz,
                tilt_db_per_oct: r.tone.tilt_db_per_oct,
                confidence: r.tone.confidence,
            },
            dynamics: dyn_summary(&r.dynamics),
            drum: r.drum.as_ref().map(|d| DrumSummary {
                fundamental_hz: d.fundamental_hz,
                note: d.note.name.clone(),
                glide_cents: d.glide_cents,
                resonance_hz: d.resonance_hz,
                ring_t60_ms: d.ring_t60_ms,
                click_db: d.click_db,
                n_hits: d.n_hits,
                confidence: d.confidence,
                toms: d
                    .toms
                    .iter()
                    .map(|t| TomSummary {
                        fundamental_hz: t.fundamental_hz,
                        note: t.note.name.clone(),
                        n_hits: t.n_hits,
                        spread_cents: t.spread_cents,
                        separation: t.separation.unwrap_or(0.0),
                        confidence: t.confidence,
                    })
                    .collect(),
            }),
            drive: r.drive.as_ref().map(|d| DriveSummary {
                class: drive_class_name(d.class).into(),
                score: d.score,
                confidence: d.confidence,
                line: d.line,
            }),
            reverb: r.reverb.as_ref().map(|v| ReverbSummary {
                rt60_s: v.rt60_s,
                rt60_bands: v.rt60_bands.clone(),
                predelay_ms: v.predelay_ms,
                direct_to_reverb_db: v.direct_to_reverb_db,
                tail_correlation: v.tail_correlation,
                confidence: v.confidence,
            }),
            delay: r.delay.as_ref().map(|d| DelaySummary {
                time_ms: d.time_ms,
                note: d.note.map(|n| n.0.to_string()),
                feedback: d.feedback,
                first_repeat_db: d.first_repeat_db,
                repeat_hf_db: d.repeat_hf_db,
                repeat_lf_db: d.repeat_lf_db,
                confidence: d.confidence,
            }),
            tempo_bpm: r.tempo.map(|t| t.bpm),
        }
    }
}

/// [`analyse`] and summarise in one go.
pub fn summarise(
    channels: &[&[f32]],
    sample_rate: f32,
    instrument: Instrument,
    opts: &SetupOptions,
) -> SetupSummary {
    SetupSummary::from(&analyse(channels, sample_rate, instrument, opts))
}

/// Dynamics of `channels` within each section `(index, label, start_s, end_s)`; sections where the source is
/// silent (active level below -70 dBFS) or shorter than 2 s are skipped.
pub fn section_dynamics(
    channels: &[&[f32]],
    sample_rate: f32,
    instrument: Instrument,
    bleed_db: Option<f32>,
    sections: &[(u32, String, f64, f64)],
) -> Vec<SectionSetup> {
    let x = util::mono(channels);
    let bf = crate::bleed_factor(bleed_db);
    let p = onsets::OnsetParams::for_instrument(instrument);
    sections
        .iter()
        .filter_map(|(index, label, s, e)| {
            let a = ((s.max(0.0)) * sample_rate as f64) as usize;
            let b = ((e.max(0.0)) * sample_rate as f64).min(x.len() as f64) as usize;
            if b <= a || (b - a) < (2.0 * sample_rate) as usize {
                return None;
            }
            let seg = &x[a..b];
            let active = gain::active_rms_db(seg, sample_rate);
            if active < -70.0 {
                return None;
            }
            let hits = onsets::detect(seg, sample_rate, &p);
            let d = dynamics::analyse(seg, sample_rate, &hits, bf);
            Some(SectionSetup {
                index: *index,
                label: label.clone(),
                start_s: *s,
                end_s: *e,
                active_rms_dbfs: active,
                dynamics: dyn_summary(&d),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth;

    #[test]
    fn names_round_trip() {
        for n in [
            "kick",
            "floor_tom",
            "lead_vocal",
            "electric_guitar",
            "keys",
            "other",
        ] {
            assert_eq!(Instrument::from_name(n).name(), n);
        }
        assert_eq!(Instrument::from_name("Kick In"), Instrument::Kick);
    }

    #[test]
    fn summary_carries_drum_tuning_and_sections() {
        let fs = 48000.0;
        let x = synth::drum_track(&synth::DrumSpec::kick(55.0), fs, 6.0, 0.5, 1);
        let s = summarise(&[&x], fs, Instrument::Kick, &SetupOptions::default());
        assert_eq!(s.version, SETUP_SUMMARY_VERSION);
        assert_eq!(s.instrument, "kick");
        let d = s.drum.expect("drum");
        assert!((d.fundamental_hz - 55.0).abs() < 2.0, "{d:?}");
        assert_eq!(s.tone.ltas_db.len(), crate::tone::N_LTAS);
        let secs = section_dynamics(
            &[&x],
            fs,
            Instrument::Kick,
            None,
            &[(0, "Verse".into(), 0.0, 3.0), (1, "x".into(), 5.5, 6.0)],
        );
        assert_eq!(secs.len(), 1, "short section skipped");
        assert_eq!(secs[0].label, "Verse");
    }

    /// M082: a toms stem's summary carries its tom clusters (low → high); other drums carry none.
    #[test]
    fn toms_summary_carries_clusters() {
        let fs = 48000.0;
        let mut x = Vec::new();
        for (k, (f, dur)) in [(70.0f32, 8.0f32), (125.0, 5.0)].iter().enumerate() {
            x.extend(synth::drum_track(
                &synth::DrumSpec::tom(*f),
                fs,
                *dur,
                0.6,
                3 + k as u64,
            ));
        }
        let s = summarise(&[&x], fs, Instrument::Tom, &SetupOptions::default());
        let d = s.drum.expect("drum");
        assert_eq!(d.toms.len(), 2, "{:?}", d.toms);
        assert!((d.toms[0].fundamental_hz - 70.0).abs() < 3.0);
        assert!((d.toms[1].fundamental_hz - 125.0).abs() < 4.0);
        let kick = synth::drum_track(&synth::DrumSpec::kick(55.0), fs, 6.0, 0.5, 1);
        let k = summarise(&[&kick], fs, Instrument::Kick, &SetupOptions::default());
        assert!(k.drum.expect("drum").toms.is_empty());
    }
}
