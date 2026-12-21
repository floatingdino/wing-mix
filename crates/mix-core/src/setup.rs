//! Serialisable per-source setup measurements (M074).
//!
//! A compact, versioned summary of what `mix_setup::analyse` measures on one isolated source (a reference stem, a
//! multitrack channel, a solo capture): gain staging, tone (1/6-octave LTAS), dynamics, drum tuning, drive, reverb,
//! delay. The reference side stores one per stem in [`crate::StemTargets::setup`] (computed at reference ingest from
//! the separated stems and cached with the profile); the engine (`mix_engine::setup`) compares a user's channel's
//! summary with its matching stem's. Pure data: produced by `mix_setup::summary`, no DSP here.

use serde::{Deserialize, Serialize};

/// Bump when a field or its meaning changes (stored reference summaries with another version are ignored).
pub const SETUP_SUMMARY_VERSION: u32 = 4;

/// Gain staging of the source as captured (dBFS at the capture point).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GainSummary {
    pub peak_dbfs: f32,
    pub true_peak_dbtp: f32,
    pub active_rms_dbfs: f32,
    pub noise_floor_dbfs: f32,
    pub crest_db: f32,
    /// Trim that puts the source on the preamp targets (-18 dBFS average / -6 dBFS peak by default).
    pub recommended_trim_db: f32,
    pub confidence: f32,
}

/// Long-term tone.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ToneSummary {
    /// 1/6-octave LTAS (dB power density; `mix_setup::tone::ltas_centres` layout, 59 bands 22 Hz .. 17.9 kHz).
    pub ltas_db: Vec<f32>,
    pub centroid_hz: f32,
    pub tilt_db_per_oct: f32,
    pub confidence: f32,
}

/// Gate / expander evidence.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GateSummary {
    pub floor_dbfs: f32,
    /// Floor between hits relative to the median hit peak (dB, negative).
    pub floor_rel_peak_db: f32,
    pub truncated_fraction: f32,
    /// Onset-to-cut time of truncated hits (ms): the gate's effective hold + release.
    pub truncation_ms: Option<f32>,
    pub likely_gated: bool,
    pub confidence: f32,
}

/// Dynamics.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DynamicsSummary {
    pub crest_db: f32,
    pub lra_db: f32,
    pub transient_to_body_db: Option<f32>,
    /// 0 = linear .. 1 = heavily compressed.
    pub comp_score: f32,
    /// Gain-reduction swing proxy (dB).
    pub gr_proxy_db: f32,
    /// Spread of hit / block levels (dB): low spread = little evidence either way.
    pub level_spread_db: f32,
    pub comp_confidence: f32,
    pub gate: Option<GateSummary>,
}

/// Drum tuning (kick, snare, toms).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DrumSummary {
    pub fundamental_hz: f32,
    /// Note name ("G#1").
    pub note: String,
    /// Pitch glide from the attack to the settled pitch (cents, positive = falls).
    pub glide_cents: f32,
    pub resonance_hz: f32,
    pub ring_t60_ms: f32,
    /// Batter click energy relative to the whole hit (dB).
    pub click_db: f32,
    pub n_hits: usize,
    pub confidence: f32,
    /// Toms stems (M082): the toms heard, low → high pitch (empty: not clustered / one stem-wide reading).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub toms: Vec<TomSummary>,
}

/// One tom clustered out of a stem that mixes several (M082).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TomSummary {
    pub fundamental_hz: f32,
    /// Note name ("C#2").
    pub note: String,
    pub n_hits: usize,
    /// Pitch scatter of its hits (cents, standard deviation).
    pub spread_cents: f32,
    /// Distance to the nearest neighbouring cluster in pooled standard deviations (0 when it is the only one).
    pub separation: f32,
    pub confidence: f32,
}

/// Drive / distortion.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DriveSummary {
    /// `clean` | `edge` | `crunch` | `high_gain`.
    pub class: String,
    /// 0 = clean .. 1 = saturated.
    pub score: f32,
    pub confidence: f32,
    /// The reading includes the harmonic slope of a single line (M081); `false`: the frame crest only (chords, a
    /// stem of several parts), which a dense or reverberant mix also raises, so it is not compared.
    #[serde(default)]
    pub line: bool,
}

/// Reverb on the source.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReverbSummary {
    pub rt60_s: f32,
    /// Octave bands: (centre Hz, RT60 s if measurable).
    pub rt60_bands: Vec<(f32, Option<f32>)>,
    pub predelay_ms: Option<f32>,
    pub direct_to_reverb_db: Option<f32>,
    pub tail_correlation: Option<f32>,
    pub confidence: f32,
}

impl ReverbSummary {
    /// RT60 of the octave band closest to `hz`.
    pub fn band_rt60(&self, hz: f32) -> Option<f32> {
        self.rt60_bands
            .iter()
            .filter(|(_, v)| v.is_some())
            .min_by(|a, b| (a.0 / hz).ln().abs().total_cmp(&(b.0 / hz).ln().abs()))
            .and_then(|x| x.1)
    }
}

/// Delay (echo) on the source.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DelaySummary {
    pub time_ms: f32,
    /// Nearest note value at the tempo ("1/8D"), when a tempo was known.
    pub note: Option<String>,
    /// Repeat-to-repeat gain (0..1).
    pub feedback: f32,
    pub first_repeat_db: f32,
    /// Repeat filtering: HF / LF relative to the mids (dB; negative = darker / thinner).
    pub repeat_hf_db: f32,
    pub repeat_lf_db: f32,
    pub confidence: f32,
}

/// Everything measured on one source.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SetupSummary {
    pub version: u32,
    /// `mix_setup::Instrument` name (`kick`, `lead_vocal`, ...).
    pub instrument: String,
    pub sample_rate: f32,
    pub duration_s: f32,
    pub gain: GainSummary,
    pub tone: ToneSummary,
    pub dynamics: DynamicsSummary,
    pub drum: Option<DrumSummary>,
    pub drive: Option<DriveSummary>,
    pub reverb: Option<ReverbSummary>,
    pub delay: Option<DelaySummary>,
    pub tempo_bpm: Option<f32>,
}

/// Dynamics of a source within one reference section (verse vs chorus compression).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SectionSetup {
    pub index: u32,
    pub label: String,
    pub start_s: f64,
    pub end_s: f64,
    pub active_rms_dbfs: f32,
    pub dynamics: DynamicsSummary,
}

/// The setup measurements of one reference stem.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StemSetup {
    pub summary: SetupSummary,
    /// Per reference section (only sections where the stem plays).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<SectionSetup>,
}

impl StemSetup {
    /// The section entry with this label (case-insensitive), if the stem plays in it.
    pub fn section(&self, label: &str) -> Option<&SectionSetup> {
        self.sections
            .iter()
            .find(|s| s.label.eq_ignore_ascii_case(label))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn band_rt60_picks_nearest_measured_band() {
        let r = ReverbSummary {
            rt60_bands: vec![(500.0, Some(1.0)), (1000.0, None), (4000.0, Some(0.5))],
            ..Default::default()
        };
        assert_eq!(r.band_rt60(600.0), Some(1.0));
        assert_eq!(r.band_rt60(3000.0), Some(0.5));
    }

    #[test]
    fn round_trips_json() {
        let s = StemSetup {
            summary: SetupSummary {
                version: SETUP_SUMMARY_VERSION,
                instrument: "kick".into(),
                drum: Some(DrumSummary {
                    fundamental_hz: 52.0,
                    note: "G#1".into(),
                    toms: vec![TomSummary {
                        fundamental_hz: 68.0,
                        n_hits: 9,
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            },
            sections: vec![SectionSetup {
                label: "Chorus".into(),
                ..Default::default()
            }],
        };
        let j = serde_json::to_string(&s).unwrap();
        let back: StemSetup = serde_json::from_str(&j).unwrap();
        assert_eq!(back, s);
        assert!(back.section("chorus").is_some());
    }
}
