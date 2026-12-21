//! Drum tuning from segmented hits (kick, snare, toms).
//!
//! Per hit ([`crate::onsets`]):
//! - **Fundamental**: Hann-windowed, zero-padded (2^16) power spectrum of the body (peak + 40 ms .. + 340 ms,
//!   past the pitch glide; snare: + 20 .. + 120 ms, before the toms' sympathetic ring takes over); the lowest
//!   spectral peak within 12 dB of the strongest peak in the instrument's range (and 6 dB above the range's
//!   median, so wire/bleed noise is not taken for a mode, and 3 dB above its own flanks within an octave, so
//!   ripple on a broad body hump is not either), parabolically interpolated.
//!   Membrane overtones (1.59, 2.14 × f0) are weaker and higher, so the lowest strong peak is the (0,1) mode the
//!   drum is tuned by.
//! - **Attack pitch / glide**: interpolated zero crossings of the hit band-passed around the settled pitch over
//!   its first ~2.5 periods after the peak; glide = cents from the settled pitch.
//! - **Dominant resonance and ring**: strongest peak in the wider resonance range (snare: up to 1.2 kHz, the
//!   "ring" an engineer notches); its decay is the slope of a single-bin Hann DFT tracked every 5 ms (window long
//!   enough to separate the neighbouring modes; an exponential decay keeps its slope under any window), fitted
//!   between -3 and -33 dB below its maximum → T60.
//! - **Click**: energy in the batter band (kick 2-8 kHz, others 3-10 kHz) in the first 15 ms relative to the
//!   whole hit's energy (dB).
//! - **Consistency**: standard deviation of hit levels (dB) and of fundamentals (cents).
//!
//! - **Toms** (M082): the toms stem mixes every tom, so its loud hits' fundamentals are clustered by pitch
//!   ([`cluster_toms`]) into up to 4 toms; each cluster carries its pitch, spread and a confidence from how far it
//!   stands from its neighbours.
//!
//! [`tom_intervals`] gives the semitone gaps between toms (high → floor).

use crate::notes::{note_of, Note};
use crate::onsets::Hit;
use crate::util::{bandpass, median, parabolic, pow_db, std_dev, Fft};
use crate::Instrument;

/// Body window (start after the peak, length; s). Kick and toms: past the pitch glide. Snare: early and short
/// (M076, real multitrack): a snare's own fundamental is gone within ~150 ms, and later the snare mic's spectrum
/// is the toms ringing in sympathy (136 Hz in the snare mic, the rack tom's pitch, against 175 Hz 20-120 ms after
/// the hit and 181 Hz in the FOH mix's snare).
fn body_window(i: Instrument) -> (f32, f32) {
    match i {
        Instrument::Snare => (0.02, 0.1),
        _ => (0.04, 0.3),
    }
}
const NFFT: usize = 1 << 16;
/// Hits counted for the pitch: within this of the p98 hit level (dB).
const LOUD_HITS_DB: f32 = 12.0;

/// Per-hit tuning measurement.
#[derive(Clone, Debug)]
pub struct HitTuning {
    pub onset_s: f32,
    pub peak_db: f32,
    pub fundamental_hz: Option<f32>,
    pub attack_hz: Option<f32>,
    pub resonance_hz: Option<f32>,
    pub ring_t60_ms: Option<f32>,
    pub click_db: f32,
    /// Peak prominence of the fundamental over the range median (dB).
    pub prominence_db: f32,
}

/// Aggregate drum tuning.
#[derive(Clone, Debug)]
pub struct DrumReport {
    pub instrument: Instrument,
    pub n_hits: usize,
    /// Hits whose pitch was measured.
    pub n_pitched: usize,
    /// Settled fundamental (median over hits).
    pub fundamental_hz: f32,
    pub note: Note,
    /// Pitch at the attack (median) and the glide from it to the settled pitch (cents, positive = falls).
    pub attack_hz: f32,
    pub glide_cents: f32,
    /// Dominant resonance (Hz) and its ring time.
    pub resonance_hz: f32,
    pub resonance_note: Note,
    pub ring_t60_ms: f32,
    /// Batter click energy relative to the whole hit (dB).
    pub click_db: f32,
    /// Hit-to-hit consistency.
    pub level_sd_db: f32,
    pub pitch_sd_cents: f32,
    pub hits: Vec<HitTuning>,
    pub confidence: f32,
    /// Toms and floor toms only: the pitch clusters of the loud hits, low → high (one per tom heard; empty
    /// for other drums or without enough pitched hits).
    pub toms: Vec<TomCluster>,
}

/// One tom heard in a stem that mixes several ([`cluster_toms`]).
#[derive(Clone, Debug, PartialEq)]
pub struct TomCluster {
    /// Median fundamental of the cluster's hits.
    pub fundamental_hz: f32,
    pub note: Note,
    pub n_hits: usize,
    /// Fraction of the clustered hits.
    pub share: f32,
    /// Standard deviation of the hits' pitch around the cluster centre (cents).
    pub spread_cents: f32,
    /// Distance to the nearest neighbouring cluster in pooled standard deviations (`None`: the only cluster).
    pub separation: Option<f32>,
    /// 0..1: cluster separation × how many hits support it.
    pub confidence: f32,
}

/// Most pitch clusters kept: up to 4 toms plus one more for the snare's bleed, which the setup advice drops by the
/// snare's own pitch (a toms stem has its loudest non-tom pitch group at the snare's).
pub const MAX_CLUSTERS: usize = 5;
/// Groups the DP starts from before the merging.
const OVERSPLIT: usize = 8;
/// Adjacent toms are at least this far apart (semitones) to be separate clusters: rack toms sit 2-5 semitones apart.
const TOM_MIN_GAP_ST: f32 = 2.0;
/// ... and at least this many pooled standard deviations apart (a hit's pitch scatters by ~0.3-1 semitone).
const TOM_MIN_SEPARATION: f32 = 2.0;
/// A cluster needs this many hits and this share of them (a rarely played tom is still a tom; stray hits are not).
const TOM_MIN_HITS: usize = 3;
const TOM_MIN_SHARE: f32 = 0.015;
/// Lower bound on a cluster's pitch spread (semitones): three hits that agree by chance are not a tight tom.
const TOM_MIN_SD_ST: f32 = 0.3;
/// A hit with fewer than [`TOM_ISOLATED_N`] hits (itself included) within this many semitones is a stray reading
/// (a cymbal or snare bleed catching a wrong peak), not a tom.
const TOM_ISOLATED_ST: f32 = 0.7;
const TOM_ISOLATED_N: usize = 3;
/// Hits fed to the clustering DP (O(k n²)); more are thinned evenly, then every hit is assigned by boundary.
const TOM_MAX_DP: usize = 512;

/// Cluster pitched hits (Hz) into up to [`MAX_CLUSTERS`] pitch groups, ordered low → high.
///
/// Optimal 1-D k-means (dynamic programming, [`OVERSPLIT`] groups) on the pitch in semitones, then the weakest
/// neighbours are merged until every adjacent pair is at least [`TOM_MIN_GAP_ST`] and [`TOM_MIN_SEPARATION`]
/// pooled standard deviations apart and every group has enough hits. Isolated readings are dropped first.
pub fn cluster_toms(f0s: &[f32]) -> Vec<TomCluster> {
    let mut x: Vec<f32> = f0s
        .iter()
        .filter(|f| f.is_finite() && **f > 0.0)
        .map(|f| 12.0 * f.log2())
        .collect();
    x.sort_by(|a, b| a.total_cmp(b));
    // isolated readings out (two pointers over the sorted values)
    let mut keep = Vec::with_capacity(x.len());
    let (mut lo, mut hi) = (0usize, 0usize);
    for v in x.iter() {
        while x[lo] < v - TOM_ISOLATED_ST {
            lo += 1;
        }
        while hi < x.len() && x[hi] <= v + TOM_ISOLATED_ST {
            hi += 1;
        }
        if hi - lo >= TOM_ISOLATED_N {
            keep.push(*v);
        }
    }
    let x = keep;
    let n = x.len();
    if n < TOM_MIN_HITS {
        return Vec::new();
    }
    let min_hits = TOM_MIN_HITS.max((TOM_MIN_SHARE * n as f32).ceil() as usize);
    // thin for the DP
    let thin: Vec<f32> = if n > TOM_MAX_DP {
        (0..TOM_MAX_DP)
            .map(|i| x[i * (n - 1) / (TOM_MAX_DP - 1)])
            .collect()
    } else {
        x.clone()
    };
    let m = thin.len();
    let min_dp = ((min_hits * m).div_ceil(n)).max(1);
    let k = OVERSPLIT.min(m / min_dp).max(1);
    let mut pre = vec![0.0f64; m + 1];
    let mut pre2 = vec![0.0f64; m + 1];
    for (i, v) in thin.iter().enumerate() {
        pre[i + 1] = pre[i] + *v as f64;
        pre2[i + 1] = pre2[i] + (*v as f64) * (*v as f64);
    }
    let cost = |i: usize, j: usize| {
        let c = (j - i) as f64;
        let s = pre[j] - pre[i];
        pre2[j] - pre2[i] - s * s / c
    };
    // d[c][j]: best cost of the first j values in c clusters; b: the start of the last
    let mut d = vec![vec![f64::INFINITY; m + 1]; k + 1];
    let mut b = vec![vec![0usize; m + 1]; k + 1];
    d[0][0] = 0.0;
    for c in 1..=k {
        for j in c * min_dp..=m {
            for i in (c - 1) * min_dp..=j - min_dp {
                let v = d[c - 1][i] + cost(i, j);
                if v < d[c][j] {
                    d[c][j] = v;
                    b[c][j] = i;
                }
            }
        }
    }
    // boundaries between clusters (midpoints, in semitones), then assign every hit
    let mut cuts = Vec::new();
    let mut j = m;
    for c in (1..=k).rev() {
        let i = b[c][j];
        if c > 1 {
            cuts.push(0.5 * (thin[i - 1] + thin[i]));
        }
        j = i;
    }
    cuts.reverse();
    let mut groups: Vec<Vec<f32>> = vec![Vec::new(); k];
    for v in &x {
        groups[cuts.iter().filter(|c| *v > **c).count()].push(*v);
    }
    groups.retain(|g| !g.is_empty());
    // merge the least separated neighbours until every pair is a real gap
    loop {
        let st: Vec<(f32, f32)> = groups.iter().map(|g| centre_sd(g)).collect();
        // (score, pair index): a pair's score is its separation; a group short of hits scores -1 with its
        // closer neighbour so it is absorbed first
        let mut worst: Option<(f32, usize)> = None;
        fn consider(worst: &mut Option<(f32, usize)>, score: f32, i: usize) {
            if worst.is_none_or(|(w, _)| score < w) {
                *worst = Some((score, i));
            }
        }
        for i in 0..groups.len().saturating_sub(1) {
            let gap = st[i + 1].0 - st[i].0;
            let sep = gap / ((st[i].1 * st[i].1 + st[i + 1].1 * st[i + 1].1) / 2.0).sqrt();
            if gap < TOM_MIN_GAP_ST || sep < TOM_MIN_SEPARATION {
                consider(&mut worst, sep.min(gap), i);
            }
        }
        for (i, g) in groups.iter().enumerate() {
            if g.len() < min_hits && groups.len() > 1 {
                let left = (i > 0).then(|| st[i].0 - st[i - 1].0);
                let right = (i + 1 < groups.len()).then(|| st[i + 1].0 - st[i].0);
                let at = match (left, right) {
                    (Some(l), Some(r)) if l < r => i - 1,
                    (Some(_), None) => i - 1,
                    _ => i,
                };
                consider(&mut worst, -1.0, at);
            }
        }
        if groups.len() > MAX_CLUSTERS && worst.is_none() {
            // too many real clusters: merge the closest pair
            let at = (0..groups.len() - 1)
                .min_by(|&a, &b| (st[a + 1].0 - st[a].0).total_cmp(&(st[b + 1].0 - st[b].0)))
                .unwrap_or(0);
            consider(&mut worst, 0.0, at);
        }
        let Some((_, i)) = worst else { break };
        let hi = groups.remove(i + 1);
        groups[i].extend(hi);
    }
    stats(&groups, n)
}

/// (median, standard deviation floored at [`TOM_MIN_SD_ST`]) of semitone values.
fn centre_sd(g: &[f32]) -> (f32, f32) {
    let mean = g.iter().sum::<f32>() / g.len().max(1) as f32;
    let sd =
        (g.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / g.len().max(1) as f32).sqrt();
    (median(g), sd.max(TOM_MIN_SD_ST))
}

fn stats(groups: &[Vec<f32>], n: usize) -> Vec<TomCluster> {
    let st: Vec<(f32, f32)> = groups.iter().map(|g| centre_sd(g)).collect();
    let mut seps: Vec<Option<f32>> = vec![None; groups.len()];
    for i in 0..groups.len().saturating_sub(1) {
        let gap = st[i + 1].0 - st[i].0;
        let sep = gap / ((st[i].1 * st[i].1 + st[i + 1].1 * st[i + 1].1) / 2.0).sqrt();
        for k in [i, i + 1] {
            seps[k] = Some(seps[k].map_or(sep, |s| s.min(sep)));
        }
    }
    groups
        .iter()
        .zip(&st)
        .zip(&seps)
        .map(|((g, &(c, sd)), sep)| {
            let hz = 2f32.powf(c / 12.0);
            let sep_conf = sep.map_or(1.0, |s| (s / (3.0 * TOM_MIN_SEPARATION)).clamp(0.3, 1.0));
            TomCluster {
                fundamental_hz: hz,
                note: note_of(hz),
                n_hits: g.len(),
                share: g.len() as f32 / n as f32,
                spread_cents: sd * 100.0,
                separation: *sep,
                confidence: sep_conf * (g.len() as f32 / 6.0).min(1.0),
            }
        })
        .collect()
}

/// Search ranges (Hz): (fundamental lo, fundamental hi, resonance hi).
pub fn ranges(i: Instrument) -> (f32, f32, f32) {
    match i {
        Instrument::Kick => (35.0, 130.0, 130.0),
        Instrument::Snare => (120.0, 400.0, 1200.0),
        Instrument::FloorTom => (40.0, 170.0, 450.0),
        _ => (60.0, 350.0, 900.0),
    }
}

fn click_band(i: Instrument) -> (f32, f32) {
    match i {
        Instrument::Kick => (2000.0, 8000.0),
        _ => (3000.0, 10000.0),
    }
}

/// Spectral peak finder over a power spectrum `p` (bin width `df`): lowest local max within `rel_db` of the
/// strongest in `[lo, hi]` and `min_prom_db` above the range median. Returns (Hz, prominence dB).
fn lowest_strong_peak(
    p: &[f32],
    df: f32,
    lo: f32,
    hi: f32,
    rel_db: f32,
    min_prom_db: f32,
) -> Option<(f32, f32)> {
    let a = ((lo / df).floor() as usize).max(1);
    let b = ((hi / df).ceil() as usize).min(p.len() - 2);
    if b <= a + 2 {
        return None;
    }
    let db: Vec<f32> = p.iter().map(|v| pow_db(*v)).collect();
    let mx = db[a..=b].iter().cloned().fold(f32::MIN, f32::max);
    let med = median(&db[a..=b]);
    if mx - med < min_prom_db {
        return None;
    }
    for i in a..=b {
        if db[i] >= db[i - 1]
            && db[i] > db[i + 1]
            && db[i] >= mx - rel_db
            && db[i] - med >= min_prom_db
            && local_prominence(&db, i) >= LOCAL_PROM_DB
        {
            let (fi, _) = parabolic(&db, i);
            return Some((fi * df, db[i] - med));
        }
    }
    None
}

/// A fundamental candidate must rise this far (dB) above the deeper of its two flanks within an octave either side
/// ([`local_prominence`]). Fine ripple on a broad body hump (real kicks with a pitch glide or sub enhancement) is
/// ~1 dB; a drum mode stands several dB clear (M076).
const LOCAL_PROM_DB: f32 = 3.0;

/// Topographic prominence of the local max `i` within one octave either side: its height above the higher of the
/// two saddles (the lowest point on each side before the spectrum rises above it, or the window edge).
fn local_prominence(db: &[f32], i: usize) -> f32 {
    let (lo, hi) = ((i / 2).max(1), (i * 2).min(db.len() - 1));
    let saddle = |it: &mut dyn Iterator<Item = usize>| {
        let mut m = db[i];
        for j in it {
            if db[j] > db[i] {
                break;
            }
            m = m.min(db[j]);
        }
        m
    };
    let left = saddle(&mut (lo..i).rev());
    let right = saddle(&mut (i + 1..=hi));
    db[i] - left.max(right)
}

/// Strongest peak in `[lo, hi]` (Hz).
fn strongest_peak(p: &[f32], df: f32, lo: f32, hi: f32) -> Option<f32> {
    let a = ((lo / df).floor() as usize).max(1);
    let b = ((hi / df).ceil() as usize).min(p.len() - 2);
    if b <= a {
        return None;
    }
    let db: Vec<f32> = p.iter().map(|v| pow_db(*v)).collect();
    let i = (a..=b).max_by(|&x, &y| db[x].total_cmp(&db[y]))?;
    Some(parabolic(&db, i).0 * df)
}

/// Pitch over the first ~2.5 periods after the peak (+2 ms), from interpolated positive-going zero crossings
/// of the hit band-passed around the settled fundamental `f` (two sections, Q 1.5, run from the onset so the
/// filter has settled; short FFT windows are biased at low frequencies, crossings are not).
fn attack_pitch(x: &[f32], fs: f32, peak: usize, f: f32) -> Option<f32> {
    let span = (2.5 / f * fs) as usize;
    let start = peak + (0.002 * fs) as usize;
    let end = (start + span + (1.0 / f * fs) as usize).min(x.len());
    if end <= start + span / 2 {
        return None;
    }
    let y = bandpass(&x[..end], fs, f, 1.5);
    let mut zc = Vec::new();
    for i in start.max(1)..end {
        if y[i - 1] < 0.0 && y[i] >= 0.0 {
            let t = (i - 1) as f32 + y[i - 1] / (y[i - 1] - y[i]);
            if t > (start + span) as f32 && zc.len() >= 3 {
                break;
            }
            zc.push(t);
        }
    }
    if zc.len() < 2 {
        return None;
    }
    Some((zc.len() - 1) as f32 * fs / (zc[zc.len() - 1] - zc[0]))
}

/// Decay T60 (ms) of the component at `f` in `x` (starting at the hit peak): single-bin Hann DFT every 5 ms.
pub fn ring_t60_ms(x: &[f32], fs: f32, f: f32) -> Option<f32> {
    // Main lobe half-width 2 fs / N < 0.25 f.
    let n = ((8.0 * fs / f) as usize).clamp(256, 16384);
    let hop = (0.005 * fs) as usize;
    if x.len() < n + 4 * hop {
        return None;
    }
    let w = crate::util::hann(n);
    let (c, s) = {
        let ph: Vec<f32> = (0..n)
            .map(|i| 2.0 * std::f32::consts::PI * f * i as f32 / fs)
            .collect();
        (
            ph.iter().map(|p| p.cos()).collect::<Vec<_>>(),
            ph.iter().map(|p| p.sin()).collect::<Vec<_>>(),
        )
    };
    let mut t = Vec::new();
    let mut m = Vec::new();
    let mut start = 0;
    while start + n <= x.len() {
        let (mut re, mut im) = (0.0f32, 0.0f32);
        for i in 0..n {
            let v = x[start + i] * w[i];
            re += v * c[i];
            im += v * s[i];
        }
        t.push(start as f32 / fs);
        m.push(pow_db(re * re + im * im));
        start += hop;
    }
    let (imax, mmax) =
        m.iter().enumerate().fold(
            (0, f32::MIN),
            |(bi, bv), (i, v)| if *v > bv { (i, *v) } else { (bi, bv) },
        );
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    for i in imax..m.len() {
        if m[i] < mmax - 33.0 {
            break;
        }
        if m[i] <= mmax - 3.0 {
            xs.push(t[i]);
            ys.push(m[i]);
        }
    }
    let (_, slope, r2) = crate::util::linreg(&xs, &ys)?;
    if xs.len() < 4 || slope >= -1.0 || r2 < 0.8 {
        return None;
    }
    Some(-60.0 / slope * 1000.0)
}

/// Analyse the hits of a pitched drum. `None` when there are no hits.
pub fn analyse(
    x: &[f32],
    fs: f32,
    inst: Instrument,
    hits: &[Hit],
    bleed_factor: f32,
) -> Option<DrumReport> {
    if hits.is_empty() {
        return None;
    }
    let (lo, hi, res_hi) = ranges(inst);
    let (clo, chi) = click_band(inst);
    let mut fft = Fft::new(NFFT);
    let df = fs / NFFT as f32;
    let mut p = Vec::new();
    let (body_start, body_len) = body_window(inst);
    let body_w = crate::util::hann((body_len * fs) as usize);
    let mut out = Vec::with_capacity(hits.len());
    for h in hits {
        let mut ht = HitTuning {
            onset_s: h.onset as f32 / fs,
            peak_db: h.peak_db,
            fundamental_hz: None,
            attack_hz: None,
            resonance_hz: None,
            ring_t60_ms: None,
            click_db: f32::NAN,
            prominence_db: 0.0,
        };
        let bs = h.peak + (body_start * fs) as usize;
        let be = (bs + body_w.len()).min(h.end);
        if be > bs + (0.08 * fs) as usize {
            let w = crate::util::hann(be - bs);
            let wref: &[f32] = if be - bs == body_w.len() { &body_w } else { &w };
            fft.power(&x[bs..be], Some(wref), &mut p);
            if let Some((f, prom)) = lowest_strong_peak(&p, df, lo, hi, 12.0, 6.0) {
                ht.fundamental_hz = Some(f);
                ht.prominence_db = prom;
            }
            ht.resonance_hz = strongest_peak(&p, df, lo, res_hi);
        }
        if let Some(f) = ht.fundamental_hz {
            ht.attack_hz = attack_pitch(&x[h.onset..h.end], fs, h.peak - h.onset, f);
        }
        if let Some(r) = ht.resonance_hz {
            ht.ring_t60_ms = ring_t60_ms(&x[h.peak..h.end], fs, r);
        }
        // Click: band energy of the first 15 ms over the whole hit (up to 400 ms).
        let ce = (h.onset + (0.015 * fs) as usize).min(h.end);
        let te = (h.onset + (0.4 * fs) as usize).min(h.end);
        fft.power(&x[h.onset..ce], None, &mut p);
        let band: f32 = p[(clo / df) as usize..((chi / df) as usize).min(p.len())]
            .iter()
            .sum();
        fft.power(&x[h.onset..te], None, &mut p);
        let total: f32 = p.iter().sum();
        ht.click_db = pow_db(band / total.max(1e-20));
        out.push(ht);
    }
    // the pitch is the loud hits' (within LOUD_HITS_DB of the p98 hit level): quieter "hits" are ghost notes and
    // other drums bleeding into the mic (M076: snare mic hits 20 dB down read 120-150 Hz, the toms; the loud
    // ones 175-180 Hz, the snare). p98, not p90: a rarely played tom's own hits can be under 10 % of what its
    // mic picks up (Holy Forever: p90 read the snare bleed, 181 Hz, for a 120 Hz tom).
    let peaks: Vec<f32> = out.iter().map(|h| h.peak_db).collect();
    let loud = crate::util::percentile(&peaks, 0.98) - LOUD_HITS_DB;
    let f0s: Vec<f32> = out
        .iter()
        .filter(|h| h.peak_db >= loud)
        .filter_map(|h| h.fundamental_hz)
        .collect();
    let n_pitched = f0s.len();
    let n_loud = out.iter().filter(|h| h.peak_db >= loud).count();
    if n_pitched == 0 {
        return None;
    }
    let f0 = median(&f0s);
    let att: Vec<f32> = out.iter().filter_map(|h| h.attack_hz).collect();
    let attack = if att.is_empty() { f0 } else { median(&att) };
    let res: Vec<f32> = out.iter().filter_map(|h| h.resonance_hz).collect();
    let resonance = if res.is_empty() { f0 } else { median(&res) };
    let rings: Vec<f32> = out.iter().filter_map(|h| h.ring_t60_ms).collect();
    let clicks: Vec<f32> = out
        .iter()
        .map(|h| h.click_db)
        .filter(|v| v.is_finite())
        .collect();
    let levels: Vec<f32> = out.iter().map(|h| h.peak_db).collect();
    let cents: Vec<f32> = f0s.iter().map(|f| 1200.0 * (f / f0).log2()).collect();
    let prom = median(
        &out.iter()
            .filter(|h| h.fundamental_hz.is_some() && h.peak_db >= loud)
            .map(|h| h.prominence_db)
            .collect::<Vec<_>>(),
    );
    let confidence = ((n_pitched as f32 / 6.0).min(1.0)
        * ((prom - 6.0) / 12.0).clamp(0.3, 1.0)
        * (n_pitched as f32 / n_loud.max(1) as f32).max(0.3)
        * bleed_factor)
        .clamp(0.0, 1.0);
    Some(DrumReport {
        instrument: inst,
        n_hits: hits.len(),
        n_pitched,
        fundamental_hz: f0,
        note: note_of(f0),
        attack_hz: attack,
        glide_cents: 1200.0 * (attack / f0).log2(),
        resonance_hz: resonance,
        resonance_note: note_of(resonance),
        ring_t60_ms: if rings.is_empty() {
            0.0
        } else {
            median(&rings)
        },
        click_db: median(&clicks),
        level_sd_db: std_dev(&levels),
        pitch_sd_cents: std_dev(&cents),
        toms: if matches!(inst, Instrument::Tom | Instrument::FloorTom) {
            cluster_toms(&f0s)
        } else {
            Vec::new()
        },
        hits: out,
        confidence,
    })
}

/// Match a kit's toms to a reference stem's clusters (M082): `yours` and `reference` are fundamentals (Hz, any
/// order). Returns, per entry of `yours`, the index into `reference` of its cluster, or `None` when the reference
/// resolves fewer toms than the kit has. The assignment keeps the pitch order (the highest tom of the kit gets a
/// higher cluster than the next one down), uses as many clusters as it can (each at most once) and, of those,
/// minimises the total distance in semitones: a kit of three toms against a reference of four ends up on the three
/// nearest, in order, not on the first three.
pub fn match_toms(yours: &[f32], reference: &[f32]) -> Vec<Option<usize>> {
    match_toms_weighted(yours, reference, &[])
}

/// Semitones of credit a cluster holding all of the reference's hits earns when it is matched (M083): a cluster
/// with a small share of the hits cannot take a tom from a dominant one that is a little further away.
pub const CLUSTER_SHARE_BONUS_ST: f32 = 6.0;

/// [`match_toms`] weighted by the clusters' hit counts (`hits[k]` for `reference[k]`; empty = unweighted): each
/// matched cluster earns [`CLUSTER_SHARE_BONUS_ST`] × its share of all the hits, so of the ways to leave a cluster
/// out the sparse one goes (Holy Forever: a 10-hit 61 Hz cluster against the 111-hit 76 Hz one for the floor tom).
pub fn match_toms_weighted(yours: &[f32], reference: &[f32], hits: &[usize]) -> Vec<Option<usize>> {
    let n = yours.len();
    let m = reference.len();
    let mut out = vec![None; n];
    if n == 0 || m == 0 {
        return out;
    }
    let mut yi: Vec<usize> = (0..n).collect();
    yi.sort_by(|&a, &b| yours[a].total_cmp(&yours[b]));
    let mut ri: Vec<usize> = (0..m).collect();
    ri.sort_by(|&a, &b| reference[a].total_cmp(&reference[b]));
    let total: usize = if hits.len() == m {
        hits.iter().sum()
    } else {
        0
    };
    let dist = |a: usize, b: usize| {
        let share = if total > 0 {
            hits[ri[b]] as f32 / total as f32
        } else {
            0.0
        };
        12.0 * (yours[yi[a]] / reference[ri[b]]).log2().abs() - CLUSTER_SHARE_BONUS_ST * share
    };
    // f[a][b]: best (matches, -cost) pairing yours[..a] with reference[..b] in order, leaving some unmatched
    let mut f = vec![vec![(0usize, 0.0f32); m + 1]; n + 1];
    let better = |x: (usize, f32), y: (usize, f32)| x.0 > y.0 || (x.0 == y.0 && x.1 < y.1);
    for a in 1..=n {
        for b in 1..=m {
            let mut best = f[a - 1][b];
            if better(f[a][b - 1], best) {
                best = f[a][b - 1];
            }
            let p = f[a - 1][b - 1];
            let take = (p.0 + 1, p.1 + dist(a - 1, b - 1));
            if better(take, best) {
                best = take;
            }
            f[a][b] = best;
        }
    }
    // walk back
    let (mut a, mut b) = (n, m);
    while a > 0 && b > 0 {
        let cur = f[a][b];
        let p = f[a - 1][b - 1];
        let take = (p.0 + 1, p.1 + dist(a - 1, b - 1));
        if cur == take {
            out[yi[a - 1]] = Some(ri[b - 1]);
            a -= 1;
            b -= 1;
        } else if cur == f[a - 1][b] {
            a -= 1;
        } else {
            b -= 1;
        }
    }
    out
}

/// Semitone intervals between successive toms, sorted high → low (e.g. `[5.0, 4.0]` for fourths/thirds).
pub fn tom_intervals(fundamentals_hz: &[f32]) -> Vec<f32> {
    let mut f: Vec<f32> = fundamentals_hz.to_vec();
    f.sort_by(|a, b| b.total_cmp(a));
    f.windows(2)
        .map(|w| crate::notes::semitones(w[1], w[0]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onsets::{detect, OnsetParams};
    use crate::synth::{drum_track, DrumSpec};

    fn run(spec: DrumSpec, inst: Instrument) -> DrumReport {
        let fs = 48000.0;
        let x = drum_track(&spec, fs, 6.0, 0.6, 5);
        let hits = detect(&x, fs, &OnsetParams::for_instrument(inst));
        analyse(&x, fs, inst, &hits, 1.0).expect("report")
    }

    #[test]
    fn kick_and_tom_pitch_within_3_percent() {
        for (spec, inst, f) in [
            (DrumSpec::kick(48.0), Instrument::Kick, 48.0),
            (DrumSpec::kick(62.0), Instrument::Kick, 62.0),
            (DrumSpec::tom(98.0), Instrument::FloorTom, 98.0),
            (DrumSpec::tom(147.0), Instrument::Tom, 147.0),
            (DrumSpec::tom(220.0), Instrument::Tom, 220.0),
        ] {
            let r = run(spec, inst);
            let err = (r.fundamental_hz - f).abs() / f;
            eprintln!(
                "{inst:?} {f} Hz: measured {:.2} Hz ({:.2} %)",
                r.fundamental_hz,
                err * 100.0
            );
            assert!(
                err < 0.03,
                "{inst:?} {f}: got {} ({:.2} %)",
                r.fundamental_hz,
                err * 100.0
            );
            assert!(r.n_pitched >= 8, "{}", r.n_pitched);
            assert!(r.confidence > 0.5, "{}", r.confidence);
        }
    }

    #[test]
    fn kick_glide_is_detected() {
        let r = run(DrumSpec::kick(50.0), Instrument::Kick);
        // Starts ~30 % sharp, averaged over 2-32 ms: clearly above the settled pitch.
        assert!(r.glide_cents > 100.0, "glide {}", r.glide_cents);
        let mut flat = DrumSpec::kick(50.0);
        flat.glide = 0.0;
        let r2 = run(flat, Instrument::Kick);
        assert!(r2.glide_cents.abs() < 60.0, "flat glide {}", r2.glide_cents);
    }

    #[test]
    fn snare_fundamental_ring_and_click() {
        let r = run(DrumSpec::snare(190.0), Instrument::Snare);
        assert!(
            (r.fundamental_hz - 190.0).abs() / 190.0 < 0.03,
            "{}",
            r.fundamental_hz
        );
        assert!(
            (r.resonance_hz - 190.0).abs() / 190.0 < 0.03,
            "{}",
            r.resonance_hz
        );
        // Body t60 350 ms.
        assert!(
            (r.ring_t60_ms - 350.0).abs() / 350.0 < 0.2,
            "ring {}",
            r.ring_t60_ms
        );
        let mut ringy = DrumSpec::snare(190.0);
        ringy.t60_s = 0.9;
        let r2 = run(ringy, Instrument::Snare);
        assert!(
            r2.ring_t60_ms > 1.8 * r.ring_t60_ms,
            "{} vs {}",
            r2.ring_t60_ms,
            r.ring_t60_ms
        );
        let mut dull = DrumSpec::snare(190.0);
        dull.click_amp = 0.02;
        dull.wires.0 = 0.05;
        let r3 = run(dull, Instrument::Snare);
        assert!(
            r3.click_db < r.click_db - 6.0,
            "{} vs {}",
            r3.click_db,
            r.click_db
        );
        assert_eq!(r.note.name, "F#3");
        assert!(
            r.level_sd_db < 2.5 && r.pitch_sd_cents < 10.0,
            "{} {}",
            r.level_sd_db,
            r.pitch_sd_cents
        );
    }

    /// A produced kick (M076, real reference stems): a broad body hump (flat from ~33 to ~56 Hz, centre ~46 Hz) with
    /// fine ripple from the zero-padded FFT. The old "lowest local max within 12 dB" rule took a ripple at the low
    /// edge of the search range (35 Hz); a peak must stand out from its own neighbourhood.
    #[test]
    fn broad_kick_hump_is_not_read_at_the_range_edge() {
        let df = 48_000.0 / NFFT as f32;
        let p: Vec<f32> = (0..NFFT / 2 + 1)
            .map(|i| {
                let f = (i as f32 * df).max(1.0);
                let oct = (f / 46.0).log2();
                // flat-topped hump: -2.5 dB at 33 Hz and 64 Hz, -12 dB/oct beyond
                let body =
                    -2.5 * (oct / 0.48).powi(4).min(1.0) - 12.0 * (oct.abs() - 0.48).max(0.0);
                let ripple = 0.4 * (2.0 * std::f32::consts::PI * f / 2.9).sin();
                10f32.powf((body + ripple) / 10.0)
            })
            .collect();
        let (lo, hi, _) = ranges(Instrument::Kick);
        let (f, _) = lowest_strong_peak(&p, df, lo, hi, 12.0, 6.0).expect("a peak");
        assert!((f - 46.0).abs() < 6.0, "picked {f} Hz");
        // a clean drum mode is still found below a stronger overtone
        let q: Vec<f32> = (0..NFFT / 2 + 1)
            .map(|i| {
                let f = i as f32 * df;
                let mode = |c: f32, g: f32| g / (1.0 + ((f - c) / 1.5).powi(2));
                mode(98.0, 0.5) + mode(156.0, 1.0) + 1e-6
            })
            .collect();
        let (f, _) = lowest_strong_peak(&q, df, 60.0, 350.0, 12.0, 6.0).expect("a peak");
        assert!((f - 98.0).abs() < 1.0, "picked {f} Hz");
    }

    /// M076 (real snare mic): the loud hits read the snare (175-180 Hz), the many hits 20 dB down (ghost notes,
    /// toms bleeding in) read the toms (120-150 Hz) and pulled the median there. The pitch is the loud hits'.
    #[test]
    fn quiet_bleed_hits_do_not_set_the_pitch() {
        let fs = 48000.0;
        let snare = drum_track(&DrumSpec::snare(180.0), fs, 12.0, 1.0, 3);
        let mut toms = drum_track(&DrumSpec::tom(136.0), fs, 12.0, 0.25, 4);
        // shift the tom hits off the snare's and bring them 20 dB down; three for every snare hit
        toms.rotate_right((0.125 * fs) as usize);
        let x: Vec<f32> = snare.iter().zip(&toms).map(|(a, b)| a + 0.1 * b).collect();
        let hits = detect(&x, fs, &OnsetParams::for_instrument(Instrument::Snare));
        let r = analyse(&x, fs, Instrument::Snare, &hits, 1.0).expect("report");
        assert!(r.n_hits > r.n_pitched, "{} {}", r.n_hits, r.n_pitched);
        assert!(
            (r.fundamental_hz - 180.0).abs() < 6.0,
            "{}",
            r.fundamental_hz
        );
    }

    /// M076 (Holy Forever, rack tom mic): the tom is played rarely, the snare bleeds in on every backbeat. The
    /// loud-hit reference must be the tom's own hits, not the bleed's level.
    #[test]
    fn rare_tom_hits_set_the_pitch_over_frequent_bleed() {
        let fs = 48000.0;
        let tom = drum_track(&DrumSpec::tom(120.0), fs, 30.0, 6.0, 5);
        let mut snare = drum_track(&DrumSpec::snare(180.0), fs, 30.0, 0.5, 6);
        snare.rotate_right((0.25 * fs) as usize);
        let x: Vec<f32> = tom.iter().zip(&snare).map(|(a, b)| a + 0.15 * b).collect();
        let hits = detect(&x, fs, &OnsetParams::for_instrument(Instrument::Tom));
        let r = analyse(&x, fs, Instrument::Tom, &hits, 1.0).expect("report");
        assert!(r.n_hits >= 30, "{}", r.n_hits);
        assert!(
            (r.fundamental_hz - 120.0).abs() < 5.0,
            "{}",
            r.fundamental_hz
        );
    }

    #[test]
    fn intervals_between_toms() {
        let iv = tom_intervals(&[98.0, 196.0, 146.83]);
        assert_eq!(iv.len(), 2);
        assert!(
            (iv[0] - 5.0).abs() < 0.05 && (iv[1] - 7.0).abs() < 0.05,
            "{iv:?}"
        );
    }

    /// A stem with several toms played in turn (each tom's hits one after the other).
    fn tom_stem(toms: &[(f32, f32)]) -> (Vec<f32>, f32) {
        let fs = 48000.0;
        let mut x = Vec::new();
        for (k, (f, dur)) in toms.iter().enumerate() {
            x.extend(drum_track(&DrumSpec::tom(*f), fs, *dur, 0.6, 7 + k as u64));
        }
        (x, fs)
    }

    fn report(toms: &[(f32, f32)]) -> DrumReport {
        let (x, fs) = tom_stem(toms);
        let hits = detect(&x, fs, &OnsetParams::for_instrument(Instrument::Tom));
        analyse(&x, fs, Instrument::Tom, &hits, 1.0).expect("report")
    }

    /// M082: three toms mixed in one stem come out as three clusters, low to high, each at its pitch.
    #[test]
    fn three_toms_are_three_clusters() {
        let r = report(&[(96.0, 8.0), (128.0, 5.0), (172.0, 4.0)]);
        assert_eq!(r.toms.len(), 3, "{:?}", r.toms);
        for (c, f) in r.toms.iter().zip([96.0, 128.0, 172.0]) {
            assert!(
                (c.fundamental_hz - f).abs() / f < 0.03,
                "{} vs {f}",
                c.fundamental_hz
            );
            assert!(c.confidence > 0.5, "{c:?}");
            assert!(c.separation.is_some_and(|s| s > 3.0), "{c:?}");
        }
        assert!(r
            .toms
            .windows(2)
            .all(|w| w[0].fundamental_hz < w[1].fundamental_hz));
        // the stem median is the middle tom's neighbourhood, not any tom's pitch in general
        assert!(r.toms.iter().map(|c| c.n_hits).sum::<usize>() >= 10);
    }

    #[test]
    fn one_tom_is_one_cluster_and_has_no_separation() {
        let r = report(&[(120.0, 8.0)]);
        assert_eq!(r.toms.len(), 1, "{:?}", r.toms);
        assert!(r.toms[0].separation.is_none());
        assert!((r.toms[0].fundamental_hz - 120.0).abs() < 4.0);
        // kicks and snares are not clustered
        let k = run(DrumSpec::kick(60.0), Instrument::Kick);
        assert!(k.toms.is_empty());
    }

    /// Pitch readings that scatter more than a cluster's spread are one tom, not two; stray readings are dropped.
    #[test]
    fn scatter_is_not_a_tom_and_strays_are_dropped() {
        // one broad tom: readings every 0.1 semitone over 1.5 semitones around 68 Hz
        let mut f: Vec<f32> = (0..16)
            .map(|i| 68.0 * 2f32.powf((i as f32 - 8.0) * 0.1 / 12.0))
            .collect();
        let one = cluster_toms(&f);
        assert_eq!(one.len(), 1, "{one:?}");
        // plus two stray readings (a cymbal / snare bleed)
        f.extend([210.0, 331.0]);
        let strays = cluster_toms(&f);
        assert_eq!(strays.len(), 1, "{strays:?}");
        assert!((strays[0].fundamental_hz - 68.0).abs() < 1.5);
        // two tight groups 1.2 semitones apart stay one (below the minimum gap)
        let close: Vec<f32> = (0..10)
            .flat_map(|i| {
                [
                    100.0 * (1.0 + 0.002 * i as f32),
                    107.0 * (1.0 + 0.002 * i as f32),
                ]
            })
            .collect();
        assert_eq!(cluster_toms(&close).len(), 1);
        // not enough hits
        assert!(cluster_toms(&[100.0, 100.5]).is_empty());
    }

    #[test]
    fn four_toms_and_a_cap() {
        let mut f = Vec::new();
        for c in [80.0f32, 100.0, 126.0, 160.0, 200.0] {
            f.extend((0..12).map(|i| c * (1.0 + 0.004 * (i % 5) as f32)));
        }
        let cl = cluster_toms(&f);
        assert!(cl.len() <= MAX_CLUSTERS, "{cl:?}");
        assert!(cl.len() >= 3);
    }

    #[test]
    fn toms_match_in_order_on_the_nearest_clusters() {
        // equal counts: rank
        assert_eq!(
            match_toms(&[136.7, 120.5, 67.5], &[67.8, 122.1, 137.1]),
            vec![Some(2), Some(1), Some(0)]
        );
        // three toms against four clusters: the three nearest, in order (the 200 Hz one is skipped)
        assert_eq!(
            match_toms(&[100.0, 140.0, 70.0], &[70.0, 98.0, 142.0, 200.0]),
            vec![Some(1), Some(2), Some(0)]
        );
        // fewer clusters than toms: the farthest tom goes without
        let m = match_toms(&[136.7, 120.5, 67.5], &[67.8, 128.6]);
        assert_eq!(m.iter().flatten().count(), 2);
        assert_eq!(m[2], Some(0));
        // nothing to match
        assert_eq!(match_toms(&[100.0], &[]), vec![None]);
        assert!(match_toms(&[], &[100.0]).is_empty());
    }

    /// M083 (Holy Forever): the floor tom (66 Hz) is nearer a sparse 61 Hz cluster than the dominant 76 Hz one;
    /// weighted by hit counts it takes the dominant one, unweighted it keeps the nearest.
    #[test]
    fn a_sparse_cluster_does_not_take_a_tom_from_a_dominant_one() {
        let kit = [140.0, 104.0, 66.0];
        let reference = [61.0, 76.0, 104.0, 140.0];
        assert_eq!(
            match_toms(&kit, &reference),
            vec![Some(3), Some(2), Some(0)]
        );
        let w = match_toms_weighted(&kit, &reference, &[10, 111, 40, 30]);
        assert_eq!(w, vec![Some(3), Some(2), Some(1)]);
        // comparable counts: the nearest still wins
        let w = match_toms_weighted(&kit, &reference, &[60, 70, 40, 30]);
        assert_eq!(w, vec![Some(3), Some(2), Some(0)]);
        // weights never cost a match: as many toms matched as without them
        let w = match_toms_weighted(&[136.7, 120.5, 67.5], &[67.8, 128.6], &[5, 200]);
        assert_eq!(w.iter().flatten().count(), 2);
        // a length mismatch is ignored
        assert_eq!(
            match_toms_weighted(&kit, &reference, &[1, 2]),
            match_toms(&kit, &reference)
        );
    }
}
