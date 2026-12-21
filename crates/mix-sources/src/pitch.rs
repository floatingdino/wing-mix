//! Pitch and activity cues of one channel (M079): how often a single clear pitch is present, where it lies, and
//! how much of the capture the source is actually playing or singing.
//!
//! The spectrum alone cannot tell a full-range keyboard from a bass: both put most of their energy below 500 Hz
//! (M076: the unnamed keys channels 28/29 of the live fixture were read as bass DI). A bass line is
//! **monophonic**: almost every frame has one clear period (YIN aperiodicity well under 0.2) at 30-250 Hz. Chords
//! are not: a keyboard comping in the same register has a clear single period in only a third of its frames.
//! The same tracker says when a vocal mic is **singing** (voiced and near its own loud level) rather than hearing
//! the band, which is what lead vs backing needs ([`crate::ensemble`]).
//!
//! Method: the capture is low-passed (windowed-sinc, 2.4 kHz) and decimated to about 6 kHz, cut into 0.5 s
//! windows (RMS level each), and YIN (cumulative-mean normalised difference, threshold 0.15, 35-900 Hz) runs on two
//! 70 ms frames per window. Long captures are subsampled to at most [`MAX_WINDOWS`] windows spread evenly over
//! the capture (fractions and percentiles barely change; cost stays bounded: ~0.1 s for a 5-minute channel in a
//! release build).

use serde::{Deserialize, Serialize};

/// Analysis window (s) for levels and the sung fraction.
pub const WINDOW_S: f32 = 0.5;
/// At most this many windows are analysed (evenly spread).
pub const MAX_WINDOWS: usize = 600;
/// YIN frames per window.
const FRAMES_PER_WINDOW: usize = 2;
/// A frame is voiced (one clear period) below this aperiodicity.
pub const VOICED_APERIODICITY: f32 = 0.2;
/// Pitch search range (Hz).
pub const F0_MIN_HZ: f32 = 35.0;
pub const F0_MAX_HZ: f32 = 900.0;
/// A window counts as active (the source playing, not its bleed) within this of the channel's p95 level (dB).
pub const ACTIVE_BELOW_P95_DB: f32 = 15.0;
/// A window counts as sung (vocal mics) within this of the p95 level and with most frames voiced (dB).
pub const SUNG_BELOW_P95_DB: f32 = 12.0;
/// Windows quieter than this (dBFS) are never active.
const FLOOR_DBFS: f32 = -70.0;
/// Target sample rate of the decimated signal (Hz).
const TARGET_FS: f32 = 6000.0;
/// Low-pass corner before decimation (Hz).
const LP_HZ: f32 = 2400.0;
/// YIN integration length (s).
const YIN_W_S: f32 = 0.067;
/// YIN absolute threshold (first dip below it wins, else the global minimum).
const YIN_THRESHOLD: f32 = 0.15;

/// Pitch / activity statistics of one capture.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PitchStats {
    /// Share of the active frames with one clear period (aperiodicity < [`VOICED_APERIODICITY`]), 0..1.
    /// Monophonic sources (bass, voice, a single-note line) ~0.7-1; chords and noise ~0-0.45.
    pub voiced_fraction: f32,
    /// Median YIN aperiodicity of the active frames (0 = perfectly periodic, 1 = noise).
    pub aperiodicity_p50: f32,
    /// Pitch percentiles of the voiced frames (Hz; 0 when there are none).
    pub f0_p10_hz: f32,
    pub f0_p50_hz: f32,
    pub f0_p90_hz: f32,
    /// Share of all windows that are active (within [`ACTIVE_BELOW_P95_DB`] of p95).
    pub active_fraction: f32,
    /// Share of all windows that are sung/played as a pitched line: within [`SUNG_BELOW_P95_DB`] of p95 and most
    /// frames voiced. For vocal mics: how much of the capture the singer sings.
    pub sung_fraction: f32,
    /// Window level percentiles (RMS dBFS).
    pub level_p50_dbfs: f32,
    pub level_p90_dbfs: f32,
    pub level_p95_dbfs: f32,
    /// Windows analysed.
    pub windows: u32,
}

impl PitchStats {
    /// One strip's cues over several captures (the songs of a show, M081): shares, pitches and levels weighted by
    /// each capture's windows. `None` when there is nothing to pool.
    pub fn pool(stats: &[&PitchStats]) -> Option<PitchStats> {
        let n: u32 = stats.iter().map(|p| p.windows).sum();
        if n == 0 {
            return stats.first().map(|p| (*p).clone());
        }
        let w = |f: &dyn Fn(&PitchStats) -> f32| {
            stats.iter().map(|p| f(p) * p.windows as f32).sum::<f32>() / n as f32
        };
        // pitches only over the captures that had voiced frames
        let voiced: Vec<&&PitchStats> = stats.iter().filter(|p| p.f0_p50_hz > 0.0).collect();
        let nv: f32 = voiced.iter().map(|p| p.windows as f32).sum();
        let wv = |f: &dyn Fn(&PitchStats) -> f32| {
            if nv > 0.0 {
                voiced.iter().map(|p| f(p) * p.windows as f32).sum::<f32>() / nv
            } else {
                0.0
            }
        };
        Some(PitchStats {
            voiced_fraction: w(&|p| p.voiced_fraction),
            aperiodicity_p50: w(&|p| p.aperiodicity_p50),
            f0_p10_hz: wv(&|p| p.f0_p10_hz),
            f0_p50_hz: wv(&|p| p.f0_p50_hz),
            f0_p90_hz: wv(&|p| p.f0_p90_hz),
            active_fraction: w(&|p| p.active_fraction),
            sung_fraction: w(&|p| p.sung_fraction),
            level_p50_dbfs: w(&|p| p.level_p50_dbfs),
            level_p90_dbfs: w(&|p| p.level_p90_dbfs),
            level_p95_dbfs: w(&|p| p.level_p95_dbfs),
            windows: n,
        })
    }

    /// Chords or noise rather than a single line: few voiced frames and a high median aperiodicity.
    pub fn polyphonic(&self) -> bool {
        self.windows >= 4 && self.voiced_fraction < 0.5 && self.aperiodicity_p50 > 0.2
    }
}

/// Windowed-sinc low-pass + decimation to about [`TARGET_FS`]. Returns (signal, its sample rate).
fn decimate(x: &[f32], sample_rate: u32) -> (Vec<f32>, f32) {
    let factor = ((sample_rate as f32 / TARGET_FS).round() as usize).max(1);
    let fs = sample_rate as f32 / factor as f32;
    if factor == 1 {
        return (x.to_vec(), fs);
    }
    let fc = LP_HZ / sample_rate as f32;
    let n = 8 * factor + 1;
    let h = n / 2;
    let pi = std::f32::consts::PI;
    let taps: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 - h as f32;
            let s = if t == 0.0 {
                2.0 * fc
            } else {
                (2.0 * pi * fc * t).sin() / (pi * t)
            };
            s * (0.54 - 0.46 * (2.0 * pi * i as f32 / (n - 1) as f32).cos())
        })
        .collect();
    let mut out = Vec::with_capacity(x.len() / factor + 1);
    let mut i = h;
    while i + h < x.len() {
        let seg = &x[i - h..=i + h];
        out.push(seg.iter().zip(&taps).map(|(a, b)| a * b).sum());
        i += factor;
    }
    (out, fs)
}

/// YIN on `x[..w + max_lag]`: (aperiodicity, f0 Hz).
fn yin(x: &[f32], w: usize, min_lag: usize, max_lag: usize, fs: f32, d: &mut [f32]) -> (f32, f32) {
    let mut cum = 0.0f32;
    let mut best = (1.0f32, 0usize);
    for tau in 1..=max_lag {
        let mut s = 0.0f32;
        for j in 0..w {
            let e = x[j] - x[j + tau];
            s += e * e;
        }
        cum += s;
        d[tau] = if cum > 1e-20 {
            s * tau as f32 / cum
        } else {
            1.0
        };
    }
    for tau in min_lag..max_lag {
        let v = d[tau];
        if v < YIN_THRESHOLD && v <= d[tau + 1] {
            best = (v, tau);
            break;
        }
        if v < best.0 {
            best = (v, tau);
        }
    }
    if best.1 == 0 {
        return (1.0, 0.0);
    }
    // parabolic interpolation of the dip
    let t = best.1;
    let (a, b, c) = (d[t - 1], d[t], d[t + 1]);
    let den = a - 2.0 * b + c;
    let off = if den.abs() > 1e-9 {
        (0.5 * (a - c) / den).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    (best.0.clamp(0.0, 1.0), fs / (t as f32 + off))
}

fn pct(sorted: &[f32], p: f32) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted[((sorted.len() - 1) as f32 * p).round() as usize]
}

/// Pitch and activity statistics of a mono capture (`None` when it is shorter than two windows).
pub fn pitch_stats(samples: &[f32], sample_rate: u32) -> Option<PitchStats> {
    let (x, fs) = decimate(samples, sample_rate);
    let win = (fs * WINDOW_S) as usize;
    let w = (fs * YIN_W_S) as usize;
    let min_lag = ((fs / F0_MAX_HZ).floor() as usize).max(2);
    let max_lag = (fs / F0_MIN_HZ).ceil() as usize;
    let need = w + max_lag + 2;
    if win < need || x.len() < 2 * win {
        return None;
    }
    let n_win = x.len() / win;
    let step = n_win.div_ceil(MAX_WINDOWS).max(1);
    let idx: Vec<usize> = (0..n_win).step_by(step).collect();
    let levels: Vec<f32> = idx
        .iter()
        .map(|&k| {
            let s = &x[k * win..(k + 1) * win];
            let ms = s.iter().map(|v| v * v).sum::<f32>() / win as f32;
            10.0 * (ms + 1e-14).log10()
        })
        .collect();
    let mut sorted = levels.clone();
    sorted.sort_by(f32::total_cmp);
    let p95 = pct(&sorted, 0.95);
    let mut d = vec![1.0f32; max_lag + 1];
    let (mut ap_active, mut f0s) = (Vec::new(), Vec::new());
    let (mut voiced_active, mut active, mut sung) = (0usize, 0usize, 0usize);
    for (&k, &l) in idx.iter().zip(&levels) {
        let is_active = l > FLOOR_DBFS && l >= p95 - ACTIVE_BELOW_P95_DB;
        if !is_active {
            continue;
        }
        active += 1;
        let mut nv = 0;
        for j in 0..FRAMES_PER_WINDOW {
            let o = k * win + j * (win / FRAMES_PER_WINDOW);
            if o + need > x.len() {
                continue;
            }
            let (ap, f0) = yin(&x[o..o + need], w, min_lag, max_lag, fs, &mut d);
            ap_active.push(ap);
            if ap < VOICED_APERIODICITY && (F0_MIN_HZ..=F0_MAX_HZ).contains(&f0) {
                nv += 1;
                voiced_active += 1;
                f0s.push(f0);
            }
        }
        if l >= p95 - SUNG_BELOW_P95_DB && 2 * nv >= FRAMES_PER_WINDOW {
            sung += 1;
        }
    }
    ap_active.sort_by(f32::total_cmp);
    f0s.sort_by(f32::total_cmp);
    let n = idx.len() as f32;
    Some(PitchStats {
        voiced_fraction: voiced_active as f32 / ap_active.len().max(1) as f32,
        aperiodicity_p50: if ap_active.is_empty() {
            1.0
        } else {
            pct(&ap_active, 0.5)
        },
        f0_p10_hz: pct(&f0s, 0.1),
        f0_p50_hz: pct(&f0s, 0.5),
        f0_p90_hz: pct(&f0s, 0.9),
        active_fraction: active as f32 / n,
        sung_fraction: sung as f32 / n,
        level_p50_dbfs: pct(&sorted, 0.5),
        level_p90_dbfs: pct(&sorted, 0.9),
        level_p95_dbfs: p95,
        windows: idx.len() as u32,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const SR: u32 = 48_000;

    /// Sawtooth-ish note (a few harmonics) at `f0`.
    pub(crate) fn note(f0: f32, n: usize, amp: f32) -> impl Iterator<Item = f32> {
        (0..n).map(move |i| {
            let t = i as f32 / SR as f32;
            (1..=6)
                .map(|h| (2.0 * std::f32::consts::PI * f0 * h as f32 * t).sin() / h as f32)
                .sum::<f32>()
                * amp
        })
    }

    /// A bass line: one note at a time, 40-110 Hz.
    pub(crate) fn bass_line(seconds: f32) -> Vec<f32> {
        let notes = [41.2, 55.0, 61.7, 73.4, 82.4, 98.0, 110.0, 65.4];
        let per = (SR as f32 * 0.5) as usize;
        let n = (seconds * SR as f32) as usize;
        let mut out = Vec::with_capacity(n);
        let mut k = 0;
        while out.len() < n {
            out.extend(note(notes[k % notes.len()], per, 0.2));
            k += 1;
        }
        out.truncate(n);
        out
    }

    /// Keys comping: four-note voicings spanning 65-400 Hz, changing every second. Piano-like: each note a little
    /// detuned (a few cents, as an equal-tempered, stretched-tuned instrument is) with slightly stretched
    /// partials, so the chord has no common short period.
    pub(crate) fn chords(seconds: f32) -> Vec<f32> {
        let chords: [&[f32]; 4] = [
            &[65.4, 196.0, 246.9, 329.6],
            &[87.3, 220.0, 261.6, 392.0],
            &[98.0, 233.1, 293.7, 349.2],
            &[73.4, 220.0, 277.2, 349.2],
        ];
        let cents = [-7.0f32, 4.0, -3.0, 8.0];
        let per = SR as usize;
        let n = (seconds * SR as f32) as usize;
        let mut out = vec![0.0f32; n];
        for (k, chunk) in out.chunks_mut(per).enumerate() {
            for (j, &f) in chords[k % chords.len()].iter().enumerate() {
                let f = f * (cents[j] / 1200.0).exp2();
                for (i, o) in chunk.iter_mut().enumerate() {
                    let t = i as f32 / SR as f32;
                    let env = (-t * 1.5).exp();
                    *o += (1..=6)
                        .map(|h| {
                            let h = h as f32;
                            let fh = f * h * (1.0 + 0.0008 * h * h).sqrt();
                            (2.0 * std::f32::consts::PI * fh * t).sin() / h
                        })
                        .sum::<f32>()
                        * 0.06
                        * env;
                }
            }
        }
        out
    }

    #[test]
    fn a_bass_line_is_monophonic_and_low() {
        let p = pitch_stats(&bass_line(6.0), SR).unwrap();
        assert!(p.voiced_fraction > 0.8, "{p:?}");
        assert!(!p.polyphonic());
        assert!((35.0..130.0).contains(&p.f0_p50_hz), "{p:?}");
        assert!(p.active_fraction > 0.9);
    }

    #[test]
    fn chords_are_polyphonic() {
        let p = pitch_stats(&chords(6.0), SR).unwrap();
        assert!(p.polyphonic(), "{p:?}");
    }

    #[test]
    fn sung_fraction_counts_only_the_phrases() {
        // 2 s of singing (220 Hz), 2 s of quiet bleed (noise 25 dB down), repeated: about half is sung
        let mut x = Vec::new();
        let mut seed = 1u32;
        for _ in 0..3 {
            x.extend(note(220.0, 2 * SR as usize, 0.2));
            x.extend((0..2 * SR as usize).map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed as f32 / u32::MAX as f32 - 0.5) * 0.02
            }));
        }
        let p = pitch_stats(&x, SR).unwrap();
        assert!((0.4..0.6).contains(&p.sung_fraction), "{p:?}");
        assert!((200.0..240.0).contains(&p.f0_p50_hz), "{p:?}");
    }

    #[test]
    fn too_short_or_silent() {
        assert!(pitch_stats(&[0.0; 1000], SR).is_none());
        let p = pitch_stats(&vec![0.0; 3 * SR as usize], SR).unwrap();
        assert_eq!(p.sung_fraction, 0.0);
        assert_eq!(p.active_fraction, 0.0);
    }

    #[test]
    fn long_captures_are_subsampled() {
        let chunk = bass_line(4.0);
        let long: Vec<f32> = chunk
            .iter()
            .copied()
            .cycle()
            .take(310 * SR as usize)
            .collect();
        let p = pitch_stats(&long, SR).unwrap();
        assert!(p.windows as usize <= MAX_WINDOWS);
        assert!(p.voiced_fraction > 0.8);
    }
}
