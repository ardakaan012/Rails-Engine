//! The recipes. Each sound is a few layers: a sharp transient, a body of
//! filtered noise, sometimes a tone, and a little room.

use crate::dsp::*;

/// A shot: the crack, the blast, a low thump and the tail. `tail`: how long
/// the tail rings (a burst uses a shorter one so shots do not smear).
pub fn shot(seed: u64, tail: f32) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let mut out = Vec::new();
    let mut crack = noise(&mut r, 0.006);
    highpass(&mut crack, 2500.0);
    env(&mut crack, 0.0002, 0.004);
    mix(&mut out, &crack, 0.0, 1.0);
    let mut blast = noise(&mut r, 0.25);
    lowpass(&mut blast, 2200.0);
    env(&mut blast, 0.0005, 0.09);
    mix(&mut out, &blast, 0.0, 1.4);
    let mut thump = sine_glide(0.18, 95.0, 42.0);
    env(&mut thump, 0.001, 0.12);
    mix(&mut out, &thump, 0.0, 0.9);
    let mut t = noise(&mut r, tail);
    bandpass(&mut t, 700.0, 0.7);
    env(&mut t, 0.01, tail * 0.8);
    mix(&mut out, &t, 0.01, 0.5);
    room(&mut out, 1.4, 0.35);
    finish(&mut out, 0.95);
    out
}

/// The trigger on an empty chamber: a light double click.
pub fn dry_fire(seed: u64) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let mut out = Vec::new();
    for (at, g, hz) in [(0.0, 1.0, 3200.0), (0.028, 0.6, 2400.0)] {
        let mut c = noise(&mut r, 0.012);
        bandpass(&mut c, hz, 2.5);
        env(&mut c, 0.0002, 0.006);
        mix(&mut out, &c, at, g);
    }
    room(&mut out, 0.5, 0.15);
    finish(&mut out, 0.5);
    out
}

/// Metal knock with a short ring (inharmonic partials).
fn clack(r: &mut Rng, ring: f32, partials: &[f32]) -> Vec<f32> {
    let mut out = Vec::new();
    let mut c = noise(r, 0.015);
    bandpass(&mut c, 2800.0, 1.2);
    env(&mut c, 0.0002, 0.008);
    mix(&mut out, &c, 0.0, 1.0);
    for (k, &f) in partials.iter().enumerate() {
        let mut s = sine_glide(ring, f, f * 0.995);
        env(&mut s, 0.0005, ring * (0.8 - 0.15 * k as f32));
        mix(&mut out, &s, 0.0, 0.25 / (k + 1) as f32);
    }
    out
}

/// A slide of metal on metal (filtered noise, shaped).
fn slide(r: &mut Rng, secs: f32, hz: f32) -> Vec<f32> {
    let mut s = noise(r, secs);
    bandpass(&mut s, hz, 1.5);
    let n = s.len();
    for (i, x) in s.iter_mut().enumerate() {
        let t = i as f32 / n as f32;
        *x *= (t * std::f32::consts::PI).sin();
    }
    s
}

pub fn mag_out(seed: u64) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let mut out = clack(&mut r, 0.08, &[1900.0, 3300.0]);
    let s = slide(&mut r, 0.12, 2600.0);
    mix(&mut out, &s, 0.01, 0.5);
    room(&mut out, 0.6, 0.2);
    finish(&mut out, 0.6);
    out
}

pub fn mag_in(seed: u64) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let mut out = slide(&mut r, 0.06, 2200.0);
    let c = clack(&mut r, 0.12, &[1700.0, 2900.0, 4600.0]);
    mix(&mut out, &c, 0.055, 1.0);
    let c2 = clack(&mut r, 0.06, &[2100.0]);
    mix(&mut out, &c2, 0.085, 0.5);
    room(&mut out, 0.6, 0.2);
    finish(&mut out, 0.7);
    out
}

/// Pull the charging handle back and let it slam forward.
pub fn charge(seed: u64) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let mut out = slide(&mut r, 0.14, 1800.0);
    let back = clack(&mut r, 0.05, &[1500.0]);
    mix(&mut out, &back, 0.13, 0.6);
    let fwd = clack(&mut r, 0.16, &[1300.0, 2500.0, 3900.0]);
    mix(&mut out, &fwd, 0.24, 1.0);
    room(&mut out, 0.6, 0.2);
    finish(&mut out, 0.75);
    out
}

/// A bullet into concrete: a crack and falling grit.
pub fn hit_concrete(seed: u64) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let mut out = Vec::new();
    let mut c = noise(&mut r, 0.01);
    highpass(&mut c, 1800.0);
    env(&mut c, 0.0002, 0.006);
    mix(&mut out, &c, 0.0, 1.0);
    let mut grit = noise(&mut r, 0.22);
    highpass(&mut grit, 2500.0);
    env(&mut grit, 0.003, 0.14);
    mix(&mut out, &grit, 0.004, 0.45);
    for k in 0..6 {
        let mut t = noise(&mut r, 0.004);
        highpass(&mut t, 4000.0);
        mix(&mut out, &t, 0.03 + k as f32 * 0.021 + r.next().abs() * 0.01, 0.15);
    }
    room(&mut out, 1.0, 0.2);
    finish(&mut out, 0.7);
    out
}

/// Into earth: a dull thud and a puff of soil.
pub fn hit_dirt(seed: u64) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let mut out = Vec::new();
    let mut t = noise(&mut r, 0.16);
    lowpass(&mut t, 450.0);
    env(&mut t, 0.001, 0.07);
    mix(&mut out, &t, 0.0, 1.6);
    let mut low = sine_glide(0.1, 120.0, 60.0);
    env(&mut low, 0.001, 0.06);
    mix(&mut out, &low, 0.0, 0.4);
    let mut puff = noise(&mut r, 0.2);
    bandpass(&mut puff, 1500.0, 0.8);
    env(&mut puff, 0.01, 0.12);
    mix(&mut out, &puff, 0.005, 0.25);
    finish(&mut out, 0.65);
    out
}

/// Into metal: a sharp tick and a bright ring.
pub fn hit_metal(seed: u64) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let mut out = clack(&mut r, 0.45, &[1250.0, 2710.0, 4130.0, 5870.0]);
    let mut tick = noise(&mut r, 0.005);
    highpass(&mut tick, 3000.0);
    mix(&mut out, &tick, 0.0, 0.6);
    room(&mut out, 1.0, 0.2);
    finish(&mut out, 0.7);
    out
}

/// Into flesh: a wet, soft thud.
pub fn hit_flesh(seed: u64) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let mut out = Vec::new();
    let mut t = noise(&mut r, 0.12);
    lowpass(&mut t, 300.0);
    env(&mut t, 0.001, 0.06);
    mix(&mut out, &t, 0.0, 1.8);
    let mut wet = noise(&mut r, 0.1);
    bandpass(&mut wet, 650.0, 2.0);
    let n = wet.len();
    for (i, x) in wet.iter_mut().enumerate() {
        // A squelch: a wobble that dies out.
        let t = i as f32 / n as f32;
        *x *= (1.0 - t) * (0.6 + 0.4 * (t * 60.0).sin());
    }
    mix(&mut out, &wet, 0.004, 0.7);
    finish(&mut out, 0.6);
    out
}

/// A boot on dirt: heel then toe, a soft crunch.
pub fn step(seed: u64) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let mut out = Vec::new();
    for (at, g, secs) in [(0.0, 1.0, 0.07), (0.045, 0.6, 0.08)] {
        let mut s = noise(&mut r, secs);
        lowpass(&mut s, 1100.0 + r.next() * 200.0);
        env(&mut s, 0.002, secs * 0.6);
        mix(&mut out, &s, at, g);
        let mut c = noise(&mut r, secs);
        bandpass(&mut c, 3000.0, 1.0);
        env(&mut c, 0.004, secs * 0.5);
        mix(&mut out, &c, at + 0.003, g * 0.25);
    }
    finish(&mut out, 0.45);
    out
}

/// Landing from a jump: both boots, heavier, with gear rattling.
pub fn land(seed: u64) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let mut out = Vec::new();
    let mut t = noise(&mut r, 0.2);
    lowpass(&mut t, 700.0);
    env(&mut t, 0.002, 0.11);
    mix(&mut out, &t, 0.0, 1.5);
    let s2 = step(seed + 7);
    mix(&mut out, &s2, 0.02, 0.6);
    let rattle = clack(&mut r, 0.06, &[2300.0, 3700.0]);
    mix(&mut out, &rattle, 0.03, 0.25);
    finish(&mut out, 0.6);
    out
}

/// Every sound: (file name, samples).
pub fn all() -> Vec<(&'static str, Vec<f32>)> {
    vec![
        ("shot_single.wav", shot(1, 0.45)),
        ("shot_auto.wav", shot(2, 0.22)),
        ("dry_fire.wav", dry_fire(3)),
        ("mag_out.wav", mag_out(4)),
        ("mag_in.wav", mag_in(5)),
        ("charge.wav", charge(6)),
        ("hit_concrete.wav", hit_concrete(7)),
        ("hit_dirt.wav", hit_dirt(8)),
        ("hit_metal.wav", hit_metal(9)),
        ("hit_flesh.wav", hit_flesh(10)),
        ("step_1.wav", step(11)),
        ("step_2.wav", step(12)),
        ("step_3.wav", step(13)),
        ("step_4.wav", step(14)),
        ("land.wav", land(15)),
    ]
}
