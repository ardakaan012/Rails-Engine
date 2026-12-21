//! The sky: drawn where no geometry is (depth still at the far plane).
//! A gradient (top, horizon, ground) with a sun disk, or a panorama image
//! (equirectangular, 2:1) wrapped around the world.

use crate::framebuffer::Band;
use rail_math::{Mat4, Vec3};
use rail_render::TextureStore;

pub use rail_render::SkyKind;

/// The sky of one frame, with the camera's directions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkyDraw {
    pub kind: SkyKind,
    /// Brightness multiplier.
    pub energy: f32,
    /// Towards the sun (unit), its color and the cosine of its radius
    /// (sun_cos ≥ 1: no disk).
    pub sun_dir: Vec3,
    pub sun_color: Vec3,
    pub sun_cos: f32,
    // Camera: view direction of the screen's middle, and the directions
    // added at the right and top edges.
    fwd: Vec3,
    right: Vec3,
    up: Vec3,
}

impl SkyDraw {
    /// A sky for a camera (view and projection matrices).
    pub fn new(kind: SkyKind, energy: f32, view: &Mat4, proj: &Mat4, sun_dir: Vec3, sun_color: Vec3, sun_degrees: f32) -> SkyDraw {
        let inv = view.inverse();
        let (tx, ty) = (1.0 / proj.at(0, 0).abs().max(1e-6), 1.0 / proj.at(1, 1).abs().max(1e-6));
        SkyDraw {
            kind,
            energy,
            sun_dir: sun_dir.normalize_or_zero(),
            sun_color,
            sun_cos: if sun_degrees > 0.0 { sun_degrees.to_radians().cos() } else { 2.0 },
            fwd: inv.transform_vector(Vec3::new(0.0, 0.0, -1.0)).normalize_or_zero(),
            right: inv.transform_vector(Vec3::X).normalize_or_zero() * tx,
            up: inv.transform_vector(Vec3::Y).normalize_or_zero() * ty,
        }
    }

    /// The direction (unit) through screen point (x, y) of a w×h image.
    #[inline]
    pub fn dir(&self, x: f32, y: f32, w: f32, h: f32) -> Vec3 {
        let nx = x / w * 2.0 - 1.0;
        let ny = 1.0 - y / h * 2.0;
        (self.fwd + self.right * nx + self.up * ny).normalize_or_zero()
    }

    /// The sky's color (0..1+) in direction `d`.
    #[inline]
    pub fn color(&self, d: Vec3, textures: Option<&TextureStore>) -> Vec3 {
        let base = match self.kind {
            SkyKind::Gradient { top, horizon, ground } => {
                if d.y >= 0.0 {
                    horizon.lerp(top, d.y.sqrt())
                } else {
                    horizon.lerp(ground, (-d.y * 6.0).min(1.0))
                }
            }
            SkyKind::Panorama(t) => match textures.and_then(|s| s.get(t)).filter(|i| i.w > 0 && i.h > 0) {
                Some(img) => {
                    let u = d.x.atan2(-d.z) / std::f32::consts::TAU + 0.5;
                    let v = d.y.clamp(-1.0, 1.0).acos() / std::f32::consts::PI;
                    let x = ((u * img.w as f32) as u32).min(img.w - 1);
                    let y = ((v * img.h as f32) as u32).min(img.h - 1);
                    let p = img.px[(y * img.w + x) as usize];
                    Vec3::new(((p >> 16) & 255) as f32, ((p >> 8) & 255) as f32, (p & 255) as f32) * (1.0 / 255.0)
                }
                None => Vec3::splat(0.5),
            },
        };
        let mut c = base * self.energy;
        if self.sun_cos < 1.0 {
            let k = d.dot(self.sun_dir);
            if k > self.sun_cos {
                c = self.sun_color;
            } else {
                // A soft glow around the disk.
                let glow = ((k - self.sun_cos + 0.03) / 0.03).clamp(0.0, 1.0);
                c += self.sun_color * (glow * glow * 0.5);
            }
        }
        c
    }
}

#[inline]
fn byte(v: f32) -> u32 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32
}

/// How far the sky's height fog reaches (meters; as the GPU's).
pub const FOG_SKY_FAR: f32 = 1500.0;

/// Paint the sky into a band's empty pixels; height fog over it (its
/// amount looked up by how far up a pixel looks: 65 steps per band).
pub fn fill(sky: &SkyDraw, band: &mut Band, w: usize, h: usize, textures: Option<&TextureStore>, fog: &rail_render::HeightFog, eye: Vec3) {
    let (fw, fh) = (w as f32, h as f32);
    let stride = band.w;
    let mut amount = [0.0f32; 65];
    if fog.is_on() {
        for (i, a) in amount.iter_mut().enumerate() {
            let dy = i as f32 / 32.0 - 1.0;
            let d = Vec3::new((1.0 - dy * dy).max(0.0).sqrt(), dy, 0.0);
            *a = fog.sky_amount(eye, d, FOG_SKY_FAR);
        }
    }
    for y in band.y0..band.y1 {
        let off = (y - band.y0) * stride;
        for x in 0..stride.min(w) {
            if band.depth[off + x] < 1.0 {
                continue;
            }
            let d = sky.dir(x as f32 + 0.5, y as f32 + 0.5, fw, fh);
            let mut c = sky.color(d, textures);
            if fog.is_on() {
                let k = ((d.y + 1.0) * 32.0).clamp(0.0, 64.0);
                let i = (k as usize).min(63);
                let f = amount[i] + (amount[i + 1] - amount[i]) * (k - i as f32);
                c = c.lerp(fog.color_toward(d, sky.sun_dir, sky.sun_color), f);
            }
            band.color[off + x] = (byte(c.x) << 16) | (byte(c.y) << 8) | byte(c.z);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directions_and_colors() {
        let view = Mat4::look_at_rh(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0), Vec3::Y);
        let proj = Mat4::perspective_rh(1.2, 2.0, 0.1, 100.0);
        let top = Vec3::new(0.1, 0.3, 0.8);
        let horizon = Vec3::new(0.7, 0.8, 0.9);
        let ground = Vec3::new(0.2, 0.2, 0.2);
        let s = SkyDraw::new(SkyKind::Gradient { top, horizon, ground }, 1.0, &view, &proj, Vec3::new(0.0, 0.0, -1.0), Vec3::ONE, 3.0);
        // The middle of the screen looks ahead: at the horizon, into the sun.
        let mid = s.dir(100.0, 50.0, 200.0, 100.0);
        assert!((mid - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-5);
        assert_eq!(s.color(mid, None), Vec3::ONE, "the sun disk");
        assert!(s.dir(100.0, 0.0, 200.0, 100.0).y > 0.5, "the top edge looks up (fov 1.2)");
        let up = s.color(Vec3::Y, None);
        assert!((up - top).length() < 1e-5);
        let down = s.color(-Vec3::Y, None);
        assert!((down - ground).length() < 1e-5);
        let side = s.color(Vec3::X, None);
        assert!((side - horizon).length() < 1e-5, "{side:?}");
    }
}
