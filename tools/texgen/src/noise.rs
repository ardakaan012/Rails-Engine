//! Tileable noise: every pattern repeats across the 0..1 square, so the
//! textures tile without seams.

fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

/// 0..1 from integer coordinates and a seed.
pub fn rand2(x: i32, y: i32, seed: u32) -> f32 {
    hash((x as u32).wrapping_mul(0x9e37_79b9) ^ hash((y as u32).wrapping_mul(0x85eb_ca6b) ^ seed.wrapping_mul(0xc2b2_ae35))) as f32 / u32::MAX as f32
}

fn smooth(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Value noise, 0..1, with `period` cells across the square (u, v in 0..1).
pub fn value(u: f32, v: f32, period: i32, seed: u32) -> f32 {
    let (x, y) = (u * period as f32, v * period as f32);
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (smooth(x - x0), smooth(y - y0));
    let w = |a: f32| (a as i32).rem_euclid(period);
    let (ix, iy) = (w(x0), w(y0));
    let (jx, jy) = ((ix + 1) % period, (iy + 1) % period);
    let a = rand2(ix, iy, seed);
    let b = rand2(jx, iy, seed);
    let c = rand2(ix, jy, seed);
    let d = rand2(jx, jy, seed);
    let top = a + (b - a) * fx;
    let bot = c + (d - c) * fx;
    top + (bot - top) * fy
}

/// Fractal value noise, 0..1: `octaves` layers, each twice as fine.
pub fn fbm(u: f32, v: f32, period: i32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut norm, mut p) = (0.0, 0.5, 0.0, period);
    for o in 0..octaves {
        sum += value(u, v, p, seed.wrapping_add(o * 101)) * amp;
        norm += amp;
        amp *= 0.5;
        p *= 2;
    }
    sum / norm
}

/// Cellular noise: distances to the nearest and second nearest of one
/// random point per cell (`period` cells across), and the nearest's cell
/// id (0..1).
pub fn worley(u: f32, v: f32, period: i32, seed: u32) -> (f32, f32, f32) {
    let (x, y) = (u * period as f32, v * period as f32);
    let (cx, cy) = (x.floor() as i32, y.floor() as i32);
    let (mut f1, mut f2, mut id) = (9.0f32, 9.0f32, 0.0);
    for dy in -1..=1 {
        for dx in -1..=1 {
            let (gx, gy) = (cx + dx, cy + dy);
            let (wx, wy) = (gx.rem_euclid(period), gy.rem_euclid(period));
            let px = gx as f32 + rand2(wx, wy, seed);
            let py = gy as f32 + rand2(wx, wy, seed ^ 0x5bd1_e995);
            let d = ((px - x).powi(2) + (py - y).powi(2)).sqrt();
            if d < f1 {
                f2 = f1;
                f1 = d;
                id = rand2(wx, wy, seed ^ 0x27d4_eb2f);
            } else if d < f2 {
                f2 = d;
            }
        }
    }
    (f1, f2, id)
}

pub fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

pub fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = clamp01((x - a) / (b - a));
    t * t * (3.0 - 2.0 * t)
}

pub fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

pub fn mul3(a: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}
