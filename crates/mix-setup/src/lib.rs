//! mix-setup: per-instrument setup analysis (M073).
//!
//! Measures, from one isolated source (a fine reference stem, a multitrack channel or a solo capture), the
//! quantities an engineer uses to set a channel up, so the planner (M074) can compare the user's channels with the
//! reference stems. Offline, pure Rust; every input is a plain buffer (one or two channels) + sample rate + an
//! [`Instrument`] hint (parse a stem/role string with [`Instrument::from_role`]).
//!
//! | module | measures |
//! |---|---|
//! | [`onsets`] | per-hit onset segmentation (peak-follower rise detector) |
//! | [`drums`] | kick/tom/snare fundamental + glide, dominant resonance and its ring time, batter click, hit consistency, tom intervals; note names ([`notes`]) |
//! | [`tone`] | long-term spectrum (1/6-oct + 1/3-oct), difference to a prior or another source, parametric-EQ fit ([`eqfit`]) |
//! | [`dynamics`] | crest, loudness range, transient-to-body, compression proxy, gate/expander evidence |
//! | [`gain`] | peak, true peak, RMS, active level, noise floor, headroom, recommended input trim |
//! | [`drive`] | harmonic slope, odd/even balance, crest, sustain, flatness → clean / edge / crunch / high-gain + score |
//! | [`space`] | RT60 (Schroeder, octave bands), pre-delay, direct-to-reverb, tail width; delay time/feedback/filtering |
//! | [`tempo`] | tempo from onset-strength autocorrelation, delay note values |
//!
//! Every measurement carries a `confidence` in 0..1 from the amount of material used (hits, notes, seconds) and,
//! when the caller knows it (M072 stem bleed), the bleed level ([`SetupOptions::bleed_db`]).
//! [`analyse`] runs the measurements relevant to the instrument and returns a [`SetupReport`].
//! [`summary`] (M074) turns a report into the serialisable `mix_core::setup::SetupSummary` that reference stems store
//! and the setup-feedback engine compares.
//! [`synth`] holds the deterministic test signals (kick/tom/snare hits, plucked notes, reverb and delay tails) used
//! by the ground-truth tests and benches.

pub mod drive;
pub mod drums;
pub mod dynamics;
pub mod eqfit;
pub mod gain;
pub mod notes;
pub mod onsets;
pub mod space;
pub mod summary;
pub mod synth;
pub mod tempo;
pub mod tone;
pub mod util;

/// Instrument hint: selects search ranges (drum pitch), which measurements run, and the tone prior.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Instrument {
    Kick,
    Snare,
    Tom,
    FloorTom,
    HiHat,
    Cymbals,
    Overheads,
    Room,
    Bass,
    ElectricGuitar,
    AcousticGuitar,
    LeadVocal,
    BackingVocal,
    Piano,
    Keys,
    Other,
}

impl Instrument {
    /// Parse a stem/role/channel name ("kick", "toms", "lead_vocal", "bgv", "gtr", "keys", ...). Unknown → `Other`.
    pub fn from_role(role: &str) -> Instrument {
        let r = role.to_ascii_lowercase().replace(['-', ' '], "_");
        let has = |k: &str| r.contains(k);
        if has("kick") || r == "bd" || has("kik") {
            Instrument::Kick
        } else if has("snare") || r == "sn" {
            Instrument::Snare
        } else if has("floor") {
            Instrument::FloorTom
        } else if has("tom") {
            Instrument::Tom
        } else if has("hihat") || has("hi_hat") || r == "hh" || r.starts_with("hat") {
            Instrument::HiHat
        } else if has("cymbal") || has("ride") || has("crash") {
            Instrument::Cymbals
        } else if has("overhead") || r == "oh" || r.starts_with("oh_") {
            Instrument::Overheads
        } else if has("room") || has("ambience") {
            Instrument::Room
        } else if has("bass") {
            Instrument::Bass
        } else if has("acoustic") || r == "ag" || has("ac_gtr") {
            Instrument::AcousticGuitar
        } else if has("guitar") || has("gtr") {
            Instrument::ElectricGuitar
        } else if has("backing") || has("bgv") || has("bv") || has("harmony") || has("choir") {
            Instrument::BackingVocal
        } else if has("vocal") || has("vox") || has("voice") || has("singer") {
            Instrument::LeadVocal
        } else if has("piano") {
            Instrument::Piano
        } else if has("key") || has("synth") || has("organ") || has("rhodes") {
            Instrument::Keys
        } else {
            Instrument::Other
        }
    }

    /// Pitched drum (kick, snare, toms): drum tuning analysis applies.
    pub fn is_drum(self) -> bool {
        matches!(
            self,
            Instrument::Kick | Instrument::Snare | Instrument::Tom | Instrument::FloorTom
        )
    }

    /// Percussive source (onset-segmented dynamics, gate evidence).
    pub fn is_percussive(self) -> bool {
        self.is_drum()
            || matches!(
                self,
                Instrument::HiHat | Instrument::Cymbals | Instrument::Overheads
            )
    }

    /// Sources where drive/distortion is a setup decision.
    pub fn has_drive(self) -> bool {
        matches!(
            self,
            Instrument::ElectricGuitar
                | Instrument::Bass
                | Instrument::LeadVocal
                | Instrument::BackingVocal
                | Instrument::Keys
        )
    }

    /// Rough useful range (Hz) used for the default tone prior (mirrors data/knowledge/sources.toml useful_range_hz).
    pub fn useful_range_hz(self) -> (f32, f32) {
        match self {
            Instrument::Kick => (30.0, 10000.0),
            Instrument::Snare => (80.0, 16000.0),
            Instrument::Tom => (60.0, 12000.0),
            Instrument::FloorTom => (40.0, 10000.0),
            Instrument::HiHat | Instrument::Cymbals => (300.0, 20000.0),
            Instrument::Overheads | Instrument::Room => (60.0, 20000.0),
            Instrument::Bass => (35.0, 6000.0),
            Instrument::ElectricGuitar => (80.0, 8000.0),
            Instrument::AcousticGuitar => (80.0, 16000.0),
            Instrument::LeadVocal | Instrument::BackingVocal => (90.0, 16000.0),
            Instrument::Piano | Instrument::Keys => (40.0, 16000.0),
            Instrument::Other => (30.0, 18000.0),
        }
    }
}

/// Caller options shared by the measurements.
#[derive(Clone, Debug, Default)]
pub struct SetupOptions {
    /// Song tempo if known (else detected for delay note values).
    pub tempo_bpm: Option<f32>,
    /// Bleed level of the source relative to its own content (dB, e.g. -30 from M072's stem sidecar); lowers
    /// every confidence (0 dB bleed → no confidence, ≤ -30 dB → unaffected).
    pub bleed_db: Option<f32>,
    /// Gain-staging targets at the preamp.
    pub gain_target: gain::GainTarget,
    /// Tone target curve (1/6-oct, [`tone::ltas_centres`] layout); `None` → the instrument's default prior.
    pub tone_target: Option<Vec<f32>>,
}

impl SetupOptions {
    /// Confidence multiplier from the bleed estimate.
    pub fn bleed_factor(&self) -> f32 {
        bleed_factor(self.bleed_db)
    }
}

/// Confidence multiplier for a bleed level (dB relative to the source): 1 at ≤ -30 dB, 0 at ≥ -6 dB.
pub fn bleed_factor(bleed_db: Option<f32>) -> f32 {
    match bleed_db {
        None => 1.0,
        Some(b) => ((-b - 6.0) / 24.0).clamp(0.0, 1.0),
    }
}

/// Everything measured for one source.
#[derive(Clone, Debug)]
pub struct SetupReport {
    pub instrument: Instrument,
    pub sample_rate: f32,
    pub duration_s: f32,
    pub gain: gain::GainStaging,
    pub dynamics: dynamics::DynamicsReport,
    pub tone: tone::ToneReport,
    /// Drum tuning (kick/snare/toms with enough hits).
    pub drum: Option<drums::DrumReport>,
    /// Drive (guitars, bass, vocals, keys).
    pub drive: Option<drive::DriveReport>,
    pub reverb: Option<space::ReverbReport>,
    pub delay: Option<space::DelayReport>,
    pub tempo: Option<tempo::Tempo>,
}

/// Run every measurement relevant to `instrument` on `channels` (1 = mono, 2 = stereo; all the same length).
pub fn analyse(
    channels: &[&[f32]],
    sample_rate: f32,
    instrument: Instrument,
    opts: &SetupOptions,
) -> SetupReport {
    let x = util::mono(channels);
    let bf = opts.bleed_factor();
    let hits = onsets::detect(
        &x,
        sample_rate,
        &onsets::OnsetParams::for_instrument(instrument),
    );
    let gain = gain::analyse(channels, sample_rate, &opts.gain_target, bf);
    let dynamics = dynamics::analyse(&x, sample_rate, &hits, bf);
    let target = opts
        .tone_target
        .clone()
        .unwrap_or_else(|| tone::prior(instrument));
    let tone = tone::analyse(&x, sample_rate, &target, bf);
    let drum = if instrument.is_drum() {
        drums::analyse(&x, sample_rate, instrument, &hits, bf)
    } else {
        None
    };
    let reverb = space::reverb(channels, sample_rate, &hits, bf);
    let tempo = match opts.tempo_bpm {
        Some(b) => Some(tempo::Tempo {
            bpm: b,
            confidence: 1.0,
        }),
        None => tempo::estimate(&x, sample_rate),
    };
    let delay = space::delay(&x, sample_rate, tempo.map(|t| t.bpm), bf);
    // Drive on the de-delayed source: echoes overlapping the next notes read as harmonic density and sustain.
    let drive = if instrument.has_drive() {
        let dry = delay
            .as_ref()
            .map(|d| space::remove_delay(&x, sample_rate, d));
        Some(drive::analyse_for(
            dry.as_deref().unwrap_or(&x),
            sample_rate,
            bf,
            instrument == Instrument::Bass,
        ))
    } else {
        None
    };
    SetupReport {
        instrument,
        sample_rate,
        duration_s: x.len() as f32 / sample_rate,
        gain,
        dynamics,
        tone,
        drum,
        drive,
        reverb,
        delay,
        tempo,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_parse() {
        assert_eq!(Instrument::from_role("Kick In"), Instrument::Kick);
        assert_eq!(Instrument::from_role("toms"), Instrument::Tom);
        assert_eq!(Instrument::from_role("floor_tom"), Instrument::FloorTom);
        assert_eq!(Instrument::from_role("lead_vocal"), Instrument::LeadVocal);
        assert_eq!(
            Instrument::from_role("backing_vocals"),
            Instrument::BackingVocal
        );
        assert_eq!(Instrument::from_role("bass"), Instrument::Bass);
        assert_eq!(Instrument::from_role("guitar"), Instrument::ElectricGuitar);
        assert_eq!(Instrument::from_role("piano"), Instrument::Piano);
        assert_eq!(Instrument::from_role("cymbals"), Instrument::Cymbals);
        assert_eq!(Instrument::from_role("whatever"), Instrument::Other);
        assert!((bleed_factor(Some(-40.0)) - 1.0).abs() < 1e-6);
        assert!(bleed_factor(Some(-6.0)) < 1e-6);
    }

    #[test]
    fn analyse_runs_on_a_kick_track() {
        let fs = 48000.0;
        let x = synth::drum_track(&synth::DrumSpec::kick(55.0), fs, 6.0, 0.5, 1);
        let r = analyse(&[&x], fs, Instrument::Kick, &SetupOptions::default());
        let d = r.drum.expect("drum report");
        assert!(
            (d.fundamental_hz - 55.0).abs() / 55.0 < 0.03,
            "{}",
            d.fundamental_hz
        );
        assert!(r.gain.peak_dbfs < 0.5);
        assert!(r.drive.is_none());
        assert!(r.delay.is_none(), "{:?}", r.delay);
        let t = r.tempo.expect("tempo");
        assert!((t.bpm - 120.0).abs() < 2.0, "{t:?}");
    }

    #[test]
    fn analyse_guitar_with_delay() {
        let fs = 48000.0;
        let dry = synth::riff(&[110.0, 146.8, 196.0, 164.8], fs, 10.0, 1.0, 1.5, 4);
        let y = synth::feedback_delay(&dry, fs, 0.375, 0.5, 0.4, Some(4000.0));
        let opts = SetupOptions {
            tempo_bpm: Some(120.0),
            ..SetupOptions::default()
        };
        let r = analyse(&[&y], fs, Instrument::from_role("gtr"), &opts);
        let d = r.delay.expect("delay");
        assert!((d.time_ms - 375.0).abs() < 2.0, "{d:?}");
        assert_eq!(d.note.unwrap().0, "1/8D");
        let dr = r.drive.unwrap();
        assert_eq!(dr.class, drive::DriveClass::Clean, "{dr:?}");
        assert!(r.gain.recommended_trim_db.is_finite());
    }
}
