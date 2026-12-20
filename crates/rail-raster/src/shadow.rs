//! Shadows of the directional light: a depth map rendered from the light
//! (orthographic, fitted around the part of the camera's view that is
//! within `distance`), sampled per pixel with a 2×2 filter.
//!
//! The fit is a sphere, so it does not change size when the camera turns,
//! and its center moves in whole texels: shadow edges do not shimmer.

use rail_math::{Mat4, Vec3};

pub use rail_render::{ShadowFit, ShadowSettings};

/// Slope-scaled depth bias: texels of depth change per texel of the map
/// (the GPU backend uses the same in its shadow pipeline).
pub const SLOPE_SCALE: f32 = 2.0;
const MAX_SLOPE_BIAS: f32 = 0.02;

/// The depth map of one frame.
#[derive(Clone, Debug, Default)]
pub struct ShadowMap {
    pub active: bool,
    pub size: usize,
    /// Depth (0 near the light .. 1) per texel, row by row.
    pub depth: Vec<f32>,
    pub fit: ShadowFit,
    /// Depth bias (depth units).
    pub bias: f32,
}

impl ShadowMap {
    /// Fit the map for a camera (view, projection) and a light shining
    /// towards `-to_light`. Clears the depth.
    pub fn setup(&mut self, view: &Mat4, proj: &Mat4, to_light: Vec3, s: &ShadowSettings) {
        let Some(fit) = ShadowFit::new(view, proj, to_light, s) else {
            self.active = false;
            return;
        };
        self.fit = fit;
        self.size = fit.size;
        self.bias = fit.bias;
        self.depth.clear();
        self.depth.resize(fit.size * fit.size, 1.0);
        self.active = true;
    }

    /// A world point in map space: (x texels, y texels, depth 0..1).
    #[inline]
    pub fn project(&self, p: Vec3) -> Vec3 {
        self.fit.project(p)
    }

    /// Could a sphere (world) cast a shadow into the map?
    pub fn touches(&self, c: Vec3, r: f32) -> bool {
        let f = &self.fit;
        let q = c - f.center;
        q.dot(f.right).abs() <= f.radius + r && q.dot(f.up).abs() <= f.radius + r && c.dot(f.fwd) + r >= f.start
    }

    /// Draw a triangle (map space) into the depth map (both sides).
    pub fn raster(&mut self, a: Vec3, b: Vec3, c: Vec3) {
        let s = self.size as f32;
        let min_x = a.x.min(b.x).min(c.x).floor().max(0.0);
        let max_x = a.x.max(b.x).max(c.x).ceil().min(s - 1.0);
        let min_y = a.y.min(b.y).min(c.y).floor().max(0.0);
        let max_y = a.y.max(b.y).max(c.y).ceil().min(s - 1.0);
        if min_x > max_x || min_y > max_y {
            return;
        }
        let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
        if area.abs() < 1e-9 {
            return;
        }
        let inv = 1.0 / area;
        // Slope-scaled bias (as GPUs do): a surface steep to the light is
        // written a little further away, so it does not shadow itself in
        // stripes ("acne").
        let dzdx = ((b.z - a.z) * (c.y - a.y) - (c.z - a.z) * (b.y - a.y)) * inv;
        let dzdy = ((c.z - a.z) * (b.x - a.x) - (b.z - a.z) * (c.x - a.x)) * inv;
        let slope = (dzdx.abs().max(dzdy.abs()) * SLOPE_SCALE).min(MAX_SLOPE_BIAS);
        let n = self.size;
        for y in min_y as usize..=max_y as usize {
            let py = y as f32 + 0.5;
            let row = &mut self.depth[y * n..y * n + n];
            for (x, slot) in row.iter_mut().enumerate().take(max_x as usize + 1).skip(min_x as usize) {
                let px = x as f32 + 0.5;
                let w0 = ((b.x - px) * (c.y - py) - (b.y - py) * (c.x - px)) * inv;
                let w1 = ((c.x - px) * (a.y - py) - (c.y - py) * (a.x - px)) * inv;
                let w2 = 1.0 - w0 - w1;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let z = (w0 * a.z + w1 * b.z + w2 * c.z + slope).max(0.0);
                if z < *slot {
                    *slot = z;
                }
            }
        }
    }

    /// How lit a point (map space) is: 1 = fully, 0 = in shadow. 2×2
    /// texels, blended by position (soft one-texel edges).
    #[inline]
    pub fn light(&self, x: f32, y: f32, z: f32) -> f32 {
        let n = self.size;
        let (fx, fy) = (x - 0.5, y - 0.5);
        let (x0, y0) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - x0, fy - y0);
        let z = z - self.bias;
        let at = |xi: f32, yi: f32| -> f32 {
            if xi < 0.0 || yi < 0.0 || xi >= n as f32 || yi >= n as f32 {
                return 1.0;
            }
            if z <= self.depth[yi as usize * n + xi as usize] {
                1.0
            } else {
                0.0
            }
        };
        let top = at(x0, y0) * (1.0 - tx) + at(x0 + 1.0, y0) * tx;
        let bottom = at(x0, y0 + 1.0) * (1.0 - tx) + at(x0 + 1.0, y0 + 1.0) * tx;
        top * (1.0 - ty) + bottom * ty
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_caster_shades_what_is_behind_it() {
        let view = Mat4::look_at_rh(Vec3::new(0.0, 5.0, 10.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh(1.0, 16.0 / 9.0, 0.1, 100.0);
        let mut m = ShadowMap::default();
        // Sun straight above.
        m.setup(&view, &proj, Vec3::Y, &ShadowSettings { size: 256, distance: 30.0 });
        assert!(m.active);
        // A 2×2 m roof at y = 3 over the origin.
        let p = |x: f32, y: f32, z: f32| m.project(Vec3::new(x, y, z));
        let (a, b, c, d) = (p(-1.0, 3.0, -1.0), p(1.0, 3.0, -1.0), p(1.0, 3.0, 1.0), p(-1.0, 3.0, 1.0));
        m.raster(a, b, c);
        m.raster(a, c, d);
        let lit = |m: &ShadowMap, x: f32, y: f32, z: f32| {
            let q = m.project(Vec3::new(x, y, z));
            m.light(q.x, q.y, q.z)
        };
        assert_eq!(lit(&m, 0.0, 0.0, 0.0), 0.0, "under the roof");
        assert_eq!(lit(&m, 3.0, 0.0, 0.0), 1.0, "beside it");
        assert_eq!(lit(&m, 0.0, 3.0, 0.0), 1.0, "the roof itself is not in its own shadow");
        assert_eq!(lit(&m, 0.0, 5.0, 0.0), 1.0, "above the roof");
        // The edge is soft: between the two.
        let edge = (0..40).map(|i| lit(&m, 0.9 + i as f32 * 0.005, 0.0, 0.0)).filter(|v| *v > 0.0 && *v < 1.0).count();
        assert!(edge > 0);
        // Outside the map: lit.
        assert_eq!(lit(&m, 500.0, 0.0, 0.0), 1.0);
        assert!(m.touches(Vec3::ZERO, 1.0) && !m.touches(Vec3::new(500.0, 0.0, 0.0), 1.0));
    }

    #[test]
    fn the_fit_moves_in_whole_texels() {
        let proj = Mat4::perspective_rh(1.0, 1.5, 0.1, 100.0);
        let s = ShadowSettings { size: 512, distance: 20.0 };
        let sun = Vec3::new(0.3, 1.0, 0.2).normalize();
        let mut a = ShadowMap::default();
        let mut b = ShadowMap::default();
        a.setup(&Mat4::look_at_rh(Vec3::new(0.0, 2.0, 0.0), Vec3::new(0.0, 2.0, -1.0), Vec3::Y), &proj, sun, &s);
        b.setup(&Mat4::look_at_rh(Vec3::new(0.0123, 2.0, 0.0), Vec3::new(0.0123, 2.0, -1.0), Vec3::Y), &proj, sun, &s);
        // The same world point lands on the same texel position (or a whole texel off).
        let p = Vec3::new(1.0, 0.0, -5.0);
        let (pa, pb) = (a.project(p), b.project(p));
        let dx = pa.x - pb.x;
        assert!((dx - dx.round()).abs() < 1e-2 && (pa.y - pb.y - (pa.y - pb.y).round()).abs() < 1e-2, "{pa:?} {pb:?}");
    }
}
