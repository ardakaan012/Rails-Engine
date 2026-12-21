//! Sample a set over the tile and make its maps.

use crate::noise::clamp01;
use crate::sets::{Set, Texel};

pub struct Maps {
    /// 0xAARRGGBB.
    pub albedo: Vec<u32>,
    pub normal: Vec<u32>,
    /// Occlusion, roughness, metallic in red, green, blue.
    pub orm: Vec<u32>,
}

fn byte(x: f32) -> u32 {
    (clamp01(x) * 255.0).round() as u32
}

pub fn bake(set: &Set, size: usize) -> Maps {
    let n = size * size;
    let texels: Vec<Texel> = (0..n).map(|i| (set.texel)(((i % size) as f32 + 0.5) / size as f32, ((i / size) as f32 + 0.5) / size as f32)).collect();
    let h = |x: isize, y: isize| -> f32 {
        let (x, y) = (x.rem_euclid(size as isize) as usize, y.rem_euclid(size as isize) as usize);
        let t = &texels[y * size + x];
        if set.card && t.alpha < 0.5 {
            0.0
        } else {
            t.height
        }
    };
    // Bumps as strong at any size: slopes per tile, not per texel.
    let k = set.bump * size as f32 / 256.0;
    // A blurred height for the occlusion: hollows are darker.
    let blur = box_blur(&texels.iter().map(|t| t.height).collect::<Vec<_>>(), size, (size / 64).max(2));
    let mut m = Maps { albedo: Vec::with_capacity(n), normal: Vec::with_capacity(n), orm: Vec::with_capacity(n) };
    for (i, t) in texels.iter().enumerate() {
        let (x, y) = ((i % size) as isize, (i / size) as isize);
        let a = if set.card { if t.alpha >= 0.5 { 255 } else { 0 } } else { 255 };
        m.albedo.push(a << 24 | byte(t.albedo[0]) << 16 | byte(t.albedo[1]) << 8 | byte(t.albedo[2]));
        // Green up (glTF): +y is toward the top row.
        let dx = (h(x + 1, y) - h(x - 1, y)) * 0.5 * k;
        let dup = (h(x, y - 1) - h(x, y + 1)) * 0.5 * k;
        let (nx, ny, nz) = (-dx, -dup, 1.0f32);
        let l = (nx * nx + ny * ny + nz * nz).sqrt();
        m.normal.push(0xff00_0000 | byte(nx / l * 0.5 + 0.5) << 16 | byte(ny / l * 0.5 + 0.5) << 8 | byte(nz / l * 0.5 + 0.5));
        let ao = clamp01(1.0 - (blur[i] - t.height).max(0.0) * 3.0);
        m.orm.push(0xff00_0000 | byte(ao) << 16 | byte(t.rough) << 8 | byte(t.metal));
    }
    m
}

/// A wrapping box blur (two passes of running sums).
fn box_blur(src: &[f32], size: usize, r: usize) -> Vec<f32> {
    let mut tmp = vec![0.0; src.len()];
    let mut out = vec![0.0; src.len()];
    let w = (2 * r + 1) as f32;
    let wrap = |i: isize| i.rem_euclid(size as isize) as usize;
    for y in 0..size {
        let row = &src[y * size..(y + 1) * size];
        let mut s: f32 = (-(r as isize)..=r as isize).map(|i| row[wrap(i)]).sum();
        for x in 0..size {
            tmp[y * size + x] = s / w;
            s += row[wrap(x as isize + r as isize + 1)] - row[wrap(x as isize - r as isize)];
        }
    }
    for x in 0..size {
        let col = |y: usize| tmp[y * size + x];
        let mut s: f32 = (-(r as isize)..=r as isize).map(|i| col(wrap(i))).sum();
        for y in 0..size {
            out[y * size + x] = s / w;
            s += col(wrap(y as isize + r as isize + 1)) - col(wrap(y as isize - r as isize));
        }
    }
    out
}
