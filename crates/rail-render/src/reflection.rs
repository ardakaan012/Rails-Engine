//! A small prefiltered reflection cube made from the sky (GPU backends use
//! it for the reflections of the PBR light): six faces of `SIZE²` texels,
//! `MIPS` levels, level k for roughness k / (MIPS - 1) (GGX lobe,
//! importance sampled). Made on the CPU when the sky changes: about 260 000
//! sky lookups, a few milliseconds.

use crate::env::{SkyDesc, SkyKind};
use crate::Image;
use rail_math::Vec3;

/// Face size of the finest level.
pub const SIZE: usize = 32;
/// Levels: 32, 16, 8, 4, 2, 1.
pub const MIPS: usize = 6;

/// Texels of all levels: for each level, faces +X, -X, +Y, -Y, +Z, -Z
/// (the GPU's cube order), rows top to bottom.
pub fn texel_count() -> usize {
    (0..MIPS).map(|m| 6 * (SIZE >> m).max(1).pow(2)).sum()
}

/// Everything the cube depends on (the backend makes it again when this
/// changes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReflectionKey {
    pub sky: Option<SkyDesc>,
    pub sun_dir: Vec3,
    pub filmic: bool,
    /// The panorama image's version (0 without one).
    pub panorama_version: u64,
}

/// The unit direction of face `face`, texel (x, y) of a `size` face.
pub fn face_dir(face: usize, x: usize, y: usize, size: usize) -> Vec3 {
    let s = (x as f32 + 0.5) / size as f32 * 2.0 - 1.0;
    let t = (y as f32 + 0.5) / size as f32 * 2.0 - 1.0;
    let d = match face {
        0 => Vec3::new(1.0, -t, -s),
        1 => Vec3::new(-1.0, -t, s),
        2 => Vec3::new(s, 1.0, t),
        3 => Vec3::new(s, -1.0, -t),
        4 => Vec3::new(s, -t, 1.0),
        _ => Vec3::new(-s, -t, -1.0),
    };
    d.normalize_or_zero()
}

fn to_linear(c: Vec3) -> Vec3 {
    Vec3::new(crate::srgb_to_linear(c.x.clamp(0.0, 1.0)), crate::srgb_to_linear(c.y.clamp(0.0, 1.0)), crate::srgb_to_linear(c.z.clamp(0.0, 1.0)))
}

/// The sky's light seen in direction `dir`, as the GPU's sky draws it
/// (linear in the filmic look).
pub fn sky_color(sky: &SkyDesc, sun_dir: Vec3, filmic: bool, panorama: Option<&Image>, dir: Vec3) -> Vec3 {
    let lin = |c: Vec3| if filmic { to_linear(c) } else { c };
    let base = match sky.kind {
        SkyKind::Panorama(_) => match panorama.filter(|i| i.w > 0 && i.h > 0) {
            Some(img) => {
                let u = dir.x.atan2(-dir.z) / std::f32::consts::TAU + 0.5;
                let v = dir.y.clamp(-1.0, 1.0).acos() / std::f32::consts::PI;
                let x = ((u * img.w as f32) as u32).min(img.w - 1);
                let y = ((v * img.h as f32) as u32).min(img.h - 1);
                let p = img.get(x, y);
                Vec3::new(((p >> 16) & 255) as f32, ((p >> 8) & 255) as f32, (p & 255) as f32) * (1.0 / 255.0)
            }
            None => Vec3::splat(0.5),
        },
        SkyKind::Gradient { top, horizon, ground } => {
            if dir.y >= 0.0 {
                horizon.lerp(top, dir.y.sqrt())
            } else {
                horizon.lerp(ground, (-dir.y * 6.0).min(1.0))
            }
        }
    };
    let mut c = lin(base) * sky.energy;
    if sky.sun_degrees > 0.0 {
        let cos_r = sky.sun_degrees.to_radians().cos();
        let k = dir.dot(sun_dir);
        if k > cos_r {
            c = lin(sky.sun_color) * if filmic { 12.0 } else { 1.0 };
        } else {
            let glow = ((k - cos_r + 0.03) / 0.03).clamp(0.0, 1.0);
            c += lin(sky.sun_color) * (glow * glow * 0.5);
        }
    }
    c
}

fn radical_inverse(mut b: u32) -> f32 {
    b = b.rotate_right(16);
    b = ((b & 0x5555_5555) << 1) | ((b & 0xAAAA_AAAA) >> 1);
    b = ((b & 0x3333_3333) << 2) | ((b & 0xCCCC_CCCC) >> 2);
    b = ((b & 0x0F0F_0F0F) << 4) | ((b & 0xF0F0_F0F0) >> 4);
    b = ((b & 0x00FF_00FF) << 8) | ((b & 0xFF00_FF00) >> 8);
    b as f32 * 2.328_306_4e-10
}

/// Fill `out` (cleared first) with the cube's texels, linear RGB, levels
/// and faces as `texel_count` describes.
pub fn make_cube(sky: &SkyDesc, sun_dir: Vec3, filmic: bool, panorama: Option<&Image>, out: &mut Vec<Vec3>) {
    out.clear();
    out.reserve(texel_count());
    const SAMPLES: u32 = 48;
    for m in 0..MIPS {
        let size = (SIZE >> m).max(1);
        let rough = m as f32 / (MIPS - 1) as f32;
        let a = (rough * rough).max(1e-3);
        for face in 0..6 {
            for y in 0..size {
                for x in 0..size {
                    let n = face_dir(face, x, y, size);
                    if m == 0 {
                        // Sharp: a few looks inside the texel.
                        let mut sum = Vec3::ZERO;
                        for (ox, oy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                            let s = (x as f32 + ox) / size as f32 * 2.0 - 1.0;
                            let t = (y as f32 + oy) / size as f32 * 2.0 - 1.0;
                            let d = match face {
                                0 => Vec3::new(1.0, -t, -s),
                                1 => Vec3::new(-1.0, -t, s),
                                2 => Vec3::new(s, 1.0, t),
                                3 => Vec3::new(s, -1.0, -t),
                                4 => Vec3::new(s, -t, 1.0),
                                _ => Vec3::new(-s, -t, -1.0),
                            };
                            sum += sky_color(sky, sun_dir, filmic, panorama, d.normalize_or_zero());
                        }
                        out.push(sum * 0.25);
                        continue;
                    }
                    // GGX importance samples around n (view = normal).
                    let up = if n.y.abs() < 0.999 { Vec3::Y } else { Vec3::X };
                    let tx = up.cross(n).normalize_or_zero();
                    let ty = n.cross(tx);
                    let mut sum = Vec3::ZERO;
                    let mut w = 0.0;
                    for i in 0..SAMPLES {
                        let (u1, u2) = (i as f32 / SAMPLES as f32, radical_inverse(i));
                        let phi = std::f32::consts::TAU * u1;
                        let cos_t = ((1.0 - u2) / (1.0 + (a * a - 1.0) * u2)).max(0.0).sqrt();
                        let sin_t = (1.0 - cos_t * cos_t).max(0.0).sqrt();
                        let h = tx * (sin_t * phi.cos()) + ty * (sin_t * phi.sin()) + n * cos_t;
                        let l = h * (2.0 * n.dot(h)) - n;
                        let nl = n.dot(l);
                        if nl > 0.0 {
                            sum += sky_color(sky, sun_dir, filmic, panorama, l) * nl;
                            w += nl;
                        }
                    }
                    out.push(if w > 0.0 { sum * (1.0 / w) } else { sky_color(sky, sun_dir, filmic, panorama, n) });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sky() -> SkyDesc {
        SkyDesc { kind: SkyKind::Gradient { top: Vec3::new(0.2, 0.4, 0.9), horizon: Vec3::new(0.8, 0.8, 0.8), ground: Vec3::new(0.2, 0.15, 0.1) }, energy: 1.0, sun_color: Vec3::ONE, sun_degrees: 1.0, ambient: None }
    }

    #[test]
    fn the_cube_has_every_level_and_rough_levels_are_smooth() {
        let mut out = Vec::new();
        make_cube(&sky(), Vec3::new(0.0, 0.7, 0.7).normalize_or_zero(), true, None, &mut out);
        assert_eq!(out.len(), texel_count());
        // +Y face is bluer than -Y (sky above, ground below).
        let up = out[2 * SIZE * SIZE + SIZE * SIZE / 2];
        let down = out[3 * SIZE * SIZE + SIZE * SIZE / 2];
        assert!(up.z > down.z && up.z > up.x, "{up:?} {down:?}");
        // The last level (1 texel per face) is near the average: no face is
        // many times brighter than another.
        let base = out.len() - 6;
        let lum: Vec<f32> = out[base..].iter().map(|c| c.x + c.y + c.z).collect();
        let (lo, hi) = lum.iter().fold((f32::MAX, 0.0f32), |(a, b), &x| (a.min(x), b.max(x)));
        assert!(hi < lo * 30.0 && lo > 0.0, "{lum:?}");
        assert!(out.iter().all(|c| c.x.is_finite() && c.y.is_finite() && c.z.is_finite()));
    }

    #[test]
    fn face_directions_point_out_of_their_face() {
        let axes = [Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, Vec3::Z, -Vec3::Z];
        for (f, a) in axes.iter().enumerate() {
            assert!(face_dir(f, 16, 16, 32).dot(*a) > 0.99);
        }
    }
}
