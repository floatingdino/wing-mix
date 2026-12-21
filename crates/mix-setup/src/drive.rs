//! Drive / distortion estimate (guitars, bass; measured on vocals and keys too).
//!
//! Features (active frames of 4096 samples, hop 2048, within 30 dB of the loudest):
//! - **Harmonic slope** (dB/oct): on pitched frames (McLeod NSDF clarity > 0.8, f0 40..1000 Hz), harmonic levels
//!   `h_k` (max power within ±3 % of `k·f0`, k ≤ 20, below 10 kHz) regressed on `log2 k`. Clean strings/voices
//!   fall ~9-15 dB/oct; clipping flattens the series towards a square wave's -6 dB/oct and beyond.
//! - **Odd/even** (dB): mean odd (3,5,7,9) minus mean even (2,4,6,8) harmonic level; symmetric clipping
//!   (tanh, most pedals/amps driven hard) favours odd harmonics.
//! - **Frame crest** (dB): peak over RMS per frame; clipping squares the waveform off.
//! - **Sustain drop** (dB): level fall from each note's peak to 400 ms later (20 ms RMS), median; saturation
//!   compresses decays.
//! - **Spectral flatness** (dB, 100 Hz..8 kHz per frame, median) and **HF extension** (95 % energy roll-off).
//!
//! **Score (M081, calibrated on real material).** The harmonic slope of a single line (scored only when at least
//! [`LINE_SHARE`] of the active frames are pitched: chords and strums give the tracker a wrong series) maps
//! [`SLOPE_CLEAN`]..[`SLOPE_DRIVEN`] (-12..-4 dB/oct) to 0..1, the frame crest [`CREST_CLEAN_DB`]..
//! [`CREST_DRIVEN_DB`] (7..3 dB) to 0..1 (not for a bass: its fundamental-dominated waveform has a low crest
//! either way); the score is their mean. Classes ([`class_of`]): < 0.2 clean, < 0.4 edge of breakup, < 0.65
//! crunch, else high gain. On the live fixture (docs/milestones/setup-feedback.md, M081) the one driven channel
//! (a guitar modeler: -2..-3 dB/oct, 6 dB crest) reads crunch (0.59-0.64), raw vocal mics, the bass DI and amp,
//! the acoustic and the keys clean (0-0.18); tanh-driven synthetic plucks read clean / edge / crunch at gain 0 /
//! 6 / 30. Sustain drop (0-7 dB on every real source), flatness (-18..-53 dB on clean mics) and odd/even (raw or
//! around the slope: the wrong sign on the driven channel) read "driven" on clean real sources, so they are
//! measured and reported but not scored. A reading from the crest alone ([`DriveReport::line`] false) is weaker
//! (confidence × 0.6) and not compared by setup feedback.

use crate::util::{amp_db, hann, linreg, mean_sq, median, peak_abs, pow_db, Autocorr, Fft};

const FRAME: usize = 4096;

/// Drive class.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DriveClass {
    Clean,
    EdgeOfBreakup,
    Crunch,
    HighGain,
}

/// Drive measurements.
#[derive(Clone, Debug)]
pub struct DriveReport {
    pub class: DriveClass,
    /// 0 = clean .. 1 = saturated.
    pub score: f32,
    pub harmonic_slope_db_per_oct: Option<f32>,
    pub odd_even_db: Option<f32>,
    /// Odd minus even harmonics around the fitted harmonic slope (dB, median over pitched frames; M081): symmetric
    /// clipping lifts the odd ones above the series' trend, a clean string/voice sits near 0.
    pub odd_even_resid_db: Option<f32>,
    /// Share of the active frames that are pitched (one clear period; chords and noise are not).
    pub pitched_share: f32,
    /// The harmonic slope of a single line was scored (pitched share ≥ [`LINE_SHARE`]).
    pub line: bool,
    pub frame_crest_db: f32,
    pub sustain_drop_db: Option<f32>,
    pub flatness_db: f32,
    pub rolloff_hz: f32,
    /// Pitched frames used for the harmonic features.
    pub n_pitched: usize,
    pub confidence: f32,
}

/// McLeod NSDF pitch of `x`: (f0, clarity).
pub fn nsdf_pitch(x: &[f32], fs: f32, fmin: f32, fmax: f32) -> Option<(f32, f32)> {
    let mut ac = Autocorr::new(x.len(), (fs / fmin) as usize + 1);
    nsdf_pitch_with(&mut ac, x, fs, fmin, fmax)
}

fn nsdf_pitch_with(
    ac: &mut Autocorr,
    x: &[f32],
    fs: f32,
    fmin: f32,
    fmax: f32,
) -> Option<(f32, f32)> {
    let n = x.len();
    let tmax = ((fs / fmin) as usize).min(n / 2);
    let tmin = ((fs / fmax) as usize).max(2);
    if tmax <= tmin + 2 {
        return None;
    }
    let mut cum = vec![0.0f32; n + 1];
    for i in 0..n {
        cum[i + 1] = cum[i] + x[i] * x[i];
    }
    let r = ac.run(x, tmax);
    let nsdf: Vec<f32> = (0..=tmax)
        .map(|t| {
            let m = cum[n - t] + (cum[n] - cum[t]);
            if m > 0.0 {
                2.0 * r[t] / m
            } else {
                0.0
            }
        })
        .collect();
    // Key maxima: highest point between positive-going and negative-going zero crossings.
    let mut peaks: Vec<usize> = Vec::new();
    let mut t = 1;
    while t < tmax && nsdf[t] > 0.0 {
        t += 1;
    }
    while t < tmax {
        while t < tmax && nsdf[t] <= 0.0 {
            t += 1;
        }
        let mut best = t;
        while t < tmax && nsdf[t] > 0.0 {
            if nsdf[t] > nsdf[best] {
                best = t;
            }
            t += 1;
        }
        if best >= tmin && best < tmax {
            peaks.push(best);
        }
    }
    let mx = peaks.iter().map(|&p| nsdf[p]).fold(0.0f32, f32::max);
    let p = *peaks.iter().find(|&&p| nsdf[p] >= 0.9 * mx)?;
    let (fp, v) = crate::util::parabolic(&nsdf, p);
    Some((fs / fp, v))
}

/// The class of a drive score (< 0.2 clean, < 0.4 edge of breakup, < 0.65 crunch, else high gain).
pub fn class_of(score: f32) -> DriveClass {
    if score < 0.2 {
        DriveClass::Clean
    } else if score < 0.4 {
        DriveClass::EdgeOfBreakup
    } else if score < 0.65 {
        DriveClass::Crunch
    } else {
        DriveClass::HighGain
    }
}

fn sub(v: f32, zero: f32, one: f32) -> f32 {
    ((v - zero) / (one - zero)).clamp(0.0, 1.0)
}

/// Harmonic slope (dB/oct) scored 0 (clean) .. 1 (driven), M081.
pub const SLOPE_CLEAN: f32 = -12.0;
pub const SLOPE_DRIVEN: f32 = -4.0;
/// Frame crest (dB) scored 0 (clean) .. 1 (driven), M081.
pub const CREST_CLEAN_DB: f32 = 7.0;
pub const CREST_DRIVEN_DB: f32 = 3.0;
/// The slope counts only for a single line: at least this share of the active frames pitched (chords and strums
/// give the pitch tracker a wrong series: an acoustic guitar read -0.3 dB/oct at 20 % pitched).
pub const LINE_SHARE: f32 = 0.5;

/// Analyse mono `x` (a guitar-like source: see [`analyse_for`]).
pub fn analyse(x: &[f32], fs: f32, bleed_factor: f32) -> DriveReport {
    analyse_for(x, fs, bleed_factor, false)
}

/// Analyse mono `x`; `bass`: the frame crest is not scored (a bass's waveform is fundamental-dominated, its crest
/// is low whether it is driven or not: 4.5-6.6 dB on the reference bass stems), only the harmonic slope.
pub fn analyse_for(x: &[f32], fs: f32, bleed_factor: f32, bass: bool) -> DriveReport {
    let crest_counts = !bass;
    let hop = FRAME / 2;
    let nfft = 16384;
    let mut fft = Fft::new(nfft);
    let win = hann(FRAME);
    let df = fs / nfft as f32;
    let starts: Vec<usize> = if x.len() < FRAME {
        vec![]
    } else {
        (0..=(x.len() - FRAME) / hop).map(|k| k * hop).collect()
    };
    let lv: Vec<f32> = starts
        .iter()
        .map(|&s| pow_db(mean_sq(&x[s..s + FRAME])))
        .collect();
    let top = lv.iter().cloned().fold(f32::MIN, f32::max);
    let mut slopes = Vec::new();
    let mut oe = Vec::new();
    let mut oe_resid = Vec::new();
    let mut n_active = 0usize;
    let mut crest = Vec::new();
    let mut flat = Vec::new();
    let mut roll = Vec::new();
    let mut p = Vec::new();
    let mut acor = Autocorr::new(FRAME, (fs / 40.0) as usize + 1);
    for (k, &s) in starts.iter().enumerate() {
        if lv[k] < top - 30.0 || lv[k] < -80.0 {
            continue;
        }
        n_active += 1;
        let fr = &x[s..s + FRAME];
        crest.push(amp_db(peak_abs(fr)) - lv[k]);
        fft.power(fr, Some(&win), &mut p);
        // Flatness 100 Hz .. 8 kHz.
        let a = (100.0 / df) as usize;
        let b = ((8000.0 / df) as usize).min(p.len() - 1);
        let band = &p[a..b];
        let am = band.iter().map(|v| *v as f64).sum::<f64>() / band.len() as f64;
        let gm =
            (band.iter().map(|v| (*v as f64 + 1e-20).ln()).sum::<f64>() / band.len() as f64).exp();
        flat.push(10.0 * (gm / am.max(1e-30)).log10() as f32);
        let tot: f32 = p.iter().sum();
        let mut acc = 0.0;
        let mut ro = 0.0;
        for (i, v) in p.iter().enumerate() {
            acc += v;
            if acc >= 0.95 * tot {
                ro = i as f32 * df;
                break;
            }
        }
        roll.push(ro);
        if let Some((f0, clar)) = nsdf_pitch_with(&mut acor, fr, fs, 40.0, 1000.0) {
            if clar > 0.8 {
                let db: Vec<f32> = p.iter().map(|v| pow_db(*v)).collect();
                let mut ks = Vec::new();
                let mut hs = Vec::new();
                let mut by_k = [f32::NAN; 21];
                for (kk, slot) in by_k.iter_mut().enumerate().skip(1) {
                    let fk = f0 * kk as f32;
                    if fk > 10000.0 || fk > 0.45 * fs {
                        break;
                    }
                    let i0 = ((fk * 0.97) / df) as usize;
                    let i1 = (((fk * 1.03) / df) as usize).min(db.len() - 1);
                    let h = db[i0..=i1].iter().cloned().fold(f32::MIN, f32::max);
                    ks.push((kk as f32).log2());
                    hs.push(h);
                    *slot = h;
                }
                if ks.len() >= 5 {
                    // Only harmonics within 70 dB of the strongest count (below that is the noise floor).
                    let hmax = hs.iter().cloned().fold(f32::MIN, f32::max);
                    let (kf, hf): (Vec<f32>, Vec<f32>) = ks
                        .iter()
                        .zip(&hs)
                        .filter(|(_, h)| **h > hmax - 70.0)
                        .map(|(a, b)| (*a, *b))
                        .unzip();
                    if let Some((a, sl, _)) = linreg(&kf, &hf) {
                        slopes.push(sl);
                        // odd vs even around the harmonic slope (a falling series alone makes even > odd)
                        let resid = |ks: &[usize]| -> Option<f32> {
                            let v: Vec<f32> = ks
                                .iter()
                                .filter(|&&k| by_k[k].is_finite() && by_k[k] > hmax - 70.0)
                                .map(|&k| by_k[k] - (a + sl * (k as f32).log2()))
                                .collect();
                            (v.len() >= 2).then(|| v.iter().sum::<f32>() / v.len() as f32)
                        };
                        if let (Some(o), Some(e)) = (resid(&[3, 5, 7, 9]), resid(&[2, 4, 6, 8])) {
                            oe_resid.push(o - e);
                        }
                    }
                    let odd: Vec<f32> = [3, 5, 7, 9]
                        .iter()
                        .map(|&i| by_k[i])
                        .filter(|v| v.is_finite())
                        .collect();
                    let even: Vec<f32> = [2, 4, 6, 8]
                        .iter()
                        .map(|&i| by_k[i])
                        .filter(|v| v.is_finite())
                        .collect();
                    if odd.len() >= 2 && even.len() >= 2 {
                        oe.push(
                            odd.iter().sum::<f32>() / odd.len() as f32
                                - even.iter().sum::<f32>() / even.len() as f32,
                        );
                    }
                }
            }
        }
    }
    // Sustain drop over notes.
    let hits = crate::onsets::detect(x, fs, &crate::onsets::OnsetParams::default());
    let w20 = (0.02 * fs) as usize;
    let drops: Vec<f32> = hits
        .iter()
        .filter(|h| h.peak + (0.42 * fs) as usize <= h.end)
        .map(|h| {
            let at = |s: usize| pow_db(mean_sq(&x[s..s + w20]));
            at(h.peak) - at(h.peak + (0.4 * fs) as usize)
        })
        .collect();
    let slope = (!slopes.is_empty()).then(|| median(&slopes));
    let odd_even = (!oe.is_empty()).then(|| median(&oe));
    let sustain = (!drops.is_empty()).then(|| median(&drops));
    let crest_db = median(&crest);
    let flatness = median(&flat);
    // M081: calibrated on the live fixture (guitar DI/modeler, bass DI and amp, raw vocal mics, acoustic, keys) and
    // the separated reference stems, not on synthetic plucks alone. Only the harmonic slope (of a single line) and
    // the frame crest separate there: a driven guitar reads -2..-3 dB/oct at 6 dB crest, clean vocals / bass DI
    // -8..-14 dB/oct at 7-11 dB. Sustain drop (0-7 dB on every real source: they sustain, or overlap) and
    // flatness (-18..-53 dB on clean mics: room and bleed) read "driven" on everything; odd/even (raw or around the
    // slope) has the wrong sign on the driven channel: measured, not scored.
    let mut parts: Vec<(f32, f32)> = Vec::new();
    let pitched_share = slopes.len() as f32 / n_active.max(1) as f32;
    let line = pitched_share >= LINE_SHARE;
    if let (Some(s), true) = (slope, line) {
        parts.push((0.5, sub(s, SLOPE_CLEAN, SLOPE_DRIVEN)));
    }
    if crest_counts {
        parts.push((0.5, sub(crest_db, CREST_CLEAN_DB, CREST_DRIVEN_DB)));
    }
    let wsum: f32 = parts.iter().map(|p| p.0).sum();
    let score = parts.iter().map(|p| p.0 * p.1).sum::<f32>() / wsum.max(1e-6);
    let class = class_of(score);
    // Confidence: pitched material and distance from the class boundaries.
    let margin = [0.2f32, 0.4, 0.65]
        .iter()
        .map(|b| (score - b).abs())
        .fold(1.0f32, f32::min);
    // one cue only (chords: no slope; a bass: no crest) is weaker evidence
    let cues = if parts.len() >= 2 { 1.0 } else { 0.6 };
    let confidence = ((slopes.len() as f32 / 20.0).clamp(0.3, 1.0)
        * (0.5 + 5.0 * margin).min(1.0)
        * cues
        * bleed_factor)
        .clamp(0.0, 1.0);
    DriveReport {
        class,
        score,
        harmonic_slope_db_per_oct: slope,
        odd_even_db: odd_even,
        odd_even_resid_db: (!oe_resid.is_empty()).then(|| median(&oe_resid)),
        pitched_share,
        line: line && slope.is_some(),
        frame_crest_db: crest_db,
        sustain_drop_db: sustain,
        flatness_db: flatness,
        rolloff_hz: median(&roll),
        n_pitched: slopes.len(),
        confidence,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::{riff, tanh_drive};

    #[test]
    fn nsdf_finds_pitch() {
        let fs = 48000.0;
        let x = crate::synth::pluck(110.0, fs, 0.2, 1.5, 2.0, 1);
        let (f, c) = nsdf_pitch(&x[2000..6096], fs, 40.0, 1000.0).unwrap();
        assert!((f - 110.0).abs() < 1.0 && c > 0.9, "{f} {c}");
    }

    #[test]
    fn clean_vs_tanh_clipped_guitar() {
        let fs = 48000.0;
        let notes = [82.4, 110.0, 146.8, 196.0, 123.5];
        let clean = riff(&notes, fs, 8.0, 0.8, 1.5, 7);
        let mut prev = -1.0;
        let mut classes = Vec::new();
        for g in [0.0, 2.0, 6.0, 30.0] {
            let r = analyse(&tanh_drive(&clean, g), fs, 1.0);
            eprintln!("g={g}: {r:?}");
            assert!(
                r.score > prev - 0.02,
                "score not monotonic at g={g}: {} <= {prev}",
                r.score
            );
            prev = r.score;
            classes.push(r.class);
        }
        assert_eq!(classes[0], DriveClass::Clean, "{classes:?}");
        assert!(classes[2] >= DriveClass::EdgeOfBreakup, "{classes:?}");
        assert!(classes[3] >= DriveClass::Crunch, "{classes:?}");
    }

    #[test]
    fn chords_and_bass_use_one_cue() {
        let fs = 48000.0;
        // a single line: slope and crest
        let line = riff(&[82.4, 110.0, 146.8, 196.0], fs, 6.0, 0.8, 1.5, 3);
        let r = analyse(&tanh_drive(&line, 12.0), fs, 1.0);
        assert!(r.line && r.pitched_share >= LINE_SHARE, "{r:?}");
        // a bass: the crest is not scored, the same audio reads cleaner
        let b = analyse_for(&tanh_drive(&line, 12.0), fs, 1.0, true);
        assert!(b.score < r.score, "{} vs {}", b.score, r.score);
        // a chord (three notes at once): no single line
        let n = (4.0 * fs) as usize;
        let chord: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / fs;
                [196.0f32, 233.08, 277.18, 329.63, 415.3]
                    .iter()
                    .map(|f| (2.0 * std::f32::consts::PI * f * t).sin() * 0.2)
                    .sum::<f32>()
            })
            .collect();
        let c = analyse(&chord, fs, 1.0);
        assert!(!c.line, "{c:?}");
    }
}
