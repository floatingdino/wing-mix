//! Offline per-hit onset segmentation for setup analysis.
//!
//! A peak follower (instant attack, `release_s` release) is sampled every 0.5 ms in dB. A hit starts where the
//! envelope rises by more than `rise_db` above its minimum over the preceding `rise_window_s`, is within
//! `floor_rel_db` of the loudest envelope value, and at least `min_spacing_s` after the previous hit. The onset is
//! walked back to where the rise began (2 dB above the local minimum); the peak is the envelope maximum in the next
//! 30 ms; a hit ends at the next onset (or the end of the signal).
//!
//! The streaming detector in mix-analysis (spectral flux, one-hop latency) targets onset *rates*; this one targets
//! sample-accurate hit windows for per-hit pitch, decay and envelope measurements.

use crate::util::peak_env_db;
use crate::Instrument;

/// Detector settings.
#[derive(Clone, Copy, Debug)]
pub struct OnsetParams {
    pub rise_db: f32,
    pub rise_window_s: f32,
    pub min_spacing_s: f32,
    /// Hits quieter than the loudest envelope value by more than this are ignored (negative dB).
    pub floor_rel_db: f32,
    pub release_s: f32,
}

impl Default for OnsetParams {
    fn default() -> Self {
        OnsetParams {
            rise_db: 9.0,
            rise_window_s: 0.02,
            min_spacing_s: 0.06,
            floor_rel_db: -40.0,
            release_s: 0.03,
        }
    }
}

impl OnsetParams {
    /// Defaults tuned per instrument (low drums: slower release so a low fundamental never reads as a re-hit).
    pub fn for_instrument(i: Instrument) -> Self {
        let d = OnsetParams::default();
        match i {
            Instrument::Kick | Instrument::FloorTom | Instrument::Bass => OnsetParams {
                release_s: 0.05,
                min_spacing_s: 0.08,
                ..d
            },
            _ => d,
        }
    }
}

/// One segmented hit (sample indices into the analysed buffer).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub onset: usize,
    pub peak: usize,
    /// Peak-follower level at the peak (dBFS).
    pub peak_db: f32,
    /// Exclusive end: next onset or the end of the buffer.
    pub end: usize,
}

impl Hit {
    /// Samples from the onset to the end.
    pub fn len(&self) -> usize {
        self.end - self.onset
    }

    /// True when the hit has no samples.
    pub fn is_empty(&self) -> bool {
        self.end <= self.onset
    }
}

/// Detect hits in `x` (mono).
pub fn detect(x: &[f32], fs: f32, p: &OnsetParams) -> Vec<Hit> {
    let hop = ((fs / 2000.0).round() as usize).max(1);
    let env = peak_env_db(x, fs, hop, p.release_s);
    if env.is_empty() {
        return Vec::new();
    }
    let gmax = env.iter().cloned().fold(f32::MIN, f32::max);
    let gate = gmax + p.floor_rel_db;
    let w = ((p.rise_window_s * fs) as usize / hop).max(1);
    let spacing = ((p.min_spacing_s * fs) as usize / hop).max(1);
    let peak_w = ((0.03 * fs) as usize / hop).max(1);
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut last: Option<usize> = None;
    let mut t = 1;
    while t < env.len() {
        let a = t.saturating_sub(w);
        let lo = env[a..t].iter().cloned().fold(f32::MAX, f32::min);
        if env[t] - lo > p.rise_db && env[t] > gate && last.is_none_or(|l| t - l >= spacing) {
            // Walk back to the start of the rise.
            let mut s = t;
            while s > a && env[s - 1] > lo + 2.0 {
                s -= 1;
            }
            let pe = (t + peak_w).min(env.len());
            let (pk, _) = env[t..pe]
                .iter()
                .enumerate()
                .fold(
                    (0, f32::MIN),
                    |(bi, bv), (i, v)| if *v > bv { (i, *v) } else { (bi, bv) },
                );
            starts.push((s, t + pk));
            last = Some(t);
            t += spacing;
            continue;
        }
        t += 1;
    }
    let n = x.len();
    let mut hits = Vec::with_capacity(starts.len());
    for (i, &(s, pk)) in starts.iter().enumerate() {
        // Envelope frame f covers samples ..(f+1)*hop; onset at the frame's first sample.
        let onset = (s * hop).min(n);
        let end = starts
            .get(i + 1)
            .map(|&(ns, _)| (ns * hop).min(n))
            .unwrap_or(n);
        // Sample-accurate peak within the peak frame region.
        let pa = (pk.saturating_sub(1)) * hop;
        let pb = ((pk + 1) * hop).min(n);
        let peak = (pa..pb)
            .max_by(|&a, &b| x[a].abs().total_cmp(&x[b].abs()))
            .unwrap_or(onset);
        hits.push(Hit {
            onset,
            peak: peak.max(onset),
            peak_db: env[pk],
            end,
        });
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth;

    #[test]
    fn finds_every_hit_of_a_drum_track() {
        let fs = 48000.0;
        for (spec, n) in [
            (synth::DrumSpec::kick(50.0), 12),
            (synth::DrumSpec::snare(190.0), 12),
            (synth::DrumSpec::tom(110.0), 12),
        ] {
            let x = synth::drum_track(&spec, fs, 6.0, 0.5, 3);
            let hits = detect(&x, fs, &OnsetParams::default());
            assert_eq!(hits.len(), n, "{spec:?}");
            for (k, h) in hits.iter().enumerate() {
                let truth = (k as f32 * 0.5 * fs) as usize + synth::LEAD_IN;
                assert!(
                    (h.onset as i64 - truth as i64).abs() < (0.002 * fs) as i64,
                    "{} vs {}",
                    h.onset,
                    truth
                );
            }
        }
    }
}
