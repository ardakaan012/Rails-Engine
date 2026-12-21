//! The building blocks: noise, envelopes, filters, mixing.

pub const RATE: u32 = 44100;
const SR: f32 = RATE as f32;

/// A small fast random generator (xorshift), so every run makes the same
/// sounds.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
    }
}

pub fn samples(secs: f32) -> usize {
    (secs * SR) as usize
}

/// White noise.
pub fn noise(rng: &mut Rng, secs: f32) -> Vec<f32> {
    (0..samples(secs)).map(|_| rng.next()).collect()
}

/// A sine whose frequency glides from `f0` to `f1` (Hz).
pub fn sine_glide(secs: f32, f0: f32, f1: f32) -> Vec<f32> {
    let n = samples(secs);
    let mut ph = 0.0f32;
    (0..n)
        .map(|i| {
            let t = i as f32 / n.max(1) as f32;
            ph += std::f32::consts::TAU * (f0 + (f1 - f0) * t) / SR;
            ph.sin()
        })
        .collect()
}

/// Attack (linear, seconds) then exponential decay to -60 dB in `decay` s.
pub fn env(x: &mut [f32], attack: f32, decay: f32) {
    let a = samples(attack).max(1);
    let k = (-6.9 / (decay * SR)).exp();
    let mut g = 1.0;
    for (i, s) in x.iter_mut().enumerate() {
        if i < a {
            *s *= i as f32 / a as f32;
        } else {
            g *= k;
            *s *= g;
        }
    }
}

/// One-pole low-pass at `hz`.
pub fn lowpass(x: &mut [f32], hz: f32) {
    let a = 1.0 - (-std::f32::consts::TAU * hz / SR).exp();
    let mut y = 0.0;
    for s in x.iter_mut() {
        y += a * (*s - y);
        *s = y;
    }
}

/// One-pole high-pass at `hz`.
pub fn highpass(x: &mut [f32], hz: f32) {
    let mut lp = x.to_vec();
    lowpass(&mut lp, hz);
    for (s, l) in x.iter_mut().zip(lp) {
        *s -= l;
    }
}

/// Band-pass (biquad, constant 0 dB peak) around `hz`, width `q`.
pub fn bandpass(x: &mut [f32], hz: f32, q: f32) {
    let w = std::f32::consts::TAU * hz / SR;
    let alpha = w.sin() / (2.0 * q);
    let a0 = 1.0 + alpha;
    let (b0, b2, a1, a2) = (alpha / a0, -alpha / a0, -2.0 * w.cos() / a0, (1.0 - alpha) / a0);
    let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
    for s in x.iter_mut() {
        let y = b0 * *s + b2 * x2 - a1 * y1 - a2 * y2;
        x2 = x1;
        x1 = *s;
        y2 = y1;
        y1 = y;
        *s = y;
    }
}

/// Add `src` × `gain` into `dst` starting at `at` seconds (grows `dst`).
pub fn mix(dst: &mut Vec<f32>, src: &[f32], at: f32, gain: f32) {
    let o = samples(at);
    if dst.len() < o + src.len() {
        dst.resize(o + src.len(), 0.0);
    }
    for (i, s) in src.iter().enumerate() {
        dst[o + i] += s * gain;
    }
}

/// A short room: a few quiet, darker echoes (a sense of space).
pub fn room(x: &mut Vec<f32>, size: f32, amount: f32) {
    let dry = x.clone();
    for (k, d) in [0.023f32, 0.037, 0.053, 0.071].iter().enumerate() {
        let mut e = dry.clone();
        lowpass(&mut e, 3500.0 - k as f32 * 600.0);
        mix(x, &e, d * size, amount * 0.7f32.powi(k as i32));
    }
}

/// Soft clip and scale so the loudest sample is at `peak` (0..1).
pub fn finish(x: &mut [f32], peak: f32) {
    for s in x.iter_mut() {
        *s = (*s * 1.2).tanh();
    }
    let m = x.iter().fold(0.0f32, |m, s| m.max(s.abs())).max(1e-6);
    for s in x.iter_mut() {
        *s *= peak / m;
    }
    // A few milliseconds of fade at the end (no click).
    let n = samples(0.005).min(x.len());
    let len = x.len();
    for i in 0..n {
        x[len - 1 - i] *= i as f32 / n as f32;
    }
}
