//! Deterministic synthetic sources with known ground truth (tests, benches, examples): pitched drum hits with
//! glide, overtones, batter click and snare wires; plucked (additive) notes; reverb tails with known RT60,
//! pre-delay and direct-to-reverb ratio; a feedback delay line; tanh drive.

use crate::util::Biquad;
use std::f32::consts::PI;

/// Samples of silence before the first hit/note of every generated track.
pub const LEAD_IN: usize = 2400;

/// Small deterministic RNG (xorshift64*).
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    /// Uniform in [0, 1).
    pub fn uniform(&mut self) -> f32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        ((self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32) / (1u64 << 24) as f32
    }

    /// Uniform in [-1, 1).
    pub fn bipolar(&mut self) -> f32 {
        2.0 * self.uniform() - 1.0
    }
}

/// A pitched drum: decaying sinusoid at `f0` with an exponential pitch glide, membrane overtones, a filtered-noise
/// beater click and (snare) wire noise.
#[derive(Clone, Debug)]
pub struct DrumSpec {
    pub f0: f32,
    /// Initial pitch overshoot ratio (0.25 = starts 25 % sharp).
    pub glide: f32,
    pub glide_tau_s: f32,
    /// Body decay (time to fall 60 dB).
    pub t60_s: f32,
    /// Overtones: (frequency ratio, relative amplitude, t60 s).
    pub overtones: Vec<(f32, f32, f32)>,
    pub click_amp: f32,
    pub click_ms: f32,
    /// Wire noise amplitude and t60.
    pub wires: (f32, f32),
}

impl DrumSpec {
    pub fn kick(f0: f32) -> Self {
        DrumSpec {
            f0,
            glide: 0.3,
            glide_tau_s: 0.02,
            t60_s: 0.5,
            overtones: vec![(1.6, 0.15, 0.15)],
            click_amp: 0.3,
            click_ms: 3.0,
            wires: (0.0, 0.0),
        }
    }

    pub fn tom(f0: f32) -> Self {
        DrumSpec {
            f0,
            glide: 0.08,
            glide_tau_s: 0.04,
            t60_s: 0.9,
            overtones: vec![(1.59, 0.35, 0.4), (2.14, 0.2, 0.25), (2.65, 0.1, 0.15)],
            click_amp: 0.2,
            click_ms: 2.0,
            wires: (0.0, 0.0),
        }
    }

    pub fn snare(f0: f32) -> Self {
        DrumSpec {
            f0,
            glide: 0.03,
            glide_tau_s: 0.02,
            t60_s: 0.35,
            overtones: vec![(1.59, 0.3, 0.25), (2.14, 0.15, 0.2)],
            click_amp: 0.25,
            click_ms: 2.0,
            wires: (0.35, 0.25),
        }
    }
}

/// One hit of `spec` at amplitude `vel` (body peak ≈ vel).
pub fn drum_hit(spec: &DrumSpec, fs: f32, vel: f32, seed: u64) -> Vec<f32> {
    let longest = spec
        .overtones
        .iter()
        .map(|o| o.2)
        .fold(spec.t60_s.max(spec.wires.1), f32::max);
    let n = (longest * 1.2 * fs) as usize;
    let mut out = vec![0.0f32; n];
    let mut rng = Rng::new(seed);
    let k60 = |t60: f32| 6.9078 / t60.max(1e-3); // ln(1000)
                                                 // Body with glide: phase = 2π ∫ f0 (1 + g e^{-t/τ}) dt.
    let mut partials = vec![(1.0f32, 1.0f32, spec.t60_s)];
    partials.extend(spec.overtones.iter().cloned());
    for (ratio, amp, t60) in partials {
        let k = k60(t60);
        let f = spec.f0 * ratio;
        for (i, o) in out.iter_mut().enumerate() {
            let t = i as f32 / fs;
            let ph = 2.0
                * PI
                * f
                * (t + spec.glide * spec.glide_tau_s * (1.0 - (-t / spec.glide_tau_s).exp()));
            // 1 ms attack ramp avoids a step.
            let a = (t / 0.001).min(1.0);
            *o += vel * amp * a * (-k * t).exp() * ph.sin();
        }
    }
    // Click: noise burst through a 1-pole high-pass (bright).
    let nc = (spec.click_ms * 1e-3 * fs) as usize;
    let mut prev = 0.0f32;
    for o in out.iter_mut().take(nc) {
        let w = rng.bipolar();
        *o += vel * spec.click_amp * (w - prev);
        prev = w;
    }
    if spec.wires.0 > 0.0 {
        let k = k60(spec.wires.1);
        let mut lp = 0.0f32;
        for (i, o) in out.iter_mut().enumerate() {
            let t = i as f32 / fs;
            let w = rng.bipolar();
            lp += 0.5 * (w - lp);
            *o += vel * spec.wires.0 * (w - lp) * (-k * t).exp();
        }
    }
    out
}

/// A track of hits every `interval_s` for `dur_s`, velocities within ±2 dB (deterministic per seed), body peak
/// around 0.5. The first hit is at [`LEAD_IN`].
pub fn drum_track(spec: &DrumSpec, fs: f32, dur_s: f32, interval_s: f32, seed: u64) -> Vec<f32> {
    let n = (dur_s * fs) as usize + LEAD_IN;
    let mut out = vec![0.0f32; n];
    let mut rng = Rng::new(seed);
    let mut k = 0;
    loop {
        let start = LEAD_IN + (k as f32 * interval_s * fs) as usize;
        if start >= n - (0.05 * fs) as usize {
            break;
        }
        let vel = 0.5 * 10f32.powf(rng.bipolar() * 2.0 / 20.0);
        let h = drum_hit(spec, fs, vel, seed * 1000 + k as u64);
        for (i, v) in h.iter().enumerate() {
            if start + i < n {
                out[start + i] += v;
            }
        }
        k += 1;
    }
    out
}

/// Additive plucked note: harmonics `k` at `1/k^exp`, random phases, harmonic t60 shrinking with k.
pub fn pluck(f0: f32, fs: f32, dur_s: f32, exp: f32, t60_s: f32, seed: u64) -> Vec<f32> {
    let n = (dur_s * fs) as usize;
    let mut out = vec![0.0f32; n];
    let mut rng = Rng::new(seed);
    let mut k = 1;
    while (k as f32) * f0 < 0.45 * fs && k <= 40 {
        let amp = 1.0 / (k as f32).powf(exp);
        let decay = 6.9078 / (t60_s / (1.0 + 0.15 * k as f32));
        let ph = 2.0 * PI * rng.uniform();
        let w = 2.0 * PI * f0 * k as f32 / fs;
        for (i, o) in out.iter_mut().enumerate() {
            let t = i as f32 / fs;
            let a = (t / 0.002).min(1.0);
            *o += amp * a * (-decay * t).exp() * (w * i as f32 + ph).sin();
        }
        k += 1;
    }
    let pk = crate::util::peak_abs(&out).max(1e-9);
    out.iter_mut().for_each(|v| *v *= 0.5 / pk);
    out
}

/// A riff of plucked notes (cycling through `notes_hz`), one every `note_s`, starting at [`LEAD_IN`].
pub fn riff(notes_hz: &[f32], fs: f32, dur_s: f32, note_s: f32, exp: f32, seed: u64) -> Vec<f32> {
    let n = (dur_s * fs) as usize + LEAD_IN;
    let mut out = vec![0.0f32; n];
    let mut k = 0;
    loop {
        let start = LEAD_IN + (k as f32 * note_s * fs) as usize;
        if start >= n {
            break;
        }
        let p = pluck(
            notes_hz[k % notes_hz.len()],
            fs,
            note_s * 1.5,
            exp,
            2.0,
            seed + k as u64,
        );
        for (i, v) in p.iter().enumerate() {
            if start + i < n {
                out[start + i] += v;
            }
        }
        k += 1;
    }
    out
}

/// Drive: `tanh(g x) / tanh(g)` (g ≤ 0 → unchanged), then scaled back to the input's peak.
pub fn tanh_drive(x: &[f32], g: f32) -> Vec<f32> {
    if g <= 0.0 {
        return x.to_vec();
    }
    let pk = crate::util::peak_abs(x).max(1e-9);
    let y: Vec<f32> = x.iter().map(|v| (g * v / pk).tanh()).collect();
    let py = crate::util::peak_abs(&y).max(1e-9);
    y.iter().map(|v| v * pk / py).collect()
}

/// Reverb ground truth.
#[derive(Clone, Copy, Debug)]
pub struct ReverbSpec {
    /// RT60 below / above `split_hz` (equal for a flat decay).
    pub rt60_low_s: f32,
    pub rt60_high_s: f32,
    pub split_hz: f32,
    pub predelay_s: f32,
    /// Direct-to-reverb energy ratio (dB).
    pub dr_db: f32,
    /// Independent L/R tails (else identical).
    pub decorrelated: bool,
}

/// Isolated 10 ms noise bursts every `interval_s` with an exponential noise reverb tail per [`ReverbSpec`]
/// (24 dB/oct split), plus a -90 dBFS noise floor. Returns (left, right).
pub fn reverb_hits(
    spec: &ReverbSpec,
    fs: f32,
    dur_s: f32,
    interval_s: f32,
    seed: u64,
) -> (Vec<f32>, Vec<f32>) {
    let n = (dur_s * fs) as usize + LEAD_IN;
    let mut l = vec![0.0f32; n];
    let mut r = vec![0.0f32; n];
    let mut rng = Rng::new(seed);
    let burst = (0.01 * fs) as usize;
    let tail_len = (spec.rt60_low_s.max(spec.rt60_high_s) * 1.3 * fs) as usize;
    let pd = (spec.predelay_s * fs) as usize;
    let kl = 6.9078 / spec.rt60_low_s;
    let kh = 6.9078 / spec.rt60_high_s;
    let mut k = 0;
    loop {
        let start = LEAD_IN + (k as f32 * interval_s * fs) as usize;
        if start + burst >= n {
            break;
        }
        // Dry burst: energy E_d = burst * amp^2 / 3 (uniform noise).
        let amp = 0.5f32;
        let mut ed = 0.0f64;
        for i in 0..burst {
            let v = amp * rng.bipolar();
            ed += (v * v) as f64;
            l[start + i] += v;
            r[start + i] += v;
        }
        // Tail: independent low-passed and high-passed noises (two 2nd-order sections each, 24 dB/oct at
        // `split_hz`), decaying separately; equal decay = plain white noise.
        let mut tails = [vec![0.0f32; tail_len], vec![0.0f32; tail_len]];
        for (ch, tail) in tails.iter_mut().enumerate() {
            let mut rng2 = Rng::new(if spec.decorrelated {
                seed * 7 + k as u64 * 2 + ch as u64
            } else {
                seed * 7 + k as u64 * 2
            });
            let mut lo: Vec<f32> = (0..tail_len).map(|_| rng2.bipolar()).collect();
            let mut hi: Vec<f32> = (0..tail_len).map(|_| rng2.bipolar()).collect();
            if spec.rt60_low_s != spec.rt60_high_s {
                let q = std::f64::consts::FRAC_1_SQRT_2;
                for _ in 0..2 {
                    Biquad::lowpass(fs as f64, spec.split_hz as f64, q).process(&mut lo);
                    Biquad::highpass(fs as f64, spec.split_hz as f64, q).process(&mut hi);
                }
            } else {
                hi.iter_mut().for_each(|v| *v = 0.0);
            }
            for (i, o) in tail.iter_mut().enumerate() {
                let t = i as f32 / fs;
                *o = lo[i] * (-kl * t).exp() + hi[i] * (-kh * t).exp();
            }
        }
        let et: f64 = tails[0].iter().map(|v| (*v as f64) * (*v as f64)).sum();
        let g = ((ed / et.max(1e-12)) * 10f64.powf(-spec.dr_db as f64 / 10.0)).sqrt() as f32;
        for i in 0..tail_len {
            let idx = start + pd + i;
            if idx < n {
                l[idx] += g * tails[0][i];
                r[idx] += g * tails[1][i];
            }
        }
        k += 1;
    }
    let mut fl = Rng::new(seed ^ 0xABCD);
    for i in 0..n {
        l[i] += 3e-5 * fl.bipolar();
        r[i] += 3e-5 * fl.bipolar();
    }
    (l, r)
}

/// Feedback delay: `y = x + mix · e`, `e[n] = x[n-D] + fb · lp(e[n-D])` where `lp` is an optional one-pole
/// low-pass at `lp_hz` applied once per repeat.
pub fn feedback_delay(
    x: &[f32],
    fs: f32,
    delay_s: f32,
    mix: f32,
    fb: f32,
    lp_hz: Option<f32>,
) -> Vec<f32> {
    let d = (delay_s * fs).round() as usize;
    let n = x.len();
    let mut e = vec![0.0f32; n];
    let a = lp_hz.map(|f| (-2.0 * PI * f / fs).exp()).unwrap_or(0.0);
    let mut lp = 0.0f32;
    let mut y = x.to_vec();
    for i in d..n {
        // Each repeat passes the loop filter once (the first repeat is filtered too).
        let inp = x[i - d] + fb * e[i - d];
        lp = (1.0 - a) * inp + a * lp;
        e[i] = if lp_hz.is_some() { lp } else { inp };
        y[i] += mix * e[i];
    }
    y
}

/// Short noise bursts (decaying 30 ms) every `interval_s`, independent noise per burst (a stand-in for a
/// phrase-like source whose repetitions are not sample-coherent).
pub fn burst_track(fs: f32, dur_s: f32, interval_s: f32, seed: u64) -> Vec<f32> {
    let n = (dur_s * fs) as usize + LEAD_IN;
    let mut out = vec![0.0f32; n];
    let mut rng = Rng::new(seed);
    let len = (0.08 * fs) as usize;
    let mut k = 0;
    loop {
        let start = LEAD_IN + (k as f32 * interval_s * fs) as usize;
        if start >= n {
            break;
        }
        for i in 0..len.min(n - start) {
            let t = i as f32 / fs;
            out[start + i] += 0.4 * rng.bipolar() * (-t / 0.012).exp();
        }
        k += 1;
    }
    out
}
