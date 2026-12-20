//! Gain staging: sample peak, true peak (4× oversampled, BS.1770-style), RMS, active level, noise floor, headroom
//! and the input trim that puts the source at the preamp targets.
//!
//! - Active level: RMS over 400 ms blocks (100 ms hop) that are within 10 dB of the blocks' p95 (a relative
//!   gate like BS.1770's, unweighted), so the level is "while playing".
//! - Noise floor: 5th percentile of 50 ms block RMS, digital silence (< -140 dBFS) excluded.
//! - Recommended trim: `min(target_avg - active, target_peak - true_peak)`; `limited_by` says which bound wins.
//!   Defaults: -18 dBFS average, -6 dBFS peak (input-referred, i.e. what the WING preamp should see).

use crate::util::{amp_db, mean_sq, peak_abs, percentile, pow_db};

/// Preamp targets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GainTarget {
    pub average_dbfs: f32,
    pub peak_dbfs: f32,
}

impl Default for GainTarget {
    fn default() -> Self {
        GainTarget {
            average_dbfs: -18.0,
            peak_dbfs: -6.0,
        }
    }
}

/// Which target limits the recommended trim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrimLimit {
    Average,
    Peak,
}

/// Gain-staging measurements (all channels; levels are the max over channels).
#[derive(Clone, Debug)]
pub struct GainStaging {
    pub peak_dbfs: f32,
    pub true_peak_dbtp: f32,
    pub rms_dbfs: f32,
    pub active_rms_dbfs: f32,
    pub noise_floor_dbfs: f32,
    /// `0 - true_peak`.
    pub headroom_db: f32,
    /// Peak-to-active-RMS (dB).
    pub crest_db: f32,
    /// Active level over the noise floor (dB).
    pub signal_to_noise_db: f32,
    pub recommended_trim_db: f32,
    pub limited_by: TrimLimit,
    pub confidence: f32,
}

const TAPS_PER_PHASE: usize = 24;
const OS: usize = 4;

fn interp_filter() -> Vec<f32> {
    let n = TAPS_PER_PHASE * OS;
    let c = (n - 1) as f32 / 2.0;
    (0..n)
        .map(|i| {
            let t = (i as f32 - c) / OS as f32;
            let s = if t.abs() < 1e-6 {
                1.0
            } else {
                (std::f32::consts::PI * t).sin() / (std::f32::consts::PI * t)
            };
            let w = 0.42 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (n - 1) as f32).cos()
                + 0.08 * (4.0 * std::f32::consts::PI * i as f32 / (n - 1) as f32).cos();
            s * w
        })
        .collect()
}

/// True peak (linear) of `x`: max over the samples and the 4× oversampled signal (24-tap-per-phase
/// Blackman-windowed sinc; the phases sit at ±1/8, ±3/8 sample offsets, so all four are evaluated).
pub fn true_peak(x: &[f32]) -> f32 {
    let h = interp_filter();
    let mut tp = peak_abs(x);
    for m in 0..x.len() + TAPS_PER_PHASE {
        for p in 0..OS {
            let mut acc = 0.0f32;
            for k in 0..TAPS_PER_PHASE {
                if let Some(idx) = m.checked_sub(k) {
                    if idx < x.len() {
                        acc += x[idx] * h[k * OS + p];
                    }
                }
            }
            tp = tp.max(acc.abs());
        }
    }
    tp
}

fn block_db(x: &[f32], fs: f32, win_s: f32, hop_s: f32) -> Vec<f32> {
    let w = ((win_s * fs) as usize).max(1);
    let h = ((hop_s * fs) as usize).max(1);
    if x.len() < w {
        return vec![pow_db(mean_sq(x))];
    }
    (0..=(x.len() - w) / h)
        .map(|k| pow_db(mean_sq(&x[k * h..k * h + w])))
        .collect()
}

/// Active (gated) RMS in dBFS of `x`.
pub fn active_rms_db(x: &[f32], fs: f32) -> f32 {
    let b = block_db(x, fs, 0.4, 0.1);
    let top = percentile(&b, 0.95);
    let act: Vec<f32> = b
        .iter()
        .cloned()
        .filter(|v| *v > top - 10.0 && *v > -120.0)
        .collect();
    if act.is_empty() {
        return crate::util::DB_FLOOR;
    }
    pow_db(act.iter().map(|v| 10f32.powf(v / 10.0)).sum::<f32>() / act.len() as f32)
}

/// Noise floor (dBFS): 5th percentile of 50 ms block RMS, digital silence excluded.
pub fn noise_floor_db(x: &[f32], fs: f32) -> f32 {
    let b: Vec<f32> = block_db(x, fs, 0.05, 0.05)
        .into_iter()
        .filter(|v| *v > -140.0)
        .collect();
    if b.is_empty() {
        return crate::util::DB_FLOOR;
    }
    percentile(&b, 0.05)
}

/// Measure gain staging over `channels`.
pub fn analyse(
    channels: &[&[f32]],
    fs: f32,
    target: &GainTarget,
    bleed_factor: f32,
) -> GainStaging {
    let mut peak = 0.0f32;
    let mut tp = 0.0f32;
    let mut rms = crate::util::DB_FLOOR;
    let mut act = crate::util::DB_FLOOR;
    let mut floor = crate::util::DB_FLOOR;
    for c in channels {
        peak = peak.max(peak_abs(c));
        tp = tp.max(true_peak(c));
        rms = rms.max(pow_db(mean_sq(c)));
        act = act.max(active_rms_db(c, fs));
        floor = floor.max(noise_floor_db(c, fs));
    }
    let tp_db = amp_db(tp);
    let by_avg = target.average_dbfs - act;
    let by_peak = target.peak_dbfs - tp_db;
    let (trim, lim) = if by_avg <= by_peak {
        (by_avg, TrimLimit::Average)
    } else {
        (by_peak, TrimLimit::Peak)
    };
    let dur = channels.first().map(|c| c.len()).unwrap_or(0) as f32 / fs;
    GainStaging {
        peak_dbfs: amp_db(peak),
        true_peak_dbtp: tp_db,
        rms_dbfs: rms,
        active_rms_dbfs: act,
        noise_floor_dbfs: floor,
        headroom_db: -tp_db,
        crest_db: amp_db(peak) - act,
        signal_to_noise_db: act - floor,
        recommended_trim_db: trim,
        limited_by: lim,
        confidence: ((dur / 5.0).min(1.0) * bleed_factor).clamp(0.0, 1.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn true_peak_of_an_intersample_sine() {
        // fs/4 sine at 45° phase: samples at ±0.707, true peak 1.0.
        let x: Vec<f32> = (0..4800)
            .map(|i| (std::f32::consts::FRAC_PI_2 * i as f32 + std::f32::consts::FRAC_PI_4).sin())
            .collect();
        assert!((amp_db(peak_abs(&x)) + 3.01).abs() < 0.05);
        let tp = amp_db(true_peak(&x));
        assert!(tp.abs() < 0.2, "{tp}");
    }

    #[test]
    fn levels_floor_and_trim() {
        let fs = 48000.0;
        // 3 s of -20 dBFS-RMS sine alternating with 3 s of -70 dBFS noise (blocks straddling the edges pull the
        // gated level ~0.4 dB down, as BS.1770 gating does).
        let mut r = crate::synth::Rng::new(1);
        let mut x = Vec::new();
        for k in 0..6 {
            for i in 0..144000 {
                if k % 2 == 0 {
                    x.push(0.1414 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / fs).sin());
                } else {
                    x.push(3.16e-4 * 1.732 * r.bipolar());
                }
            }
        }
        let g = analyse(&[&x], fs, &GainTarget::default(), 1.0);
        assert!(
            (g.active_rms_dbfs + 20.0).abs() < 0.6,
            "{}",
            g.active_rms_dbfs
        );
        assert!(
            (g.noise_floor_dbfs + 70.0).abs() < 1.5,
            "{}",
            g.noise_floor_dbfs
        );
        assert!((g.peak_dbfs + 17.0).abs() < 0.1);
        // Average target -18 → +2 dB; peak target -6 → +11 dB; average wins.
        assert!((g.recommended_trim_db - 2.0).abs() < 0.6);
        assert_eq!(g.limited_by, TrimLimit::Average);
        // Spiky source: the peak bound wins.
        let mut y = x.clone();
        y[1000] = 0.9;
        let g2 = analyse(&[&y], fs, &GainTarget::default(), 1.0);
        assert_eq!(g2.limited_by, TrimLimit::Peak);
        assert!((g2.recommended_trim_db - (-6.0 - g2.true_peak_dbtp)).abs() < 1e-4);
    }
}
