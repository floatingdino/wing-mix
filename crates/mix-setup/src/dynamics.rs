//! Dynamics: crest factor, loudness range, attack/body envelope, an inferred-compression proxy and
//! gate/expander evidence.
//!
//! - **Crest**: sample peak over active RMS ([`crate::gain::active_rms_db`]).
//! - **Loudness range**: unweighted LRA (3 s blocks, 0.5 s hop, absolute gate -70 dBFS, relative gate -20 dB,
//!   p95 - p10); momentary range: the same on 400 ms blocks.
//! - **Transient-to-body**: per hit, mean power of the first 20 ms over that of 20..200 ms (dB), median.
//! - **Compression proxy**: an uncompressed (linear) source keeps the same envelope shape at every velocity;
//!   a compressor changes the shape with level. Per hit: peak level `P` and body level relative to it
//!   (`B - P`, body = 30..150 ms after the peak, 5 ms RMS). The regression slope `s = d(B-P)/dP` is 0 for a
//!   linear source and negative under compression (loud hits lose body). `gr_proxy_db = -s × spread(P)` (p90 -
//!   p10 of the hit levels) estimates the gain-reduction swing across the performance; `score =
//!   clamp(-s / 0.4)`. Without enough hits (< 6) the same regression runs on 400 ms blocks (crest vs level).
//! - **Gate / expander evidence**: noise floor between hits (p10 of 10 ms RMS in each gap, median), and per hit
//!   whether its decay *steepens* into the floor (truncation: the last 15 ms fall > 3× faster than the 30..100
//!   ms before, and faster than 400 dB/s) instead of flattening into it as a natural decay does.

use crate::onsets::Hit;
use crate::util::{linreg, mean_sq, median, percentile, pow_db, rms_env_db};

/// Inferred compression.
#[derive(Clone, Debug)]
pub struct CompressionEstimate {
    /// 0 = linear, 1 = heavily compressed.
    pub score: f32,
    /// Estimated gain-reduction swing across the material (dB).
    pub gr_proxy_db: f32,
    /// Regression slope of (body - peak) or crest vs level (dB/dB).
    pub slope: f32,
    /// Spread (p90 - p10) of hit / block levels (dB).
    pub level_spread_db: f32,
    /// Hits (or blocks) used.
    pub n: usize,
    pub confidence: f32,
}

/// Gate / expander evidence.
#[derive(Clone, Debug)]
pub struct GateEvidence {
    /// Floor between hits (dBFS) and relative to the median hit peak (dB).
    pub floor_dbfs: f32,
    pub floor_rel_peak_db: f32,
    /// Fraction of hits whose tail is cut off.
    pub truncated_fraction: f32,
    /// Median onset-to-cut time of truncated hits (ms) — the gate's effective hold + release.
    pub truncation_ms: Option<f32>,
    pub likely_gated: bool,
    pub confidence: f32,
}

/// Dynamics measurements.
#[derive(Clone, Debug)]
pub struct DynamicsReport {
    pub crest_db: f32,
    pub lra_db: f32,
    pub momentary_range_db: f32,
    pub transient_to_body_db: Option<f32>,
    pub compression: CompressionEstimate,
    /// Only for sources with ≥ 3 hits.
    pub gate: Option<GateEvidence>,
}

fn range_db(x: &[f32], fs: f32, win_s: f32, hop_s: f32) -> f32 {
    let w = (win_s * fs) as usize;
    let h = (hop_s * fs) as usize;
    if x.len() < w || h == 0 {
        return 0.0;
    }
    let b: Vec<f32> = (0..=(x.len() - w) / h)
        .map(|k| pow_db(mean_sq(&x[k * h..k * h + w])))
        .filter(|v| *v > -70.0)
        .collect();
    if b.is_empty() {
        return 0.0;
    }
    let mean = pow_db(b.iter().map(|v| 10f32.powf(v / 10.0)).sum::<f32>() / b.len() as f32);
    let g: Vec<f32> = b.into_iter().filter(|v| *v > mean - 20.0).collect();
    percentile(&g, 0.95) - percentile(&g, 0.10)
}

/// Compression proxy from hits (≥ 6) or 400 ms blocks.
pub fn compression(x: &[f32], fs: f32, hits: &[Hit]) -> CompressionEstimate {
    let hop = (fs / 1000.0) as usize;
    let mut lv = Vec::new();
    let mut shape = Vec::new();
    if hits.len() >= 6 {
        for h in hits {
            let env = rms_env_db(&x[h.onset..h.end], hop, (0.005 * fs) as usize);
            if env.len() < 160 {
                continue;
            }
            let (ip, p) = env[..env.len().min(40)].iter().enumerate().fold(
                (0, f32::MIN),
                |(bi, bv), (i, v)| if *v > bv { (i, *v) } else { (bi, bv) },
            );
            let a = ip + 30;
            let b = (ip + 150).min(env.len());
            if b <= a + 10 {
                continue;
            }
            let body = pow_db(
                env[a..b].iter().map(|v| 10f32.powf(v / 10.0)).sum::<f32>() / (b - a) as f32,
            );
            lv.push(p);
            shape.push(body - p);
        }
    }
    let from_hits = lv.len() >= 6;
    if !from_hits {
        lv.clear();
        shape.clear();
        let w = (0.4 * fs) as usize;
        let mut s = 0;
        while s + w <= x.len() {
            let seg = &x[s..s + w];
            let l = pow_db(mean_sq(seg));
            if l > -60.0 {
                lv.push(l);
                shape.push(crate::util::amp_db(crate::util::peak_abs(seg)) - l);
            }
            s += w / 2;
        }
    }
    let spread = percentile(&lv, 0.9) - percentile(&lv, 0.1);
    let slope = if spread > 1.0 {
        linreg(&lv, &shape).map(|v| v.1).unwrap_or(0.0)
    } else {
        0.0
    };
    let n = lv.len();
    CompressionEstimate {
        score: (-slope / 0.4).clamp(0.0, 1.0),
        gr_proxy_db: (-slope * spread).max(0.0),
        slope,
        level_spread_db: spread,
        n,
        // A small level spread cannot reveal level dependence.
        confidence: ((n as f32 / 12.0).min(1.0)
            * (spread / 12.0).clamp(0.2, 1.0)
            * if from_hits { 1.0 } else { 0.6 })
        .clamp(0.0, 1.0),
    }
}

/// Gate evidence from the hits' gaps and tails (`None` with fewer than 3 hits).
pub fn gate_evidence(x: &[f32], fs: f32, hits: &[Hit]) -> Option<GateEvidence> {
    if hits.len() < 3 {
        return None;
    }
    let hop = (fs / 1000.0) as usize;
    let mut floors = Vec::new();
    for h in hits {
        let a = h.peak + (0.05 * fs) as usize;
        let b = h.end.saturating_sub((0.005 * fs) as usize);
        if b > a + (0.03 * fs) as usize {
            let e = rms_env_db(&x[a..b], hop, (0.01 * fs) as usize);
            floors.push(percentile(&e, 0.1));
        }
    }
    if floors.is_empty() {
        return None;
    }
    let floor = median(&floors);
    let peak = median(&hits.iter().map(|h| h.peak_db).collect::<Vec<_>>());
    let mut cuts = Vec::new();
    let mut n_eval = 0;
    for h in hits {
        let env = rms_env_db(&x[h.peak..h.end], hop, (0.003 * fs) as usize);
        let Some(tf) = env.iter().position(|v| *v < floor + 6.0) else {
            continue;
        };
        if tf < 110 {
            continue;
        }
        n_eval += 1;
        let t: Vec<f32> = (0..env.len()).map(|i| i as f32 / 1000.0).collect();
        let late = linreg(&t[tf - 15..tf], &env[tf - 15..tf])
            .map(|v| v.1)
            .unwrap_or(0.0);
        let early = linreg(&t[tf - 100..tf - 30], &env[tf - 100..tf - 30])
            .map(|v| v.1)
            .unwrap_or(0.0);
        if late < -400.0 && late < 3.0 * early.min(-1.0) {
            cuts.push((tf + (h.peak - h.onset) / hop) as f32);
        }
    }
    let frac = if n_eval > 0 {
        cuts.len() as f32 / n_eval as f32
    } else {
        0.0
    };
    let floor_rel = floor - peak;
    let likely = frac >= 0.5 || (floor < -110.0 && floor_rel < -70.0);
    Some(GateEvidence {
        floor_dbfs: floor,
        floor_rel_peak_db: floor_rel,
        truncated_fraction: frac,
        truncation_ms: if cuts.is_empty() {
            None
        } else {
            Some(median(&cuts))
        },
        likely_gated: likely,
        confidence: ((n_eval as f32 / 6.0).min(1.0) * (2.0 * (frac - 0.5).abs()).max(0.3))
            .clamp(0.0, 1.0),
    })
}

/// Transient-to-body ratio (dB, median over hits).
pub fn transient_to_body_db(x: &[f32], fs: f32, hits: &[Hit]) -> Option<f32> {
    let a = (0.02 * fs) as usize;
    let b = (0.2 * fs) as usize;
    let v: Vec<f32> = hits
        .iter()
        .filter(|h| h.len() >= b)
        .map(|h| {
            pow_db(mean_sq(&x[h.onset..h.onset + a]))
                - pow_db(mean_sq(&x[h.onset + a..h.onset + b]))
        })
        .collect();
    if v.is_empty() {
        None
    } else {
        Some(median(&v))
    }
}

/// All dynamics measurements on mono `x`.
pub fn analyse(x: &[f32], fs: f32, hits: &[Hit], bleed_factor: f32) -> DynamicsReport {
    let act = crate::gain::active_rms_db(x, fs);
    let mut comp = compression(x, fs, hits);
    comp.confidence *= bleed_factor;
    let gate = gate_evidence(x, fs, hits).map(|mut g| {
        g.confidence *= bleed_factor;
        g
    });
    DynamicsReport {
        crest_db: crate::util::amp_db(crate::util::peak_abs(x)) - act,
        lra_db: range_db(x, fs, 3.0, 0.5),
        momentary_range_db: range_db(x, fs, 0.4, 0.1),
        transient_to_body_db: transient_to_body_db(x, fs, hits),
        compression: comp,
        gate,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onsets::{detect, OnsetParams};
    use crate::synth::{drum_hit, DrumSpec, Rng, LEAD_IN};

    /// Tom hits every 0.5 s with velocities over 24 dB and a -70 dBFS noise floor; `gate_ms` truncates each hit.
    fn toms(gate_ms: Option<f32>) -> Vec<f32> {
        let fs = 48000.0;
        let n = 10 * 48000 + LEAD_IN;
        let mut x = vec![0.0f32; n];
        let mut r = Rng::new(4);
        for k in 0..19 {
            let s = LEAD_IN + k * 24000;
            let vel = 0.6 * 10f32.powf(-24.0 * r.uniform() / 20.0);
            let h = drum_hit(&DrumSpec::tom(120.0), fs, vel, k as u64);
            for (i, v) in h.iter().enumerate().take(24000) {
                let g = match gate_ms {
                    Some(ms) => {
                        let t = i as f32 / fs * 1000.0;
                        (1.0 - (t - ms) / 3.0).clamp(0.0, 1.0)
                    }
                    None => 1.0,
                };
                x[s + i] += v * g;
            }
        }
        let mut nr = Rng::new(8);
        x.iter_mut().for_each(|v| *v += 5.5e-4 * nr.bipolar());
        x
    }

    #[test]
    fn gate_truncation_is_detected() {
        let fs = 48000.0;
        for (g, expect) in [(None, false), (Some(150.0), true)] {
            let x = toms(g);
            let hits = detect(&x, fs, &OnsetParams::default());
            assert!(hits.len() >= 15, "{}", hits.len());
            let ev = gate_evidence(&x, fs, &hits).unwrap();
            assert_eq!(ev.likely_gated, expect, "{g:?}: {ev:?}");
            if let Some(ms) = g {
                let t = ev.truncation_ms.unwrap();
                assert!((t - ms).abs() < 20.0, "{t}");
            }
            if g.is_some() {
                assert!((ev.floor_dbfs + 70.0).abs() < 4.0, "{}", ev.floor_dbfs);
            }
        }
    }

    #[test]
    fn linear_source_has_no_compression() {
        let fs = 48000.0;
        let x = toms(None);
        let hits = detect(&x, fs, &OnsetParams::default());
        let c = compression(&x, fs, &hits);
        assert!(c.score < 0.15 && c.level_spread_db > 10.0, "{c:?}");
        // Hand-made compression: loud hits lose body (gain falls 0.5 dB per dB over -20 dBFS after 20 ms).
        let mut y = x.clone();
        for h in &hits {
            let over = (h.peak_db + 20.0).max(0.0);
            let g = 10f32.powf(-0.5 * over / 20.0);
            y[h.onset + (0.02 * fs) as usize..h.end]
                .iter_mut()
                .for_each(|v| *v *= g);
        }
        let c2 = compression(&y, fs, &hits);
        assert!(c2.score > c.score + 0.3 && c2.gr_proxy_db > 3.0, "{c2:?}");
    }

    #[test]
    fn ranges_and_transients() {
        let fs = 48000.0;
        let x = toms(None);
        let hits = detect(&x, fs, &OnsetParams::default());
        let d = analyse(&x, fs, &hits, 1.0);
        assert!(d.crest_db > 6.0);
        let t = d.transient_to_body_db.unwrap();
        assert!(t > 0.0, "{t}");
        // Steady noise has ~0 range.
        let mut r = Rng::new(2);
        let n: Vec<f32> = (0..(fs as usize * 8)).map(|_| 0.1 * r.bipolar()).collect();
        let dn = analyse(&n, fs, &[], 1.0);
        assert!(
            dn.lra_db < 0.5 && dn.momentary_range_db < 1.0,
            "{} {}",
            dn.lra_db,
            dn.momentary_range_db
        );
    }
}
