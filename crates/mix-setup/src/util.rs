//! Shared DSP helpers: dB conversions, RBJ biquads (filtering + analytic magnitude), FFT power spectra, envelopes,
//! simple regression and robust statistics.

use realfft::RealFftPlanner;
use std::f64::consts::PI;

/// Floor used for dB conversions of silence.
pub const DB_FLOOR: f32 = -160.0;

/// Amplitude to dB (floored at [`DB_FLOOR`]).
pub fn amp_db(a: f32) -> f32 {
    if a <= 1e-8 {
        DB_FLOOR
    } else {
        (20.0 * a.log10()).max(DB_FLOOR)
    }
}

/// Power (mean square) to dB (floored at [`DB_FLOOR`]).
pub fn pow_db(p: f32) -> f32 {
    if p <= 1e-16 {
        DB_FLOOR
    } else {
        (10.0 * p.log10()).max(DB_FLOOR)
    }
}

/// dB to amplitude.
pub fn db_amp(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Mean of the channels (mono fold-down).
pub fn mono(channels: &[&[f32]]) -> Vec<f32> {
    match channels.len() {
        0 => Vec::new(),
        1 => channels[0].to_vec(),
        n => {
            let len = channels.iter().map(|c| c.len()).min().unwrap_or(0);
            let k = 1.0 / n as f32;
            (0..len)
                .map(|i| channels.iter().map(|c| c[i]).sum::<f32>() * k)
                .collect()
        }
    }
}

/// Mean square of a slice (0 for empty).
pub fn mean_sq(x: &[f32]) -> f32 {
    if x.is_empty() {
        return 0.0;
    }
    (x.iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>() / x.len() as f64) as f32
}

/// Maximum absolute sample.
pub fn peak_abs(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// Median (NaN-free input; 0 for empty).
pub fn median(v: &[f32]) -> f32 {
    percentile(v, 0.5)
}

/// Linear-interpolated percentile `q` in 0..=1 (0 for empty).
pub fn percentile(v: &[f32], q: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s: Vec<f32> = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let pos = q.clamp(0.0, 1.0) * (s.len() - 1) as f32;
    let i = pos.floor() as usize;
    let j = (i + 1).min(s.len() - 1);
    s[i] + (s[j] - s[i]) * (pos - i as f32)
}

/// Sample standard deviation (0 for fewer than two values).
pub fn std_dev(v: &[f32]) -> f32 {
    if v.len() < 2 {
        return 0.0;
    }
    let m = v.iter().sum::<f32>() / v.len() as f32;
    (v.iter().map(|x| (x - m) * (x - m)).sum::<f32>() / (v.len() - 1) as f32).sqrt()
}

/// Least-squares line `y = a + b x`; returns `(a, b, r2)`. `None` for fewer than two distinct x.
pub fn linreg(x: &[f32], y: &[f32]) -> Option<(f32, f32, f32)> {
    let n = x.len().min(y.len());
    if n < 2 {
        return None;
    }
    let (mut sx, mut sy) = (0.0f64, 0.0f64);
    for i in 0..n {
        sx += x[i] as f64;
        sy += y[i] as f64;
    }
    let (mx, my) = (sx / n as f64, sy / n as f64);
    let (mut sxx, mut sxy, mut syy) = (0.0f64, 0.0f64, 0.0f64);
    for i in 0..n {
        let dx = x[i] as f64 - mx;
        let dy = y[i] as f64 - my;
        sxx += dx * dx;
        sxy += dx * dy;
        syy += dy * dy;
    }
    if sxx <= 1e-12 {
        return None;
    }
    let b = sxy / sxx;
    let a = my - b * mx;
    let r2 = if syy <= 1e-12 {
        1.0
    } else {
        (sxy * sxy) / (sxx * syy)
    };
    Some((a as f32, b as f32, r2 as f32))
}

/// Parabolic interpolation around index `i` of `y` (uses `y[i-1..=i+1]`): `(fractional index, peak value)`.
pub fn parabolic(y: &[f32], i: usize) -> (f32, f32) {
    if i == 0 || i + 1 >= y.len() {
        return (i as f32, y[i]);
    }
    let (a, b, c) = (y[i - 1], y[i], y[i + 1]);
    let d = a - 2.0 * b + c;
    if d.abs() < 1e-12 {
        return (i as f32, b);
    }
    let p = (0.5 * (a - c) / d).clamp(-0.5, 0.5);
    (i as f32 + p, b - 0.25 * (a - c) * p)
}

/// Normalised biquad `y = b0 x + b1 x1 + b2 x2 - a1 y1 - a2 y2` (RBJ audio-EQ cookbook designs), with state.
#[derive(Clone, Copy, Debug)]
pub struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    fn norm(b: [f64; 3], a: [f64; 3]) -> Self {
        Biquad {
            b: [b[0] / a[0], b[1] / a[0], b[2] / a[0]],
            a: [a[1] / a[0], a[2] / a[0]],
            z: [0.0; 2],
        }
    }

    fn w(fs: f64, f: f64) -> (f64, f64) {
        let w0 = 2.0 * PI * (f.clamp(1.0, 0.49 * fs)) / fs;
        (w0.cos(), w0.sin())
    }

    /// 2nd-order high-pass.
    pub fn highpass(fs: f64, f: f64, q: f64) -> Self {
        let (c, s) = Self::w(fs, f);
        let al = s / (2.0 * q);
        Self::norm(
            [(1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0],
            [1.0 + al, -2.0 * c, 1.0 - al],
        )
    }

    /// 2nd-order low-pass.
    pub fn lowpass(fs: f64, f: f64, q: f64) -> Self {
        let (c, s) = Self::w(fs, f);
        let al = s / (2.0 * q);
        Self::norm(
            [(1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0],
            [1.0 + al, -2.0 * c, 1.0 - al],
        )
    }

    /// Band-pass with 0 dB peak gain.
    pub fn bandpass(fs: f64, f: f64, q: f64) -> Self {
        let (c, s) = Self::w(fs, f);
        let al = s / (2.0 * q);
        Self::norm([al, 0.0, -al], [1.0 + al, -2.0 * c, 1.0 - al])
    }

    /// Peaking EQ.
    pub fn peaking(fs: f64, f: f64, gain_db: f64, q: f64) -> Self {
        let (c, s) = Self::w(fs, f);
        let a = 10f64.powf(gain_db / 40.0);
        let al = s / (2.0 * q);
        Self::norm(
            [1.0 + al * a, -2.0 * c, 1.0 - al * a],
            [1.0 + al / a, -2.0 * c, 1.0 - al / a],
        )
    }

    /// Shelf with slope `S = 1` (`high` = high shelf).
    pub fn shelf(fs: f64, f: f64, gain_db: f64, high: bool) -> Self {
        let (c, s) = Self::w(fs, f);
        let a = 10f64.powf(gain_db / 40.0);
        let al = s / 2.0 * 2f64.sqrt();
        let sa = 2.0 * a.sqrt() * al;
        if high {
            Self::norm(
                [
                    a * ((a + 1.0) + (a - 1.0) * c + sa),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
                    a * ((a + 1.0) + (a - 1.0) * c - sa),
                ],
                [
                    (a + 1.0) - (a - 1.0) * c + sa,
                    2.0 * ((a - 1.0) - (a + 1.0) * c),
                    (a + 1.0) - (a - 1.0) * c - sa,
                ],
            )
        } else {
            Self::norm(
                [
                    a * ((a + 1.0) - (a - 1.0) * c + sa),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * c),
                    a * ((a + 1.0) - (a - 1.0) * c - sa),
                ],
                [
                    (a + 1.0) + (a - 1.0) * c + sa,
                    -2.0 * ((a - 1.0) + (a + 1.0) * c),
                    (a + 1.0) + (a - 1.0) * c - sa,
                ],
            )
        }
    }

    /// Analytic magnitude (dB) at `f` Hz.
    pub fn mag_db(&self, fs: f64, f: f64) -> f64 {
        let w = 2.0 * PI * f / fs;
        let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
        let nr = self.b[0] + self.b[1] * c1 + self.b[2] * c2;
        let ni = -(self.b[1] * s1 + self.b[2] * s2);
        let dr = 1.0 + self.a[0] * c1 + self.a[1] * c2;
        let di = -(self.a[0] * s1 + self.a[1] * s2);
        10.0 * ((nr * nr + ni * ni) / (dr * dr + di * di))
            .max(1e-30)
            .log10()
    }

    /// Filter in place (transposed direct form II).
    pub fn process(&mut self, x: &mut [f32]) {
        let [b0, b1, b2] = self.b;
        let [a1, a2] = self.a;
        let [mut z1, mut z2] = self.z;
        for v in x.iter_mut() {
            let xi = *v as f64;
            let y = b0 * xi + z1;
            z1 = b1 * xi - a1 * y + z2;
            z2 = b2 * xi - a2 * y;
            *v = y as f32;
        }
        self.z = [z1, z2];
    }
}

/// Band-pass `x` around `f` (two cascaded band-pass sections at the given Q; a copy).
pub fn bandpass(x: &[f32], fs: f32, f: f32, q: f32) -> Vec<f32> {
    let mut y = x.to_vec();
    for _ in 0..2 {
        Biquad::bandpass(fs as f64, f as f64, q as f64).process(&mut y);
    }
    y
}

/// Hann window of length `n`.
pub fn hann(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / n as f32).cos())
        .collect()
}

/// Real FFT helper that keeps its plan and scratch buffers.
pub struct Fft {
    n: usize,
    plan: std::sync::Arc<dyn realfft::RealToComplex<f32>>,
    inp: Vec<f32>,
    out: Vec<realfft::num_complex::Complex<f32>>,
    scratch: Vec<realfft::num_complex::Complex<f32>>,
}

impl Fft {
    /// Plan a forward real FFT of size `n`.
    pub fn new(n: usize) -> Self {
        let plan = RealFftPlanner::<f32>::new().plan_fft_forward(n);
        let inp = plan.make_input_vec();
        let out = plan.make_output_vec();
        let scratch = plan.make_scratch_vec();
        Fft {
            n,
            plan,
            inp,
            out,
            scratch,
        }
    }

    /// FFT size.
    pub fn len(&self) -> usize {
        self.n
    }

    /// Always false (an FFT has at least one point).
    pub fn is_empty(&self) -> bool {
        false
    }

    /// Power spectrum (`n/2 + 1` bins, |X|²) of `x` (truncated/zero-padded to `n`), multiplied by `win` if given
    /// (window length ≤ n, applied to the first `win.len()` samples).
    pub fn power(&mut self, x: &[f32], win: Option<&[f32]>, out: &mut Vec<f32>) {
        self.inp.iter_mut().for_each(|v| *v = 0.0);
        let m = x.len().min(self.n);
        match win {
            Some(w) => {
                for i in 0..m.min(w.len()) {
                    self.inp[i] = x[i] * w[i];
                }
            }
            None => self.inp[..m].copy_from_slice(&x[..m]),
        }
        let _ = self
            .plan
            .process_with_scratch(&mut self.inp, &mut self.out, &mut self.scratch);
        out.clear();
        out.extend(self.out.iter().map(|c| c.norm_sqr()));
    }

    /// Complex spectrum of `x` (zero-padded to `n`), written into `out`.
    pub fn complex(&mut self, x: &[f32], out: &mut Vec<realfft::num_complex::Complex<f32>>) {
        self.inp.iter_mut().for_each(|v| *v = 0.0);
        let m = x.len().min(self.n);
        self.inp[..m].copy_from_slice(&x[..m]);
        let _ = self
            .plan
            .process_with_scratch(&mut self.inp, &mut self.out, &mut self.scratch);
        out.clear();
        out.extend_from_slice(&self.out);
    }
}

/// Inverse real FFT helper.
pub struct Ifft {
    plan: std::sync::Arc<dyn realfft::ComplexToReal<f32>>,
    scratch: Vec<realfft::num_complex::Complex<f32>>,
}

impl Ifft {
    /// Plan an inverse real FFT of size `n`.
    pub fn new(n: usize) -> Self {
        let plan = RealFftPlanner::<f32>::new().plan_fft_inverse(n);
        let scratch = plan.make_scratch_vec();
        Ifft { plan, scratch }
    }

    /// Inverse transform (unnormalised: the result is `n` times the true inverse). `spec` is consumed as scratch.
    pub fn run(&mut self, spec: &mut [realfft::num_complex::Complex<f32>], out: &mut [f32]) {
        if let Some(c) = spec.first_mut() {
            c.im = 0.0;
        }
        if let Some(c) = spec.last_mut() {
            c.im = 0.0;
        }
        let _ = self.plan.process_with_scratch(spec, out, &mut self.scratch);
    }
}

/// Dot product with 8 independent accumulators (vectorises; f32 is accurate enough for correlations).
pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    let (a, b) = (&a[..n], &b[..n]);
    let mut acc = [0.0f32; 8];
    let mut ca = a.chunks_exact(8);
    let mut cb = b.chunks_exact(8);
    for (x, y) in (&mut ca).zip(&mut cb) {
        for k in 0..8 {
            acc[k] += x[k] * y[k];
        }
    }
    let tail: f32 = ca
        .remainder()
        .iter()
        .zip(cb.remainder())
        .map(|(x, y)| x * y)
        .sum();
    acc.iter().sum::<f32>() + tail
}

/// FFT autocorrelation `r[τ] = Σ x[i] x[i+τ]` for τ in `0..=max_lag` (plans kept between calls).
pub struct Autocorr {
    n: usize,
    fwd: Fft,
    inv: Ifft,
    spec: Vec<realfft::num_complex::Complex<f32>>,
    out: Vec<f32>,
}

impl Autocorr {
    /// For frames up to `frame` samples and lags up to `max_lag`.
    pub fn new(frame: usize, max_lag: usize) -> Self {
        let n = (frame + max_lag + 1).next_power_of_two();
        Autocorr {
            n,
            fwd: Fft::new(n),
            inv: Ifft::new(n),
            spec: Vec::new(),
            out: vec![0.0; n],
        }
    }

    /// Autocorrelation of `x` (length ≤ the planned frame) up to `max_lag` (≤ the planned lag).
    pub fn run(&mut self, x: &[f32], max_lag: usize) -> Vec<f32> {
        self.fwd.complex(x, &mut self.spec);
        for c in self.spec.iter_mut() {
            *c = realfft::num_complex::Complex::new(c.norm_sqr(), 0.0);
        }
        self.inv.run(&mut self.spec, &mut self.out);
        let k = 1.0 / self.n as f32;
        self.out[..=max_lag.min(self.n - 1)]
            .iter()
            .map(|v| v * k)
            .collect()
    }
}

/// Peak-follower envelope in dB at `hop` samples: instant attack, exponential release with `release_s`.
pub fn peak_env_db(x: &[f32], fs: f32, hop: usize, release_s: f32) -> Vec<f32> {
    let k = (-1.0 / (release_s * fs)).exp();
    let mut e = 0.0f32;
    let mut out = Vec::with_capacity(x.len() / hop + 1);
    for (i, v) in x.iter().enumerate() {
        let a = v.abs();
        e = if a > e { a } else { e * k };
        if i % hop == hop - 1 {
            out.push(amp_db(e));
        }
    }
    out
}

/// Mean-square energy in consecutive frames of `hop` samples, centred windows of `win` samples (in dB).
pub fn rms_env_db(x: &[f32], hop: usize, win: usize) -> Vec<f32> {
    let n = x.len() / hop;
    let mut cum = Vec::with_capacity(x.len() + 1);
    let mut acc = 0.0f64;
    cum.push(0.0);
    for v in x {
        acc += (*v as f64) * (*v as f64);
        cum.push(acc);
    }
    (0..n)
        .map(|f| {
            let c = f * hop + hop / 2;
            let a = c.saturating_sub(win / 2);
            let b = (c + win / 2).min(x.len());
            if b <= a {
                DB_FLOOR
            } else {
                pow_db(((cum[b] - cum[a]) / (b - a) as f64) as f32)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rbj_peak_has_gain_at_centre() {
        let b = Biquad::peaking(48000.0, 1000.0, 6.0, 2.0);
        assert!((b.mag_db(48000.0, 1000.0) - 6.0).abs() < 1e-6);
        assert!(b.mag_db(48000.0, 50.0).abs() < 0.1);
        let s = Biquad::shelf(48000.0, 200.0, -4.0, false);
        assert!((s.mag_db(48000.0, 20.0) + 4.0).abs() < 0.2);
        assert!((s.mag_db(48000.0, 200.0) + 2.0).abs() < 0.1);
    }

    #[test]
    fn regression_and_percentiles() {
        let (a, b, r2) = linreg(&[0.0, 1.0, 2.0], &[1.0, 3.0, 5.0]).unwrap();
        assert!((a - 1.0).abs() < 1e-6 && (b - 2.0).abs() < 1e-6 && (r2 - 1.0).abs() < 1e-6);
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
        let (p, v) = parabolic(&[0.0, 1.0, 0.0], 1);
        assert!((p - 1.0).abs() < 1e-6 && (v - 1.0).abs() < 1e-6);
    }

    #[test]
    fn biquad_filter_matches_analytic_response() {
        let fs = 48000.0;
        let mut b = Biquad::highpass(fs, 1000.0, std::f64::consts::FRAC_1_SQRT_2);
        let mut x: Vec<f32> = (0..48000)
            .map(|i| (2.0 * std::f32::consts::PI * 250.0 * i as f32 / 48000.0).sin())
            .collect();
        b.process(&mut x);
        let measured = amp_db(peak_abs(&x[24000..]));
        let analytic = b.mag_db(fs, 250.0) as f32;
        assert!(
            (measured - analytic).abs() < 0.2,
            "{measured} vs {analytic}"
        );
    }
}
