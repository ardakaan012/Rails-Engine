//! Bus effects: low-pass and high-pass filters (biquad) and a reverb
//! (Freeverb: eight comb and four all-pass filters a side).

use std::f32::consts::PI;

/// An effect on a bus, with its settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Effect {
    /// Lets sounds below `cutoff` Hz through (muffled: under water,
    /// behind a wall). `resonance` is the filter's Q (0.707: flat).
    LowPass { cutoff: f32, resonance: f32 },
    /// Lets sounds above `cutoff` Hz through (thin: radio, phone).
    HighPass { cutoff: f32, resonance: f32 },
    /// Room echo. `room_size` and `damping` 0..1; `wet` and `dry` are the
    /// levels of the echo and of the sound itself; `width` the stereo width.
    Reverb { room_size: f32, damping: f32, wet: f32, dry: f32, width: f32 },
}

impl Effect {
    pub const NAMES: [&'static str; 3] = ["LowPass", "HighPass", "Reverb"];

    pub fn name(&self) -> &'static str {
        match self {
            Effect::LowPass { .. } => "LowPass",
            Effect::HighPass { .. } => "HighPass",
            Effect::Reverb { .. } => "Reverb",
        }
    }

    /// A new effect with useful settings.
    pub fn default_of(name: &str) -> Option<Effect> {
        Some(match name {
            "LowPass" => Effect::LowPass { cutoff: 2000.0, resonance: 0.707 },
            "HighPass" => Effect::HighPass { cutoff: 500.0, resonance: 0.707 },
            "Reverb" => Effect::Reverb { room_size: 0.6, damping: 0.5, wet: 0.3, dry: 1.0, width: 1.0 },
            _ => return None,
        })
    }
}

/// Biquad filter, transposed direct form II, one state per side.
#[derive(Clone, Debug, Default)]
pub struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    z: [[f32; 2]; 2],
    set: Option<(bool, u32, u32, u32)>,
}

impl Biquad {
    fn configure(&mut self, high: bool, cutoff: f32, q: f32, rate: u32) {
        let key = (high, cutoff.to_bits(), q.to_bits(), rate);
        if self.set == Some(key) {
            return;
        }
        self.set = Some(key);
        let f = cutoff.clamp(10.0, rate as f32 * 0.45);
        let w = 2.0 * PI * f / rate as f32;
        let (s, c) = w.sin_cos();
        let alpha = s / (2.0 * q.max(0.1));
        let a0 = 1.0 + alpha;
        let (b0, b1) = if high { ((1.0 + c) / 2.0, -(1.0 + c)) } else { ((1.0 - c) / 2.0, 1.0 - c) };
        self.b = [b0 / a0, b1 / a0, b0 / a0];
        self.a = [-2.0 * c / a0, (1.0 - alpha) / a0];
    }

    fn run(&mut self, buf: &mut [f32]) {
        let (b, a) = (self.b, self.a);
        for fr in buf.chunks_exact_mut(2) {
            for (ch, x) in fr.iter_mut().enumerate() {
                let z = &mut self.z[ch];
                let y = b[0] * *x + z[0];
                z[0] = b[1] * *x - a[0] * y + z[1];
                z[1] = b[2] * *x - a[1] * y;
                *x = y;
            }
        }
    }
}

const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASSES: [usize; 4] = [556, 441, 341, 225];
const SPREAD: usize = 23;

#[derive(Clone, Debug)]
struct Comb {
    buf: Vec<f32>,
    i: usize,
    store: f32,
}

impl Comb {
    #[inline]
    fn run(&mut self, x: f32, feedback: f32, damp: f32) -> f32 {
        let out = self.buf[self.i];
        self.store = out * (1.0 - damp) + self.store * damp;
        self.buf[self.i] = x + self.store * feedback;
        self.i = (self.i + 1) % self.buf.len();
        out
    }
}

#[derive(Clone, Debug)]
struct AllPass {
    buf: Vec<f32>,
    i: usize,
}

impl AllPass {
    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let b = self.buf[self.i];
        self.buf[self.i] = x + b * 0.5;
        self.i = (self.i + 1) % self.buf.len();
        b - x
    }
}

/// Freeverb.
#[derive(Clone, Debug)]
pub struct Reverb {
    combs: [Vec<Comb>; 2],
    allpasses: [Vec<AllPass>; 2],
}

impl Reverb {
    pub fn new(rate: u32) -> Reverb {
        let k = rate as f32 / 44100.0;
        let len = |n: usize, side: usize| (((n + side * SPREAD) as f32 * k) as usize).max(1);
        let combs = [0, 1].map(|s| COMBS.iter().map(|n| Comb { buf: vec![0.0; len(*n, s)], i: 0, store: 0.0 }).collect());
        let allpasses = [0, 1].map(|s| ALLPASSES.iter().map(|n| AllPass { buf: vec![0.0; len(*n, s)], i: 0 }).collect());
        Reverb { combs, allpasses }
    }

    fn run(&mut self, buf: &mut [f32], room: f32, damping: f32, wet: f32, dry: f32, width: f32) {
        let feedback = room.clamp(0.0, 1.0) * 0.28 + 0.7;
        let damp = damping.clamp(0.0, 1.0) * 0.4;
        let width = width.clamp(0.0, 1.0);
        let wet1 = wet * (width / 2.0 + 0.5);
        let wet2 = wet * ((1.0 - width) / 2.0);
        for fr in buf.chunks_exact_mut(2) {
            let input = (fr[0] + fr[1]) * 0.015;
            let mut out = [0.0f32; 2];
            for (s, o) in out.iter_mut().enumerate() {
                let mut acc = 0.0;
                for c in self.combs[s].iter_mut() {
                    acc += c.run(input, feedback, damp);
                }
                for a in self.allpasses[s].iter_mut() {
                    acc = a.run(acc);
                }
                *o = acc;
            }
            let (l, r) = (fr[0], fr[1]);
            fr[0] = out[0] * wet1 + out[1] * wet2 + l * dry;
            fr[1] = out[1] * wet1 + out[0] * wet2 + r * dry;
        }
    }
}

/// The running state of one effect on a bus.
#[derive(Clone, Debug)]
pub enum EffectState {
    Filter(Biquad),
    Reverb(Box<Reverb>),
}

impl EffectState {
    pub fn new(e: &Effect, rate: u32) -> EffectState {
        match e {
            Effect::Reverb { .. } => EffectState::Reverb(Box::new(Reverb::new(rate))),
            _ => EffectState::Filter(Biquad::default()),
        }
    }

    /// Process stereo interleaved `buf` in place.
    pub fn run(&mut self, e: &Effect, buf: &mut [f32], rate: u32) {
        match (self, *e) {
            (EffectState::Filter(f), Effect::LowPass { cutoff, resonance }) => {
                f.configure(false, cutoff, resonance, rate);
                f.run(buf);
            }
            (EffectState::Filter(f), Effect::HighPass { cutoff, resonance }) => {
                f.configure(true, cutoff, resonance, rate);
                f.run(buf);
            }
            (EffectState::Reverb(r), Effect::Reverb { room_size, damping, wet, dry, width }) => r.run(buf, room_size, damping, wet, dry, width),
            (s, e) => {
                *s = EffectState::new(&e, rate);
                s.run(&e, buf, rate);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f32, rate: u32, n: usize) -> Vec<f32> {
        (0..n).flat_map(|i| {
            let v = (2.0 * PI * freq * i as f32 / rate as f32).sin();
            [v, v]
        })
        .collect()
    }

    fn rms(b: &[f32]) -> f32 {
        (b.iter().map(|x| x * x).sum::<f32>() / b.len() as f32).sqrt()
    }

    #[test]
    fn filters_cut_the_right_side() {
        let rate = 48000;
        let lp = Effect::LowPass { cutoff: 500.0, resonance: 0.707 };
        let hp = Effect::HighPass { cutoff: 500.0, resonance: 0.707 };
        let level = |e: &Effect, f: f32| {
            let mut b = tone(f, rate, 9600);
            let mut s = EffectState::new(e, rate);
            s.run(e, &mut b, rate);
            rms(&b[9600..]) / (0.5f32).sqrt()
        };
        assert!(level(&lp, 100.0) > 0.95 && level(&lp, 8000.0) < 0.02);
        assert!(level(&hp, 8000.0) > 0.95 && level(&hp, 100.0) < 0.1);
        assert!((level(&lp, 500.0) - 0.707).abs() < 0.05, "-3 dB at the cutoff");
    }

    #[test]
    fn reverb_leaves_a_tail() {
        let rate = 44100;
        let e = Effect::default_of("Reverb").unwrap();
        let mut s = EffectState::new(&e, rate);
        let mut b = vec![0.0f32; 2 * 44100];
        b[0] = 1.0;
        b[1] = 1.0;
        s.run(&e, &mut b, rate);
        let tail = rms(&b[2 * 4000..2 * 20000]);
        assert!(tail > 1e-4, "{tail}");
        assert!(b.iter().all(|x| x.is_finite() && x.abs() < 2.0));
        // Silence in → silence out (stable, no runaway feedback).
        let mut z = vec![0.0f32; 2 * 44100];
        let mut s = EffectState::new(&e, rate);
        s.run(&e, &mut z, rate);
        assert!(z.iter().all(|x| *x == 0.0));
    }
}
