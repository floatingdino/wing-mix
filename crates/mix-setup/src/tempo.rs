//! Tempo from onset-strength autocorrelation, and delay note values.
//!
//! Onset strength: half-wave-rectified rise of a 20 ms RMS envelope in dB (10 ms hop, floored 60 dB below the
//! maximum). Its autocorrelation over 0.3..1.0 s lags (60..200 BPM), weighted by a log-normal prior around
//! 120 BPM (σ = 1 octave) against octave errors, is peak-picked with parabolic refinement.

use crate::util::{parabolic, rms_env_db};

/// Detected tempo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tempo {
    pub bpm: f32,
    pub confidence: f32,
}

/// Estimate the tempo of `x` (`None` for silence / no periodicity).
pub fn estimate(x: &[f32], fs: f32) -> Option<Tempo> {
    let hop = (0.01 * fs) as usize;
    let env = rms_env_db(x, hop, (0.02 * fs) as usize);
    if env.len() < 400 {
        return None;
    }
    let mx = env.iter().cloned().fold(f32::MIN, f32::max);
    let e: Vec<f32> = env.iter().map(|v| v.max(mx - 60.0)).collect();
    let mut os: Vec<f32> = e.windows(2).map(|w| (w[1] - w[0]).max(0.0)).collect();
    let mean = os.iter().sum::<f32>() / os.len() as f32;
    os.iter_mut().for_each(|v| *v -= mean);
    let r0: f32 = os.iter().map(|v| v * v).sum();
    if r0 <= 1e-9 {
        return None;
    }
    let (lo, hi) = (30usize, 100usize);
    let ac: Vec<f32> = (0..=hi + 1)
        .map(|l| {
            if l >= os.len() {
                return 0.0;
            }
            os[..os.len() - l]
                .iter()
                .zip(&os[l..])
                .map(|(a, b)| a * b)
                .sum::<f32>()
                / r0
        })
        .collect();
    let weighted: Vec<f32> = (0..ac.len())
        .map(|l| {
            if l < lo || l > hi {
                return f32::MIN;
            }
            let bpm = 60.0 / (l as f32 * 0.01);
            let oct = (bpm / 120.0).log2();
            ac[l] * (-0.5 * oct * oct).exp()
        })
        .collect();
    let best = (lo..=hi).max_by(|&a, &b| weighted[a].total_cmp(&weighted[b]))?;
    if ac[best] <= 0.05 {
        return None;
    }
    let (lag, _) = parabolic(&ac, best);
    Some(Tempo {
        bpm: 60.0 / (lag * 0.01),
        confidence: ac[best].clamp(0.0, 1.0),
    })
}

/// Note values (fraction of a quarter note) and names.
pub const NOTE_VALUES: [(f32, &str); 12] = [
    (0.25, "1/16"),
    (1.0 / 3.0, "1/8T"),
    (0.375, "1/16D"),
    (0.5, "1/8"),
    (2.0 / 3.0, "1/4T"),
    (0.75, "1/8D"),
    (1.0, "1/4"),
    (4.0 / 3.0, "1/2T"),
    (1.5, "1/4D"),
    (2.0, "1/2"),
    (3.0, "1/2D"),
    (4.0, "1/1"),
];

/// Length of a note value (`"1/8D"`, as [`note_value`] names them) in quarter notes.
pub fn note_quarters(name: &str) -> Option<f32> {
    NOTE_VALUES
        .iter()
        .find(|(_, n)| *n == name)
        .map(|(v, _)| *v)
}

/// Milliseconds of a note value at `bpm`.
pub fn note_ms(name: &str, bpm: f32) -> Option<f32> {
    Some(note_quarters(name)? * 60_000.0 / bpm)
}

/// Nearest note value of a delay time at `bpm`: (name, quarter-note fraction, error in % of the note value).
pub fn note_value(delay_s: f32, bpm: f32) -> (&'static str, f32, f32) {
    let q = delay_s * bpm / 60.0;
    let (v, n) = NOTE_VALUES
        .iter()
        .min_by(|a, b| (q / a.0).ln().abs().total_cmp(&(q / b.0).ln().abs()))
        .copied()
        .unwrap_or((1.0, "1/4"));
    (n, v, (q / v - 1.0) * 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_track_tempo() {
        let fs = 48000.0;
        for bpm in [96.0f32, 120.0, 140.0] {
            let x = crate::synth::burst_track(fs, 20.0, 60.0 / bpm, 3);
            let t = estimate(&x, fs).unwrap();
            assert!((t.bpm - bpm).abs() / bpm < 0.015, "{bpm}: {t:?}");
        }
    }

    #[test]
    fn note_values() {
        let (n, _, e) = note_value(0.375, 120.0);
        assert_eq!(n, "1/8D");
        assert!(e.abs() < 1e-3);
        assert_eq!(note_value(0.5, 120.0).0, "1/4");
        assert_eq!(note_value(0.25, 120.0).0, "1/8");
        assert!((note_ms("1/8D", 120.0).unwrap() - 375.0).abs() < 1e-3);
        assert!(note_ms("1/7", 120.0).is_none());
    }
}
