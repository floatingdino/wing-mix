//! Space: reverb (RT60, pre-delay, direct-to-reverb, tail width) and delay/echo (time, note value, feedback,
//! repeat filtering).
//!
//! **Reverb** uses isolated events (hits followed by ≥ 0.5 s without another hit). Per event and per band
//! (broadband + octave bands 125 Hz .. 8 kHz, two cascaded band-passes):
//! - noise floor = mean power of the event's last 100 ms; the tail ends at the last point where a 10 ms RMS is
//!   more than 5 dB above it; the late part starts where the envelope is 10 dB below the event peak (past the direct sound);
//! - Schroeder backward integration of the floor-subtracted power from the late start to the tail end; RT60 =
//!   -60 / slope of the EDC regressed over -5..-25 dB (T20), or -5..-15 dB (T10) with less range.
//!
//! Broadband only: a line fitted to the late envelope (dB) gives the reverb model `L(t)`; the direct sound ends
//! where the envelope drops 6 dB under `L`, the reverb starts where it next comes within 3 dB of `L` (pre-delay,
//! from the onset; none when there is no gap); direct-to-reverb = energy before that point over the modelled
//! reverb energy; tail width = L/R correlation and side/mid ratio over the tail (stereo only). Medians over
//! events.
//!
//! **Delay** (on the loudest 60 s): an echo is a sample-coherent copy, unlike musical repetition. A 1 ms envelope of the 1 kHz
//! high-passed signal is autocorrelated over 30 ms..2 s and its sharpest peaks (peak over its ±5..15 ms
//! surroundings) are candidates; each is refined by waveform autocorrelation of the high-passed signal at sample
//! resolution (±2 ms, parabolic), and the candidate with the strongest waveform correlation `ρ(T)` wins when
//! `ρ(T) > 0.08`. For a white-ish source and `y = x + m Σ g^(k-1) x(t - kT)`, `R(2T) = g R(T)`, so the feedback
//! is `ρ(2T)/ρ(T)` (also checked at 3T), and the first-repeat level `m` follows from `ρ(T)`. Repeat filtering:
//! cross-spectrum of 2048-sample frames `T` apart over the auto-spectrum → the repeat's transfer function;
//! reported as HF (4-8 kHz) and LF (80-200 Hz) level relative to 0.5-1.5 kHz.

use crate::onsets::Hit;
use crate::tempo;
use crate::util::{bandpass, linreg, median, parabolic, pow_db, rms_env_db, Biquad, Fft};

/// Octave bands for RT60.
pub const RT_BANDS: [f32; 7] = [125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0];

/// Reverb measurements.
#[derive(Clone, Debug)]
pub struct ReverbReport {
    /// Broadband RT60 (s).
    pub rt60_s: f32,
    /// Per octave band (centre Hz, RT60 s if measurable).
    pub rt60_bands: Vec<(f32, Option<f32>)>,
    pub predelay_ms: Option<f32>,
    pub direct_to_reverb_db: Option<f32>,
    /// L/R correlation of the tail (1 = mono reverb, 0 = fully decorrelated).
    pub tail_correlation: Option<f32>,
    /// Side/mid energy ratio of the tail (dB).
    pub tail_side_mid_db: Option<f32>,
    pub n_events: usize,
    pub confidence: f32,
}

/// Delay measurements.
#[derive(Clone, Debug)]
pub struct DelayReport {
    pub time_ms: f32,
    /// Nearest note value at the tempo (name, error % of the note value), when a tempo is known.
    pub note: Option<(&'static str, f32)>,
    pub feedback: f32,
    /// First repeat level relative to the dry signal (dB).
    pub first_repeat_db: f32,
    /// Repeat filtering: HF (4-8 kHz) and LF (80-200 Hz) relative to 0.5-1.5 kHz (dB; negative = darker/thinner).
    pub repeat_hf_db: f32,
    pub repeat_lf_db: f32,
    /// Waveform correlation at the delay time.
    pub correlation: f32,
    pub confidence: f32,
}

struct Edc {
    rt60: f32,
}

/// RT60 from the power `p` (squared samples) of one event starting at its peak.
fn event_rt60(y: &[f32], fs: f32) -> Option<Edc> {
    let hop = (0.001 * fs) as usize;
    let env = rms_env_db(y, hop, (0.01 * fs) as usize);
    if env.len() < 200 {
        return None;
    }
    let pk = env[..env.len().min(50)]
        .iter()
        .cloned()
        .fold(f32::MIN, f32::max);
    let tail_n = 100.min(env.len() / 4);
    let floor_p = y[y.len() - tail_n * hop..]
        .iter()
        .map(|v| v * v)
        .sum::<f32>()
        / (tail_n * hop) as f32;
    let floor_db = pow_db(floor_p);
    if pk - floor_db < 25.0 {
        return None;
    }
    let ls = env.iter().position(|v| *v < pk - 10.0)?;
    // Tail end: the last point above floor + 5 dB (searching backwards skips a pre-delay gap).
    let te = env
        .iter()
        .rposition(|v| *v >= floor_db + 5.0)
        .map(|i| i + 1)
        .unwrap_or(0);
    if te <= ls + 20 {
        return None;
    }
    let (a, b) = (ls * hop, (te * hop).min(y.len()));
    // Schroeder integration (floor subtracted) per 1 ms.
    let mut edc = vec![0.0f64; te - ls];
    let mut acc = 0.0f64;
    for k in (0..te - ls).rev() {
        let s = a + k * hop;
        let e = (s + hop).min(b);
        for v in &y[s..e] {
            acc += ((*v as f64) * (*v as f64) - floor_p as f64).max(0.0);
        }
        edc[k] = acc;
    }
    let e0 = edc[0].max(1e-30);
    let db: Vec<f32> = edc
        .iter()
        .map(|v| (10.0 * (v / e0).max(1e-30).log10()) as f32)
        .collect();
    let fit = |lo: f32, hi: f32| {
        let (xs, ys): (Vec<f32>, Vec<f32>) = db
            .iter()
            .enumerate()
            .filter(|(_, v)| **v <= -lo && **v >= -hi)
            .map(|(i, v)| (i as f32 * 0.001, *v))
            .unzip();
        if xs.len() < 10 {
            return None;
        }
        linreg(&xs, &ys).filter(|v| v.1 < -1.0)
    };
    // The truncated EDC plunges at its end: use T20 only when the range reaches -35 dB before the last 10 %.
    let reach = db[(db.len() * 9) / 10];
    let (_, slope, _) = if reach < -35.0 {
        fit(5.0, 25.0)
    } else {
        fit(5.0, 15.0)
    }?;
    Some(Edc {
        rt60: -60.0 / slope,
    })
}

fn isolated(hits: &[Hit], fs: f32) -> Vec<Hit> {
    hits.iter()
        .copied()
        .filter(|h| h.end - h.peak >= (0.5 * fs) as usize)
        .collect()
}

/// Reverb analysis over `channels` (`None` without isolated events or measurable decay).
pub fn reverb(
    channels: &[&[f32]],
    fs: f32,
    hits: &[Hit],
    bleed_factor: f32,
) -> Option<ReverbReport> {
    let x = crate::util::mono(channels);
    // Level signal: channel-power mean (a decorrelated tail loses 3 dB in a mono fold-down, the direct sound
    // does not, so direct-to-reverb must not be measured on the mono sum). Decay rates are unaffected.
    let pw: Vec<f32> = if channels.len() >= 2 {
        (0..x.len())
            .map(|i| {
                (channels.iter().map(|c| c[i] * c[i]).sum::<f32>() / channels.len() as f32).sqrt()
            })
            .collect()
    } else {
        x.clone()
    };
    let ev = isolated(hits, fs);
    if ev.is_empty() {
        return None;
    }
    let mut rts = Vec::new();
    let mut pds = Vec::new();
    let mut drs = Vec::new();
    let mut corr = Vec::new();
    let mut sm = Vec::new();
    let hop = (0.001 * fs) as usize;
    for h in &ev {
        let y = &pw[h.peak..h.end];
        if let Some(e) = event_rt60(y, fs) {
            rts.push(e.rt60);
        } else {
            continue;
        }
        // Reverb model from the late envelope.
        let env = rms_env_db(&pw[h.onset..h.end], hop, (0.003 * fs) as usize);
        let pk = env.iter().cloned().fold(f32::MIN, f32::max);
        let tail_n = 100.min(env.len() / 4);
        let floor = median(&env[env.len() - tail_n..]);
        let Some(ls) = env.iter().position(|v| *v < pk - 10.0) else {
            continue;
        };
        let te = env
            .iter()
            .rposition(|v| *v >= floor + 10.0)
            .map(|i| i + 1)
            .unwrap_or(0);
        let a = ls + 30;
        if te <= a + 30 {
            continue;
        }
        let ts: Vec<f32> = (a..te).map(|i| i as f32 * 0.001).collect();
        let Some((ia, sl, _)) = linreg(&ts, &env[a..te]) else {
            continue;
        };
        let line = |i: usize| ia + sl * i as f32 * 0.001;
        let pki = env.iter().position(|v| *v >= pk).unwrap_or(0);
        let gap = (pki..te).find(|&i| env[i] < line(i) - 6.0);
        let start = match gap {
            Some(g) if g < a => (g..te).find(|&i| env[i] >= line(i) - 3.0),
            _ => None,
        };
        if let Some(s) = start {
            pds.push(s as f32);
        }
        // Direct-to-reverb: energy before the reverb start vs the modelled reverb energy (to -60 dB).
        let r0 = start.unwrap_or(pki);
        let p = |i: usize| 10f64.powf(env[i] as f64 / 10.0);
        let e_tot: f64 =
            (0..te).map(&p).sum::<f64>() - (te as f64) * 10f64.powf(floor as f64 / 10.0);
        let e_rev: f64 = (r0..(r0 + (60.0 / -sl * 1000.0) as usize))
            .map(|i| 10f64.powf(line(i) as f64 / 10.0))
            .sum();
        let e_dir = (e_tot - e_rev).max(e_tot * 1e-3);
        if e_rev > 0.0 {
            drs.push(10.0 * (e_dir / e_rev).log10() as f32);
        }
        if channels.len() == 2 {
            let s = h.onset + (r0 + 20) * hop;
            let e = (h.onset + te * hop).min(h.end);
            if e > s + (0.05 * fs) as usize {
                let (l, r) = (&channels[0][s..e], &channels[1][s..e]);
                let (mut lr, mut ll, mut rr, mut ss, mut mm) =
                    (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
                for i in 0..l.len() {
                    let (a, b) = (l[i] as f64, r[i] as f64);
                    lr += a * b;
                    ll += a * a;
                    rr += b * b;
                    ss += (a - b) * (a - b);
                    mm += (a + b) * (a + b);
                }
                corr.push((lr / (ll * rr).sqrt().max(1e-30)) as f32);
                sm.push((10.0 * (ss.max(1e-30) / mm.max(1e-30)).log10()) as f32);
            }
        }
    }
    if rts.is_empty() {
        return None;
    }
    let bands = RT_BANDS
        .iter()
        .map(|&fc| {
            if fc > 0.4 * fs {
                return (fc, None);
            }
            let y = bandpass(&x, fs, fc, std::f32::consts::SQRT_2);
            let v: Vec<f32> = ev
                .iter()
                .filter_map(|h| event_rt60(&y[h.peak..h.end], fs).map(|e| e.rt60))
                .collect();
            (fc, (!v.is_empty()).then(|| median(&v)))
        })
        .collect();
    let n = rts.len();
    let spread = crate::util::std_dev(&rts) / median(&rts).max(1e-3);
    Some(ReverbReport {
        rt60_s: median(&rts),
        rt60_bands: bands,
        predelay_ms: (!pds.is_empty() && pds.len() * 2 >= n).then(|| median(&pds)),
        direct_to_reverb_db: (!drs.is_empty()).then(|| median(&drs)),
        tail_correlation: (!corr.is_empty()).then(|| median(&corr)),
        tail_side_mid_db: (!sm.is_empty()).then(|| median(&sm)),
        n_events: n,
        confidence: ((n as f32 / 4.0).min(1.0) * (1.0 - spread).clamp(0.2, 1.0) * bleed_factor)
            .clamp(0.0, 1.0),
    })
}

fn xcorr_at(x: &[f32], lag: usize) -> f64 {
    if lag >= x.len() {
        return 0.0;
    }
    crate::util::dot(&x[..x.len() - lag], &x[lag..]) as f64
}

/// Longest stretch the delay search scans (s): the loudest window of this length.
const DELAY_MAX_S: f32 = 60.0;

/// Max |normalised waveform correlation| within ±`w` samples of `lag` (parabolic-refined lag, value).
fn wave_peak(x: &[f32], r0: f64, lag: usize, w: usize) -> (f32, f32) {
    let lo = lag.saturating_sub(w).max(1);
    let v: Vec<f32> = (lo..=lag + w)
        .map(|l| (xcorr_at(x, l) / r0) as f32)
        .collect();
    let i = (0..v.len())
        .max_by(|&a, &b| v[a].abs().total_cmp(&v[b].abs()))
        .unwrap_or(0);
    let av: Vec<f32> = v.iter().map(|a| a.abs()).collect();
    let (fi, pv) = parabolic(&av, i);
    (lo as f32 + fi, pv)
}

/// The loudest `len_s` window of `x` (10 s steps), or all of `x` when shorter.
fn loudest_window(x: &[f32], fs: f32, len_s: f32) -> &[f32] {
    let w = (len_s * fs) as usize;
    if x.len() <= w {
        return x;
    }
    let step = (10.0 * fs) as usize;
    let best = (0..=(x.len() - w) / step)
        .map(|k| k * step)
        .max_by(|&a, &b| {
            crate::util::mean_sq(&x[a..a + w]).total_cmp(&crate::util::mean_sq(&x[b..b + w]))
        })
        .unwrap_or(0);
    &x[best..best + w]
}

/// Delay/echo analysis of mono `x` (`None` when no coherent repeat is found).
pub fn delay(x: &[f32], fs: f32, tempo_bpm: Option<f32>, bleed_factor: f32) -> Option<DelayReport> {
    let x = loudest_window(x, fs, DELAY_MAX_S);
    let mut hp = x.to_vec();
    for _ in 0..2 {
        Biquad::highpass(fs as f64, 1000.0, std::f64::consts::FRAC_1_SQRT_2).process(&mut hp);
    }
    // 1 ms envelope.
    let dec = (0.001 * fs) as usize;
    let env: Vec<f32> = hp
        .chunks(dec)
        .map(|c| (c.iter().map(|v| v * v).sum::<f32>() / c.len() as f32).sqrt())
        .collect();
    let mean = env.iter().sum::<f32>() / env.len().max(1) as f32;
    let e: Vec<f32> = env.iter().map(|v| v - mean).collect();
    let (lo, hi) = (30usize, 2000usize.min(e.len() / 2));
    if hi <= lo + 20 {
        return None;
    }
    let r0e: f32 = e.iter().map(|v| v * v).sum::<f32>().max(1e-20);
    let ac: Vec<f32> = (0..=hi + 16)
        .map(|l| {
            if l < e.len() {
                crate::util::dot(&e[..e.len() - l], &e[l..]) / r0e
            } else {
                0.0
            }
        })
        .collect();
    // Sharpness: peak over the mean of its 5..15 ms surroundings.
    let mut cands: Vec<(f32, usize)> = (lo..=hi)
        .filter(|&l| ac[l] >= ac[l - 1] && ac[l] >= ac[l + 1] && l >= 15)
        .map(|l| {
            let sur: f32 = (5..=15).map(|d| ac[l - d] + ac[l + d]).sum::<f32>() / 22.0;
            (ac[l] - sur, l)
        })
        .collect();
    cands.sort_by(|a, b| b.0.total_cmp(&a.0));
    cands.truncate(4);
    let r0: f64 = hp
        .iter()
        .map(|v| (*v as f64) * (*v as f64))
        .sum::<f64>()
        .max(1e-30);
    let w = (0.002 * fs) as usize;
    let mut best: Option<(f32, f32)> = None;
    for &(_, l) in &cands {
        let (lag, v) = wave_peak(&hp, r0, l * dec + dec / 2, dec + dec / 2);
        if best.is_none_or(|b| v > b.1) {
            best = Some((lag, v));
        }
    }
    let (lag, rho1) = best?;
    if rho1 < 0.08 {
        return None;
    }
    let t = lag / fs;
    let (_, rho2) = wave_peak(&hp, r0, (2.0 * lag).round() as usize, w / 2);
    let (_, rho3) = wave_peak(&hp, r0, (3.0 * lag).round() as usize, w / 2);
    let g2 = (rho2 / rho1).clamp(0.0, 1.0);
    let g3 = if rho2 > 0.02 {
        (rho3 / rho2).clamp(0.0, 1.0)
    } else {
        g2
    };
    let fb = if rho2 > 0.02 { 0.7 * g2 + 0.3 * g3 } else { g2 };
    // Solve rho1 = (m + m² g/(1-g²)) / (1 + m²/(1-g²)) for m by bisection.
    let gg = fb.min(0.95);
    let f = |m: f32| (m + m * m * gg / (1.0 - gg * gg)) / (1.0 + m * m / (1.0 - gg * gg)) - rho1;
    let (mut a, mut b) = (0.0f32, 1.0f32);
    if f(b) > 0.0 {
        for _ in 0..40 {
            let c = 0.5 * (a + b);
            if f(c) > 0.0 {
                b = c;
            } else {
                a = c;
            }
        }
    } else {
        a = 1.0;
    }
    let m = 0.5 * (a + b);
    // Repeat filtering via the cross-spectrum at lag T.
    let d = lag.round() as usize;
    let n = 2048;
    let mut fft = Fft::new(n);
    let win = crate::util::hann(n);
    let mut sxy = vec![(0.0f64, 0.0f64); n / 2 + 1];
    let mut sxx = vec![0.0f64; n / 2 + 1];
    let (mut ca, mut cb) = (Vec::new(), Vec::new());
    let mut s = 0;
    let (mut xa, mut xb) = (vec![0.0f32; n], vec![0.0f32; n]);
    while s + d + n <= x.len() {
        for i in 0..n {
            xa[i] = x[s + i] * win[i];
            xb[i] = x[s + d + i] * win[i];
        }
        fft.complex(&xa, &mut ca);
        fft.complex(&xb, &mut cb);
        for k in 0..ca.len() {
            let (p, q) = (ca[k], cb[k]);
            sxy[k].0 += (q.re * p.re + q.im * p.im) as f64;
            sxy[k].1 += (q.im * p.re - q.re * p.im) as f64;
            sxx[k] += p.norm_sqr() as f64;
        }
        s += n / 2;
    }
    let df = fs / n as f32;
    let band = |lo: f32, hi: f32| {
        let (a, b) = ((lo / df) as usize, ((hi / df) as usize).min(sxx.len() - 1));
        let num: f64 = (a..=b)
            .map(|k| (sxy[k].0 * sxy[k].0 + sxy[k].1 * sxy[k].1).sqrt())
            .sum();
        let den: f64 = (a..=b).map(|k| sxx[k]).sum();
        (20.0 * (num / den.max(1e-30)).max(1e-12).log10()) as f32
    };
    let mid = band(500.0, 1500.0);
    let hf = band(4000.0, 8000.0f32.min(0.45 * fs)) - mid;
    let lf = band(80.0, 200.0) - mid;
    let note = tempo_bpm.map(|b| {
        let (nm, _, err) = tempo::note_value(t, b);
        (nm, err)
    });
    let consistency = if rho2 > 0.02 {
        (1.0 - (g2 - g3).abs() * 2.0).clamp(0.3, 1.0)
    } else {
        0.6
    };
    Some(DelayReport {
        time_ms: t * 1000.0,
        note,
        feedback: fb,
        first_repeat_db: 20.0 * m.max(1e-4).log10(),
        repeat_hf_db: hf,
        repeat_lf_db: lf,
        correlation: rho1,
        confidence: ((rho1 / 0.3).min(1.0) * consistency * bleed_factor).clamp(0.0, 1.0),
    })
}

/// Remove a measured feedback delay from `y` (inverse of `y = x + m Σ g^(k-1) x(t - kT)`):
/// `x[n] = y[n] - g y[n-D] - (m - g) x[n-D]`. Used to measure the dry source's drive without the echoes
/// overlapping the next notes. Unfiltered repeats are removed exactly; filtered ones mostly.
pub fn remove_delay(y: &[f32], fs: f32, d: &DelayReport) -> Vec<f32> {
    let n = (d.time_ms * 1e-3 * fs).round() as usize;
    let g = d.feedback.clamp(0.0, 0.95);
    let m = 10f32.powf(d.first_repeat_db / 20.0).clamp(0.0, 2.0);
    if n == 0 || (m - g).abs() >= 0.95 {
        return y.to_vec();
    }
    let mut x = y.to_vec();
    for i in n..y.len() {
        x[i] = y[i] - g * y[i - n] - (m - g) * x[i - n];
    }
    x
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onsets::{detect, OnsetParams};
    use crate::synth::{burst_track, feedback_delay, reverb_hits, ReverbSpec};

    fn spec(rt: f32) -> ReverbSpec {
        ReverbSpec {
            rt60_low_s: rt,
            rt60_high_s: rt,
            split_hz: 1000.0,
            predelay_s: 0.03,
            dr_db: 3.0,
            decorrelated: true,
        }
    }

    #[test]
    fn rt60_predelay_dr_and_width() {
        let fs = 48000.0;
        for rt in [0.6f32, 1.2, 2.0] {
            let (l, r) = reverb_hits(&spec(rt), fs, 12.0, rt * 1.6 + 0.4, 11);
            let x = crate::util::mono(&[&l, &r]);
            let hits = detect(&x, fs, &OnsetParams::default());
            let rep = reverb(&[&l, &r], fs, &hits, 1.0).expect("reverb");
            eprintln!(
                "rt60 {rt}: {:.3} s, predelay {:?} ms, D/R {:?} dB",
                rep.rt60_s, rep.predelay_ms, rep.direct_to_reverb_db
            );
            assert!((rep.rt60_s - rt).abs() / rt < 0.15, "rt {rt}: {rep:?}");
            let pd = rep.predelay_ms.expect("predelay");
            assert!((pd - 30.0).abs() < 4.0, "pd {pd}");
            let dr = rep.direct_to_reverb_db.unwrap();
            assert!((dr - 3.0).abs() < 2.0, "dr {dr}");
            assert!(rep.tail_correlation.unwrap() < 0.3);
            for (fc, v) in &rep.rt60_bands {
                if *fc >= 250.0 {
                    let v = v.expect("band rt");
                    assert!((v - rt).abs() / rt < 0.2, "{fc}: {v} vs {rt}");
                }
            }
        }
    }

    #[test]
    fn frequency_dependent_decay() {
        let fs = 48000.0;
        let s = ReverbSpec {
            rt60_low_s: 2.0,
            rt60_high_s: 0.7,
            split_hz: 800.0,
            ..spec(1.0)
        };
        let (l, r) = reverb_hits(&s, fs, 14.0, 3.4, 5);
        let x = crate::util::mono(&[&l, &r]);
        let hits = detect(&x, fs, &OnsetParams::default());
        let rep = reverb(&[&l, &r], fs, &hits, 1.0).unwrap();
        let at = |f: f32| rep.rt60_bands.iter().find(|b| b.0 == f).unwrap().1.unwrap();
        assert!(at(125.0) > 1.6 && at(8000.0) < 0.9, "{:?}", rep.rt60_bands);
    }

    #[test]
    fn delay_time_and_feedback() {
        let fs = 48000.0;
        let dry = burst_track(fs, 12.0, 1.1, 21);
        for (t, mix, fb) in [
            (0.375f32, 0.6f32, 0.5f32),
            (0.25, 0.5, 0.3),
            (0.6, 0.7, 0.7),
        ] {
            let y = feedback_delay(&dry, fs, t, mix, fb, None);
            let d = delay(&y, fs, Some(120.0), 1.0).expect("delay");
            eprintln!(
                "delay {t} s fb {fb} mix {mix}: {:.2} ms, fb {:.3}, first {:.2} dB",
                d.time_ms, d.feedback, d.first_repeat_db
            );
            assert!((d.time_ms - t * 1000.0).abs() < 2.0, "{t}: {d:?}");
            assert!((d.feedback - fb).abs() < 0.1, "{fb}: {d:?}");
            assert!(
                (d.first_repeat_db - 20.0 * mix.log10()).abs() < 2.5,
                "{mix}: {d:?}"
            );
            assert!(d.repeat_hf_db.abs() < 1.5, "{d:?}");
        }
        let d = delay(
            &feedback_delay(&dry, fs, 0.375, 0.6, 0.5, None),
            fs,
            Some(120.0),
            1.0,
        )
        .unwrap();
        assert_eq!(d.note.unwrap().0, "1/8D");
        // Dark repeats.
        let y = feedback_delay(&dry, fs, 0.375, 0.6, 0.5, Some(2500.0));
        let d = delay(&y, fs, None, 1.0).unwrap();
        assert!(
            (d.time_ms - 375.0).abs() < 2.0 && d.repeat_hf_db < -6.0,
            "{d:?}"
        );
        // Removing the measured delay restores the dry signal.
        let y = feedback_delay(&dry, fs, 0.375, 0.6, 0.5, None);
        let d = delay(&y, fs, None, 1.0).unwrap();
        let x = remove_delay(&y, fs, &d);
        let err: f32 = x
            .iter()
            .zip(&dry)
            .map(|(a, b)| (a - b) * (a - b))
            .sum::<f32>()
            / dry.iter().map(|v| v * v).sum::<f32>();
        assert!(err < 0.02, "residual {err}");
        // No delay → none.
        assert!(delay(&dry, fs, None, 1.0).is_none());
    }
}
