//! Tone: long-term average spectrum and its difference to a target, expressed as parametric EQ moves.
//!
//! - [`ltas_db`]: Welch power spectrum (Hann, 2^14 points, 50 % overlap) over active frames only (frames within
//!   40 dB of the loudest), averaged into 1/6-octave bands centred on `1000 · 2^(k/6)` Hz ([`ltas_centres`],
//!   22 Hz .. 17.9 kHz; mean power density per band, linear interpolation between bins where a band holds none).
//!   Every second band is a 1/3-octave centre ([`third_octave`]).
//! - [`compare`]: EQ that turns `source` into `target` (`target - source`, fitted by [`crate::eqfit`]) over the
//!   bands where both have content (within 60 dB of their maxima).
//! - [`prior`]: a coarse default target per instrument (pink-like -3 dB/oct density inside the instrument's
//!   useful range, 24 dB/oct roll-off outside) for when no reference stem exists. Only its shape matters.

use crate::eqfit::{fit, EqFit, EqFitOptions};
use crate::util::{linreg, pow_db, Fft};
use crate::Instrument;

/// Number of 1/6-octave bands.
pub const N_LTAS: usize = 59;
/// Index offset: band `i` is centred on `1000 · 2^((i - 33)/6)` Hz.
const K0: i32 = -33;
const NFFT: usize = 1 << 14;

/// 1/6-octave centres (Hz).
pub fn ltas_centres() -> Vec<f32> {
    (0..N_LTAS)
        .map(|i| 1000.0 * 2f32.powf((i as i32 + K0) as f32 / 6.0))
        .collect()
}

/// Long-term spectrum (dB power density per 1/6-oct band) of `x`.
pub fn ltas_db(x: &[f32], fs: f32) -> Vec<f32> {
    let hop = NFFT / 2;
    let mut fft = Fft::new(NFFT);
    let win = crate::util::hann(NFFT);
    let frames: Vec<usize> = if x.len() <= NFFT {
        vec![0]
    } else {
        (0..=(x.len() - NFFT) / hop).map(|k| k * hop).collect()
    };
    let energies: Vec<f32> = frames
        .iter()
        .map(|&s| crate::util::mean_sq(&x[s..(s + NFFT).min(x.len())]))
        .collect();
    let emax = energies.iter().cloned().fold(0.0f32, f32::max);
    let mut acc = vec![0.0f64; NFFT / 2 + 1];
    let mut used = 0;
    let mut p = Vec::new();
    for (k, &s) in frames.iter().enumerate() {
        if energies[k] < emax * 1e-4 || energies[k] <= 1e-14 {
            continue;
        }
        fft.power(&x[s..(s + NFFT).min(x.len())], Some(&win), &mut p);
        for (a, v) in acc.iter_mut().zip(&p) {
            *a += *v as f64;
        }
        used += 1;
    }
    let scale = 1.0 / (used.max(1) as f64 * NFFT as f64);
    let bins: Vec<f32> = acc.iter().map(|v| (v * scale) as f32).collect();
    let df = fs / NFFT as f32;
    ltas_centres()
        .iter()
        .map(|&fc| {
            let lo = fc * 2f32.powf(-1.0 / 12.0);
            let hi = fc * 2f32.powf(1.0 / 12.0);
            let a = (lo / df).ceil() as usize;
            let b = ((hi / df).floor() as usize).min(bins.len() - 1);
            if fc >= fs / 2.0 {
                return crate::util::DB_FLOOR;
            }
            if b >= a {
                pow_db(bins[a..=b].iter().sum::<f32>() / (b - a + 1) as f32)
            } else {
                let pos = fc / df;
                let i = (pos.floor() as usize).min(bins.len() - 2);
                let fr = pos - i as f32;
                pow_db(bins[i] * (1.0 - fr) + bins[i + 1] * fr)
            }
        })
        .collect()
}

/// 1/3-octave values (ISO centres 25 Hz .. 16 kHz, 29 bands) from a 1/6-octave LTAS.
pub fn third_octave(ltas: &[f32]) -> Vec<f32> {
    // 1/3-oct centres 1000·2^(m/3) are the even-k 1/6-oct centres; K0 is odd, so take odd indices.
    ltas.iter().skip(1).step_by(2).cloned().collect()
}

/// Default tone prior for an instrument (dB, LTAS layout, 0 dB at 1 kHz inside the range).
pub fn prior(i: Instrument) -> Vec<f32> {
    let (lo, hi) = i.useful_range_hz();
    ltas_centres()
        .iter()
        .map(|&f| {
            let mut v = -3.0 * (f / 1000.0).log2();
            if f < lo {
                v -= 24.0 * (lo / f).log2();
            }
            if f > hi {
                v -= 24.0 * (f / hi).log2();
            }
            v
        })
        .collect()
}

/// Weights for fitting: 1 where both curves are within 60 dB of their maxima (and inside 25 Hz .. 16 kHz).
fn weights(a: &[f32], b: &[f32]) -> Vec<f32> {
    let ma = a.iter().cloned().fold(f32::MIN, f32::max);
    let mb = b.iter().cloned().fold(f32::MIN, f32::max);
    ltas_centres()
        .iter()
        .enumerate()
        .map(|(i, &f)| {
            (a[i] > ma - 60.0 && b[i] > mb - 60.0 && (25.0..=16500.0).contains(&f)) as u8 as f32
        })
        .collect()
}

/// EQ (plus broadband gain) that makes `source` match `target` (both LTAS dB).
pub fn compare(source: &[f32], target: &[f32], opts: &EqFitOptions) -> EqFit {
    let d: Vec<f32> = target.iter().zip(source).map(|(t, s)| t - s).collect();
    let w = weights(source, target);
    fit(&ltas_centres(), &d, Some(&w), opts)
}

/// Tone measurements of one source.
#[derive(Clone, Debug)]
pub struct ToneReport {
    /// 1/6-oct LTAS (dB).
    pub ltas_db: Vec<f32>,
    /// 1/3-oct (25 Hz .. 16 kHz).
    pub third_oct_db: Vec<f32>,
    /// Spectral centroid (Hz) of the LTAS.
    pub centroid_hz: f32,
    /// Spectral tilt (dB/oct, 100 Hz .. 10 kHz regression).
    pub tilt_db_per_oct: f32,
    /// EQ that moves this source to the target curve.
    pub vs_target: EqFit,
    pub confidence: f32,
}

/// Analyse `x` against `target` (LTAS layout).
pub fn analyse(x: &[f32], fs: f32, target: &[f32], bleed_factor: f32) -> ToneReport {
    let l = ltas_db(x, fs);
    let c = ltas_centres();
    let (mut num, mut den) = (0.0f64, 0.0f64);
    let (mut xs, mut ys) = (Vec::new(), Vec::new());
    for (i, &f) in c.iter().enumerate() {
        let p = 10f64.powf(l[i] as f64 / 10.0) * f as f64; // density × bandwidth ∝ band power
        num += p * f as f64;
        den += p;
        if (100.0..=10000.0).contains(&f) {
            xs.push(f.log2());
            ys.push(l[i] + 10.0 * f.log10()); // band power (density × bandwidth)
        }
    }
    let tilt = linreg(&xs, &ys).map(|v| v.1).unwrap_or(0.0);
    let dur = x.len() as f32 / fs;
    ToneReport {
        third_oct_db: third_octave(&l),
        centroid_hz: if den > 0.0 { (num / den) as f32 } else { 0.0 },
        tilt_db_per_oct: tilt,
        vs_target: compare(
            &l,
            target,
            &EqFitOptions {
                fs,
                ..EqFitOptions::default()
            },
        ),
        ltas_db: l,
        confidence: ((dur / 10.0).min(1.0) * bleed_factor).clamp(0.0, 1.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::Biquad;

    #[test]
    fn layout() {
        let c = ltas_centres();
        assert_eq!(c.len(), N_LTAS);
        assert!((c[33] - 1000.0).abs() < 1e-3);
        let t = third_octave(&c);
        assert!(t.iter().any(|f| (f - 1000.0).abs() < 1e-3));
        assert!(t.iter().any(|f| (f - 2000.0).abs() < 1e-2));
    }

    #[test]
    fn known_filter_is_recovered_from_audio() {
        let fs = 48000.0;
        let dry = crate::synth::Rng::new(3);
        let mut r = dry;
        let x: Vec<f32> = (0..(fs as usize * 6)).map(|_| 0.2 * r.bipolar()).collect();
        let mut y = x.clone();
        Biquad::peaking(fs as f64, 800.0, 6.0, 1.5).process(&mut y);
        Biquad::shelf(fs as f64, 6000.0, -4.0, true).process(&mut y);
        let fit = compare(&ltas_db(&x, fs), &ltas_db(&y, fs), &EqFitOptions::default());
        let truth = |f: f32| {
            Biquad::peaking(fs as f64, 800.0, 6.0, 1.5).mag_db(fs as f64, f as f64) as f32
                + Biquad::shelf(fs as f64, 6000.0, -4.0, true).mag_db(fs as f64, f as f64) as f32
        };
        for f in ltas_centres()
            .into_iter()
            .filter(|f| (30.0..16000.0).contains(f))
        {
            assert!(
                (fit.curve_db(f) - truth(f)).abs() < 1.0,
                "{f}: {} vs {}",
                fit.curve_db(f),
                truth(f)
            );
        }
    }

    #[test]
    fn prior_shape_and_tilt() {
        let p = prior(Instrument::Kick);
        let c = ltas_centres();
        let i40 = c.iter().position(|f| *f > 40.0).unwrap();
        let i15k = c.iter().position(|f| *f > 15000.0).unwrap();
        assert!(p[i15k] < p[i40] - 20.0);
        // White noise: density flat → band power +3 dB/oct.
        let mut r = crate::synth::Rng::new(9);
        let x: Vec<f32> = (0..96000).map(|_| 0.1 * r.bipolar()).collect();
        let t = analyse(&x, 48000.0, &p, 1.0);
        assert!(
            (t.tilt_db_per_oct - 3.0).abs() < 0.5,
            "{}",
            t.tilt_db_per_oct
        );
    }
}
