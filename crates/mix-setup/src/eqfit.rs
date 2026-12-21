//! Fit a small parametric EQ (broadband gain, low cut, low/high shelf, ≤ 4 peaks) to a difference curve.
//!
//! The planner (mix-engine) generates EQ moves per diagnosed problem and has no curve fit to reuse (and
//! mix-setup sits below it), so this is a standalone fit, used to express "source A sounds like source B with
//! these moves" in console terms. Bands are RBJ cookbook designs evaluated analytically (the WING STD EQ differs
//! by fractions of a dB at the same settings; the ground-truth test renders the real WING EQ and recovers its
//! curve within ±1.5 dB).
//!
//! Method (greedy + joint coordinate descent):
//! 1. The broadband gain is the median of the residual at every evaluation (robust "flat" level: an EQ leaves
//!    most of the spectrum alone).
//! 2. A low cut (Butterworth 12/24 dB/oct, grid over 20..500 Hz) is tried when the curve falls steeply at its
//!    bottom end.
//! 3. Repeatedly, each candidate (low shelf, high shelf, peaks at the three largest residual extrema with Q
//!    from their half-gain widths) is initialised from the residual and refined alone; the best one is kept when
//!    it reduces the weighted RMS error by > 0.15 dB and its gain is ≥ `min_gain_db`. Stops when the RMS error
//!    is below `target_rms_db` or no candidate helps; then every band is refined jointly (coordinate descent in
//!    log-frequency / dB / log-Q with step halving). Joint refinement after every step let early bands grow
//!    broad and lock in a poor decomposition. The greedy pass runs twice (best-candidate-first and
//!    shelves-first) and the lower error (+0.03 dB per band) wins.

use crate::util::Biquad;

/// Fit settings.
#[derive(Clone, Debug)]
pub struct EqFitOptions {
    /// Sample rate of the analytic designs.
    pub fs: f32,
    pub max_peaks: usize,
    pub allow_low_cut: bool,
    pub allow_shelves: bool,
    /// Peaks/shelves smaller than this are not added.
    pub min_gain_db: f32,
    /// Largest cut (and boost) of a band (dB, magnitude).
    pub max_gain_db: f32,
    /// Largest boost (dB) when lower than `max_gain_db` ("cut before boost"): the fit itself respects it, so the
    /// bands it returns are a consistent solution (capping a fitted boost afterwards leaves its neighbours
    /// compensating for a boost that is not there; M076).
    pub max_boost_db: Option<f32>,
    pub q_min: f32,
    pub q_max: f32,
    /// Stop once the weighted RMS error is below this.
    pub target_rms_db: f32,
}

impl EqFitOptions {
    /// A band gain clamped to the cut/boost limits.
    pub fn clamp_gain(&self, g: f32) -> f32 {
        let boost = self
            .max_boost_db
            .map_or(self.max_gain_db, |b| b.min(self.max_gain_db));
        g.clamp(-self.max_gain_db, boost)
    }
}

impl Default for EqFitOptions {
    fn default() -> Self {
        EqFitOptions {
            fs: 48000.0,
            max_peaks: 4,
            allow_low_cut: true,
            allow_shelves: true,
            min_gain_db: 1.0,
            max_gain_db: 15.0,
            max_boost_db: None,
            q_min: 0.4,
            q_max: 10.0,
            target_rms_db: 0.3,
        }
    }
}

/// One EQ band.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Band {
    /// Butterworth high-pass, `slope` 12 or 24 dB/oct.
    LowCut {
        freq: f32,
        slope: u8,
    },
    LowShelf {
        freq: f32,
        gain_db: f32,
    },
    HighShelf {
        freq: f32,
        gain_db: f32,
    },
    Peak {
        freq: f32,
        gain_db: f32,
        q: f32,
    },
}

impl Band {
    /// Magnitude (dB) at `f`.
    pub fn mag_db(&self, fs: f32, f: f32) -> f32 {
        match *self {
            Band::LowCut { freq, slope } => {
                let n = if slope >= 24 { 4 } else { 2 };
                -10.0 * (1.0 + (freq / f).powi(2 * n)).log10()
            }
            Band::LowShelf { freq, gain_db } => {
                Biquad::shelf(fs as f64, freq as f64, gain_db as f64, false)
                    .mag_db(fs as f64, f as f64) as f32
            }
            Band::HighShelf { freq, gain_db } => {
                Biquad::shelf(fs as f64, freq as f64, gain_db as f64, true)
                    .mag_db(fs as f64, f as f64) as f32
            }
            Band::Peak { freq, gain_db, q } => {
                Biquad::peaking(fs as f64, freq as f64, gain_db as f64, q as f64)
                    .mag_db(fs as f64, f as f64) as f32
            }
        }
    }

    fn params(&self) -> Vec<f32> {
        match *self {
            Band::LowCut { freq, .. } => vec![freq.log2()],
            Band::LowShelf { freq, gain_db } | Band::HighShelf { freq, gain_db } => {
                vec![freq.log2(), gain_db]
            }
            Band::Peak { freq, gain_db, q } => vec![freq.log2(), gain_db, q.log2()],
        }
    }

    fn with(&self, p: &[f32], o: &EqFitOptions) -> Band {
        let f = p[0].exp2().clamp(20.0, 20000.0);
        let g = |v: f32| o.clamp_gain(v);
        match *self {
            Band::LowCut { slope, .. } => Band::LowCut {
                freq: f.min(1000.0),
                slope,
            },
            Band::LowShelf { .. } => Band::LowShelf {
                freq: f.min(2000.0),
                gain_db: g(p[1]),
            },
            Band::HighShelf { .. } => Band::HighShelf {
                freq: f.max(500.0),
                gain_db: g(p[1]),
            },
            Band::Peak { .. } => Band::Peak {
                freq: f,
                gain_db: g(p[1]),
                q: p[2].exp2().clamp(o.q_min, o.q_max),
            },
        }
    }

    fn gain(&self) -> f32 {
        match *self {
            Band::LowCut { .. } => 0.0,
            Band::LowShelf { gain_db, .. }
            | Band::HighShelf { gain_db, .. }
            | Band::Peak { gain_db, .. } => gain_db,
        }
    }
}

/// Fitted EQ.
#[derive(Clone, Debug, PartialEq)]
pub struct EqFit {
    /// Broadband gain (dB): a level difference, not an EQ move (trim/fader).
    pub gain_db: f32,
    pub bands: Vec<Band>,
    /// Weighted RMS / max abs error of the fitted curve over the fitted points (dB).
    pub rms_error_db: f32,
    pub max_error_db: f32,
    /// Weighted RMS of the curve after removing the gain only (how much EQ difference there was).
    pub initial_rms_db: f32,
    pub fs: f32,
}

impl EqFit {
    /// Curve (dB, including `gain_db`) at `f`.
    pub fn curve_db(&self, f: f32) -> f32 {
        self.gain_db + self.bands.iter().map(|b| b.mag_db(self.fs, f)).sum::<f32>()
    }

    /// Peaking bands.
    pub fn peaks(&self) -> impl Iterator<Item = &Band> {
        self.bands.iter().filter(|b| matches!(b, Band::Peak { .. }))
    }
}

struct Problem<'a> {
    f: &'a [f32],
    t: &'a [f32],
    w: Vec<f32>,
    o: &'a EqFitOptions,
}

impl Problem<'_> {
    fn resp(&self, bands: &[Band]) -> Vec<f32> {
        self.f
            .iter()
            .map(|&f| bands.iter().map(|b| b.mag_db(self.o.fs, f)).sum())
            .collect()
    }

    /// (gain, weighted rms, max abs) for `bands`.
    fn eval(&self, bands: &[Band]) -> (f32, f32, f32) {
        let r = self.resp(bands);
        let ws: f32 = self.w.iter().sum::<f32>().max(1e-9);
        // Broadband gain: median of the residual over the weighted points (robust: an EQ leaves most of the
        // spectrum alone, so the median is the "flat" level and peaks/shelves stand out from it).
        let d: Vec<f32> = (0..r.len())
            .filter(|&i| self.w[i] > 0.0)
            .map(|i| self.t[i] - r[i])
            .collect();
        let gain = crate::util::median(&d);
        let mut se = 0.0;
        let mut mx = 0.0f32;
        for i in 0..r.len() {
            let e = self.t[i] - r[i] - gain;
            se += self.w[i] * e * e;
            mx = mx.max(e.abs() * (self.w[i] > 0.0) as u8 as f32);
        }
        (gain, (se / ws).sqrt(), mx)
    }

    fn err(&self, bands: &[Band]) -> f32 {
        self.eval(bands).1
    }

    fn residual(&self, bands: &[Band]) -> Vec<f32> {
        let r = self.resp(bands);
        let (g, _, _) = self.eval(bands);
        self.t.iter().zip(&r).map(|(t, r)| t - r - g).collect()
    }

    /// Coordinate descent over the bands selected by `which`.
    fn refine(&self, bands: &mut [Band], which: &[usize], iters: usize) {
        let mut best = self.err(bands);
        let mut steps: Vec<Vec<f32>> = which
            .iter()
            .map(|&i| match bands[i] {
                Band::LowCut { .. } => vec![0.25],
                Band::LowShelf { .. } | Band::HighShelf { .. } => vec![0.25, 1.0],
                Band::Peak { .. } => vec![0.15, 1.0, 0.3],
            })
            .collect();
        for _ in 0..iters {
            let mut improved = false;
            for (k, &bi) in which.iter().enumerate() {
                let mut p = bands[bi].params();
                for j in 0..p.len() {
                    for dir in [1.0f32, -1.0] {
                        let old = p[j];
                        p[j] = old + dir * steps[k][j];
                        let cand = bands[bi].with(&p, self.o);
                        let saved = bands[bi];
                        bands[bi] = cand;
                        let e = self.err(bands);
                        if e < best - 1e-5 {
                            best = e;
                            improved = true;
                            p = cand.params();
                            break;
                        }
                        bands[bi] = saved;
                        p[j] = old;
                    }
                }
            }
            if !improved {
                let mut small = true;
                for s in steps.iter_mut() {
                    for v in s.iter_mut() {
                        *v *= 0.5;
                        if *v > 0.004 {
                            small = false;
                        }
                    }
                }
                if small {
                    break;
                }
            }
        }
    }
}

/// Fit an EQ to `target_db` sampled at `freqs` (ascending Hz). `weights` (≥ 0) mark how much each point counts
/// (0 = ignore); `None` = all 1.
pub fn fit(freqs: &[f32], target_db: &[f32], weights: Option<&[f32]>, o: &EqFitOptions) -> EqFit {
    let w = weights
        .map(|w| w.to_vec())
        .unwrap_or_else(|| vec![1.0; freqs.len()]);
    let pb = Problem {
        f: freqs,
        t: target_db,
        w,
        o,
    };
    let mut bands: Vec<Band> = Vec::new();
    let initial = pb.err(&bands);
    let valid: Vec<usize> = (0..freqs.len()).filter(|&i| pb.w[i] > 0.0).collect();
    if valid.len() < 4 {
        let (g, e, m) = pb.eval(&bands);
        return EqFit {
            gain_db: g,
            bands,
            rms_error_db: e,
            max_error_db: m,
            initial_rms_db: initial,
            fs: o.fs,
        };
    }
    // 1. Low cut when the bottom end falls steeply.
    if o.allow_low_cut {
        let r = pb.residual(&bands);
        let i0 = valid[0];
        let i1 = valid
            .iter()
            .cloned()
            .find(|&i| freqs[i] >= freqs[i0] * 2.0)
            .unwrap_or(i0);
        let slope = if i1 > i0 {
            (r[i1] - r[i0]) / (freqs[i1] / freqs[i0]).log2()
        } else {
            0.0
        };
        if slope > 8.0 && r[i0] < -6.0 {
            let mut best: Option<(f32, Band)> = None;
            for s in [12u8, 24] {
                let mut f = 20.0f32;
                while f <= 500.0 {
                    let b = [Band::LowCut { freq: f, slope: s }];
                    let e = pb.err(&b);
                    if best.as_ref().is_none_or(|(be, _)| e < *be) {
                        best = Some((e, b[0]));
                    }
                    f *= 2f32.powf(1.0 / 12.0);
                }
            }
            if let Some((e, b)) = best {
                if e < pb.err(&bands) - 0.3 {
                    bands.push(b);
                    pb.refine(&mut bands, &[0], 60);
                }
            }
        }
    }
    // 2. Greedy shelves / peaks, two orders (best candidate first / shelves first); keep the better.
    let a = greedy(&pb, bands.clone(), false);
    let b = greedy(&pb, bands, true);
    let score = |v: &[Band]| pb.err(v) + 0.03 * v.len() as f32;

    let bands = if score(&b) < score(&a) { b } else { a };
    let (g, e, m) = pb.eval(&bands);
    EqFit {
        gain_db: g,
        bands,
        rms_error_db: e,
        max_error_db: m,
        initial_rms_db: initial,
        fs: o.fs,
    }
}

fn greedy(pb: &Problem<'_>, mut bands: Vec<Band>, shelves_first: bool) -> Vec<Band> {
    let o = pb.o;
    let mut shelf_phase = shelves_first && o.allow_shelves;
    loop {
        let cur = pb.err(&bands);
        if cur < o.target_rms_db {
            break;
        }
        let r = pb.residual(&bands);
        let has_ls = bands.iter().any(|b| matches!(b, Band::LowShelf { .. }));
        let has_hs = bands.iter().any(|b| matches!(b, Band::HighShelf { .. }));
        let n_pk = bands
            .iter()
            .filter(|b| matches!(b, Band::Peak { .. }))
            .count();
        let mut cands: Vec<Band> = Vec::new();
        if o.allow_shelves && !has_ls {
            cands.push(best_shelf(pb, &bands, &r, false));
        }
        if o.allow_shelves && !has_hs {
            cands.push(best_shelf(pb, &bands, &r, true));
        }
        if n_pk < o.max_peaks && !(shelf_phase && !cands.is_empty()) {
            // not on top of a peak already placed (two bells a tenth of an octave apart doubling one cut)
            cands.extend(peaks_from_residual(pb, &r, 3).into_iter().filter(|c| {
                bands.iter().all(|b| match (b, c) {
                    (Band::Peak { freq: a, .. }, Band::Peak { freq: f, .. }) => {
                        (f / a).log2().abs() >= 0.5
                    }
                    _ => true,
                })
            }));
        }
        let mut best: Option<(f32, Vec<Band>)> = None;
        for c in cands {
            let mut trial = bands.clone();
            trial.push(c);
            let last = trial.len() - 1;
            pb.refine(&mut trial, &[last], 40);
            if trial[last].gain().abs() < o.min_gain_db {
                continue;
            }
            let e = pb.err(&trial);
            if best.as_ref().is_none_or(|(be, _)| e < *be) {
                best = Some((e, trial));
            }
        }
        let min_gain = if shelf_phase { 0.05 } else { 0.15 };
        match best {
            Some((e, trial)) if e < cur - min_gain => bands = trial,
            _ if shelf_phase => shelf_phase = false,
            _ => break,
        }
        if shelf_phase
            && bands
                .iter()
                .filter(|b| matches!(b, Band::LowShelf { .. } | Band::HighShelf { .. }))
                .count()
                == 2
        {
            shelf_phase = false;
        }
    }
    // Joint refinement only at the end: refining everything after each step lets the first bands grow broad to
    // explain features the later bands should take (a local minimum the greedy cannot leave).
    let all: Vec<usize> = (0..bands.len()).collect();
    pb.refine(&mut bands, &all, 150);
    merge_stacked(pb, &mut bands);
    bands
}

/// Peaks of the same sign less than half an octave apart become one (the joint refinement can slide two bands
/// onto one place to go beyond the gain limit; M076). The merged band sits at their gain-weighted log-mean
/// frequency with the summed gain (clamped) and the broader Q, refined alone.
fn merge_stacked(pb: &Problem<'_>, bands: &mut Vec<Band>) {
    loop {
        let mut pair = None;
        'find: for i in 0..bands.len() {
            for j in i + 1..bands.len() {
                if let (
                    Band::Peak {
                        freq: fa,
                        gain_db: ga,
                        q: qa,
                    },
                    Band::Peak {
                        freq: fb,
                        gain_db: gb,
                        q: qb,
                    },
                ) = (bands[i], bands[j])
                {
                    if ga.signum() == gb.signum() && (fa / fb).log2().abs() < 0.5 {
                        let w = ga.abs() / (ga.abs() + gb.abs()).max(1e-6);
                        let f = (w * fa.log2() + (1.0 - w) * fb.log2()).exp2();
                        pair = Some((
                            i,
                            j,
                            Band::Peak {
                                freq: f,
                                gain_db: pb.o.clamp_gain(ga + gb),
                                q: qa.min(qb),
                            },
                        ));
                        break 'find;
                    }
                }
            }
        }
        let Some((i, j, merged)) = pair else {
            return;
        };
        bands.remove(j);
        bands[i] = merged;
        pb.refine(bands, &[i], 60);
    }
}

fn best_shelf(pb: &Problem<'_>, bands: &[Band], r: &[f32], high: bool) -> Band {
    let mut best: Option<(f32, Band)> = None;
    let (mut f, end) = if high {
        (1000.0f32, 16000.0)
    } else {
        (40.0f32, 800.0)
    };
    while f <= end {
        // Gain: weighted mean residual beyond the corner minus the mean of the rest.
        let (mut a, mut wa, mut b, mut wb) = (0.0, 0.0, 0.0, 0.0);
        for i in 0..r.len() {
            let beyond = if high { pb.f[i] >= f } else { pb.f[i] <= f };
            if beyond {
                a += r[i] * pb.w[i];
                wa += pb.w[i];
            } else {
                b += r[i] * pb.w[i];
                wb += pb.w[i];
            }
        }
        if wa > 0.0 && wb > 0.0 {
            let g = pb.o.clamp_gain(a / wa - b / wb);
            let band = if high {
                Band::HighShelf {
                    freq: f,
                    gain_db: g,
                }
            } else {
                Band::LowShelf {
                    freq: f,
                    gain_db: g,
                }
            };
            let mut t = bands.to_vec();
            t.push(band);
            let e = pb.err(&t);
            if best.as_ref().is_none_or(|(be, _)| e < *be) {
                best = Some((e, band));
            }
        }
        f *= 2f32.powf(1.0 / 6.0);
    }
    best.map(|b| b.1).unwrap_or(if high {
        Band::HighShelf {
            freq: 8000.0,
            gain_db: 0.0,
        }
    } else {
        Band::LowShelf {
            freq: 100.0,
            gain_db: 0.0,
        }
    })
}

/// Peak candidates at the `n` largest local extrema of the weighted residual (≥ 1/2 octave apart), Q from the
/// half-gain width.
fn peaks_from_residual(pb: &Problem<'_>, r: &[f32], n: usize) -> Vec<Band> {
    let mut idx: Vec<usize> = (0..r.len()).filter(|&i| pb.w[i] > 0.0).collect();
    idx.sort_by(|&a, &b| (r[b].abs() * pb.w[b]).total_cmp(&(r[a].abs() * pb.w[a])));
    let mut picked: Vec<usize> = Vec::new();
    for i in idx {
        if picked.len() >= n {
            break;
        }
        if r[i].abs() < pb.o.min_gain_db * 0.5 {
            break;
        }
        if picked
            .iter()
            .all(|&j| (pb.f[i] / pb.f[j]).log2().abs() >= 0.5)
        {
            picked.push(i);
        }
    }
    picked.into_iter().map(|i| peak_at(pb, r, i)).collect()
}

fn peak_at(pb: &Problem<'_>, r: &[f32], i: usize) -> Band {
    let g = r[i];
    // Half-gain width.
    let half = g.abs() * 0.5;
    let mut lo = i;
    while lo > 0 && r[lo - 1] * g.signum() > half {
        lo -= 1;
    }
    let mut hi = i;
    while hi + 1 < r.len() && r[hi + 1] * g.signum() > half {
        hi += 1;
    }
    let f_lo = if lo > 0 {
        (pb.f[lo] * pb.f[lo - 1]).sqrt()
    } else {
        pb.f[lo] / 1.06
    };
    let f_hi = if hi + 1 < r.len() {
        (pb.f[hi] * pb.f[hi + 1]).sqrt()
    } else {
        pb.f[hi] * 1.06
    };
    let bw = (f_hi / f_lo).log2().max(0.1);
    let q = (2f32.powf(bw)).sqrt() / (2f32.powf(bw) - 1.0);
    Band::Peak {
        freq: pb.f[i],
        // M076: a deep notch in the residual (-17 dB) was returned as is when no refinement step improved on it
        gain_db: pb.o.clamp_gain(g),
        q: q.clamp(pb.o.q_min, pb.o.q_max),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid() -> Vec<f32> {
        (0..60)
            .map(|k| 25.0 * 2f32.powf(k as f32 / 6.0))
            .filter(|f| *f < 18000.0)
            .collect()
    }

    #[test]
    fn recovers_an_analytic_curve() {
        let f = grid();
        let truth = [
            Band::LowShelf {
                freq: 120.0,
                gain_db: 4.0,
            },
            Band::Peak {
                freq: 400.0,
                gain_db: -6.0,
                q: 2.0,
            },
            Band::Peak {
                freq: 3000.0,
                gain_db: 5.0,
                q: 1.0,
            },
            Band::HighShelf {
                freq: 9000.0,
                gain_db: -3.0,
            },
        ];
        let t: Vec<f32> = f
            .iter()
            .map(|&x| 2.0 + truth.iter().map(|b| b.mag_db(48000.0, x)).sum::<f32>())
            .collect();
        let r = fit(&f, &t, None, &EqFitOptions::default());
        assert!(r.max_error_db < 0.8, "{r:?}");
        assert!((r.gain_db - 2.0).abs() < 1.0, "{}", r.gain_db);
        assert!(r.bands.len() <= 7);
        // The -6 dB cut at 400 Hz is found.
        assert!(r.peaks().any(|b| matches!(b, Band::Peak { freq, gain_db, .. } if (*freq / 400.0).log2().abs() < 0.2 && *gain_db < -4.0)), "{r:?}");
    }

    #[test]
    fn finds_a_low_cut() {
        let f = grid();
        let lc = Band::LowCut {
            freq: 90.0,
            slope: 24,
        };
        let t: Vec<f32> = f.iter().map(|&x| lc.mag_db(48000.0, x)).collect();
        let r = fit(&f, &t, None, &EqFitOptions::default());
        assert!(r.max_error_db < 1.0, "{r:?}");
        match r.bands[0] {
            Band::LowCut { freq, .. } => assert!((freq / 90.0).log2().abs() < 0.2, "{freq}"),
            b => panic!("{b:?}"),
        }
    }

    /// M076: a deep notch and a big bump in the target never come back beyond the gain limits, and with a boost
    /// cap the fit itself stays under it.
    #[test]
    fn gains_stay_within_the_cut_and_boost_limits() {
        let f = grid();
        let t: Vec<f32> = f
            .iter()
            .map(|&x| {
                let notch = Band::Peak {
                    freq: 1050.0,
                    gain_db: -26.0,
                    q: 3.0,
                };
                let bump = Band::Peak {
                    freq: 150.0,
                    gain_db: 10.0,
                    q: 1.0,
                };
                notch.mag_db(48000.0, x) + bump.mag_db(48000.0, x)
            })
            .collect();
        let o = EqFitOptions {
            max_peaks: 3,
            max_gain_db: 12.0,
            max_boost_db: Some(6.0),
            ..EqFitOptions::default()
        };
        let r = fit(&f, &t, None, &o);
        for b in &r.bands {
            let g = b.gain();
            assert!((-12.0 - 1e-3..=6.0 + 1e-3).contains(&g), "{b:?}");
        }
        // one cut for the notch, not two stacked bells
        let near: Vec<&Band> = r
            .peaks()
            .filter(|b| matches!(b, Band::Peak { freq, .. } if (freq / 1050.0).log2().abs() < 0.5))
            .collect();
        assert_eq!(near.len(), 1, "{:?}", r.bands);
    }

    /// M076 (real tom/bass channels): when the target needs more than the boost cap, the joint refinement stacked
    /// two capped bells on one frequency (+6 and +6 dB at 75 Hz), getting round the cap. One band per place.
    #[test]
    fn no_stacked_bells_beyond_the_cap() {
        let f = grid();
        for (fc, g) in [(75.0f32, 16.0f32), (290.0, -26.0)] {
            let t: Vec<f32> = f
                .iter()
                .map(|&x| {
                    Band::Peak {
                        freq: fc,
                        gain_db: g,
                        q: 1.2,
                    }
                    .mag_db(48000.0, x)
                })
                .collect();
            let o = EqFitOptions {
                max_peaks: 3,
                max_gain_db: 12.0,
                max_boost_db: Some(6.0),
                ..EqFitOptions::default()
            };
            let r = fit(&f, &t, None, &o);
            let near = r
                .peaks()
                .filter(|b| matches!(b, Band::Peak { freq, .. } if (freq / fc).log2().abs() < 0.5))
                .count();
            assert!(near <= 1, "{fc} Hz: {:?}", r.bands);
        }
    }

    #[test]
    fn flat_curve_needs_no_bands() {
        let f = grid();
        let t = vec![-3.0; f.len()];
        let r = fit(&f, &t, None, &EqFitOptions::default());
        assert!(r.bands.is_empty());
        assert!((r.gain_db + 3.0).abs() < 1e-4);
    }
}
