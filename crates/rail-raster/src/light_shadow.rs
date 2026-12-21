//! Shadows of omni and spot lights in the software renderer: a cube of
//! depth maps around the light (six faces for an omni light, only the
//! faces its cone reaches for a spot). Each face stores, per texel, how far
//! in front of the light (along the face's direction) the nearest surface
//! is.

use rail_math::Vec3;
use rail_render::LocalLight;

/// Lights with software shadows at most (the nearest to the camera).
pub const MAX_LIGHT_SHADOWS: usize = 2;
/// Texels per face side: omni lights (6 faces) and spots (usually 1).
pub const OMNI_FACE: usize = 256;
pub const SPOT_FACE: usize = 512;
/// Nothing nearer to the light than this casts a shadow (m).
const NEAR: f32 = 0.05;

/// (forward, right, up) of the six faces: +X −X +Y −Y +Z −Z.
const FACES: [(Vec3, Vec3, Vec3); 6] = [
    (Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 0.0, -1.0), Vec3::new(0.0, 1.0, 0.0)),
    (Vec3::new(-1.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 1.0), Vec3::new(0.0, 1.0, 0.0)),
    (Vec3::new(0.0, 1.0, 0.0), Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 0.0, -1.0)),
    (Vec3::new(0.0, -1.0, 0.0), Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 1.0)),
    (Vec3::new(0.0, 0.0, 1.0), Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0)),
    (Vec3::new(0.0, 0.0, -1.0), Vec3::new(-1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0)),
];

/// The depth cube of one light.
#[derive(Clone, Debug, Default)]
pub struct CubeShadow {
    pub active: bool,
    /// Where the light was when the cube was drawn.
    pub pos: Vec3,
    pub range: f32,
    pub size: usize,
    /// Faces drawn (bit per face); the others count as lit.
    pub faces: u8,
    /// Distance in front of the light per texel, row by row, per face.
    pub depth: [Vec<f32>; 6],
}

impl CubeShadow {
    /// Start a new cube for `l` (clears the faces it needs).
    pub fn setup(&mut self, l: &LocalLight) {
        self.active = true;
        self.pos = l.pos;
        self.range = l.range;
        self.size = if l.is_spot() { SPOT_FACE } else { OMNI_FACE };
        self.faces = 0;
        // A face's frustum reaches 54.8° from its middle (to the corners).
        let reach = if l.is_spot() { l.cos_outer.clamp(-1.0, 1.0).acos() + 0.957 } else { 10.0 };
        for (k, (f, _, _)) in FACES.iter().enumerate() {
            let on = reach >= std::f32::consts::PI || f.dot(l.dir).clamp(-1.0, 1.0).acos() <= reach;
            let d = &mut self.depth[k];
            d.clear();
            if on {
                self.faces |= 1 << k;
                d.resize(self.size * self.size, f32::MAX);
            }
        }
    }

    /// Could a sphere (world) cast a shadow into the cube?
    pub fn touches(&self, c: Vec3, r: f32) -> bool {
        self.active && (c - self.pos).length() < self.range + r
    }

    /// Point `q` (relative to the light) on face `k`: (x, y texels, 1/distance).
    #[inline]
    fn on_face(&self, k: usize, q: Vec3) -> Vec3 {
        let (f, r, u) = FACES[k];
        let z = q.dot(f);
        let iz = 1.0 / z;
        let s = self.size as f32;
        Vec3::new((q.dot(r) * iz * 0.5 + 0.5) * s, (0.5 - q.dot(u) * iz * 0.5) * s, iz)
    }

    /// Draw a triangle (world) into the faces it covers.
    pub fn raster(&mut self, a: Vec3, b: Vec3, c: Vec3) {
        let q = [a - self.pos, b - self.pos, c - self.pos];
        for k in 0..6 {
            if self.faces & (1 << k) == 0 {
                continue;
            }
            let (f, r, u) = FACES[k];
            let z = q.map(|p| p.dot(f));
            if z.iter().all(|&z| z < NEAR) {
                continue;
            }
            // Wholly beside the face's frustum: skip.
            let side = |d: Vec3, sgn: f32| q.iter().zip(z).all(|(p, z)| p.dot(d) * sgn > z);
            if side(r, 1.0) || side(r, -1.0) || side(u, 1.0) || side(u, -1.0) {
                continue;
            }
            // Clip against the near plane (a triangle gives up to 4 corners).
            let mut poly = [Vec3::ZERO; 4];
            let mut n = 0;
            for i in 0..3 {
                let (p0, p1, z0, z1) = (q[i], q[(i + 1) % 3], z[i], z[(i + 1) % 3]);
                if z0 >= NEAR {
                    poly[n] = p0;
                    n += 1;
                }
                if (z0 >= NEAR) != (z1 >= NEAR) {
                    poly[n] = p0 + (p1 - p0) * ((NEAR - z0) / (z1 - z0));
                    n += 1;
                }
            }
            let mut s = [Vec3::ZERO; 4];
            for i in 0..n {
                s[i] = self.on_face(k, poly[i]);
            }
            for i in 1..n.saturating_sub(1) {
                self.fill(k, s[0], s[i], s[i + 1]);
            }
        }
    }

    /// Fill a face-space triangle (z = 1/distance, linear on the face).
    fn fill(&mut self, k: usize, a: Vec3, b: Vec3, c: Vec3) {
        let n = self.size;
        let sz = n as f32;
        let min_x = a.x.min(b.x).min(c.x).floor().max(0.0);
        let max_x = a.x.max(b.x).max(c.x).ceil().min(sz - 1.0);
        let min_y = a.y.min(b.y).min(c.y).floor().max(0.0);
        let max_y = a.y.max(b.y).max(c.y).ceil().min(sz - 1.0);
        if min_x > max_x || min_y > max_y {
            return;
        }
        let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
        if area.abs() < 1e-9 {
            return;
        }
        let inv = 1.0 / area;
        // Slope bias: a surface seen edge-on from the light is written a bit
        // further away, so it does not shadow itself in stripes.
        let dzdx = ((b.z - a.z) * (c.y - a.y) - (c.z - a.z) * (b.y - a.y)) * inv;
        let dzdy = ((c.z - a.z) * (b.x - a.x) - (b.z - a.z) * (c.x - a.x)) * inv;
        let mid = 3.0 / (a.z + b.z + c.z).max(1e-6);
        let slope = (dzdx.abs().max(dzdy.abs()) * mid * mid * 1.5).min(0.3);
        let face = &mut self.depth[k];
        for y in min_y as usize..=max_y as usize {
            let py = y as f32 + 0.5;
            let row = &mut face[y * n..y * n + n];
            for (x, slot) in row.iter_mut().enumerate().take(max_x as usize + 1).skip(min_x as usize) {
                let px = x as f32 + 0.5;
                let w0 = ((b.x - px) * (c.y - py) - (b.y - py) * (c.x - px)) * inv;
                let w1 = ((c.x - px) * (a.y - py) - (c.y - py) * (a.x - px)) * inv;
                let w2 = 1.0 - w0 - w1;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let iz = w0 * a.z + w1 * b.z + w2 * c.z;
                if iz <= 0.0 {
                    continue;
                }
                let d = 1.0 / iz + slope;
                if d < *slot {
                    *slot = d;
                }
            }
        }
    }

    /// How lit point `q` (relative to the light where the cube was drawn)
    /// is: 1 = fully, 0 = in shadow. 2×2 texels, blended.
    #[inline]
    pub fn light(&self, q: Vec3) -> f32 {
        let (ax, ay, az) = (q.x.abs(), q.y.abs(), q.z.abs());
        let k = if ax >= ay && ax >= az {
            if q.x > 0.0 { 0 } else { 1 }
        } else if ay >= az {
            if q.y > 0.0 { 2 } else { 3 }
        } else if q.z > 0.0 {
            4
        } else {
            5
        };
        if self.faces & (1 << k) == 0 {
            return 1.0;
        }
        let p = self.on_face(k, q);
        let dist = 1.0 / p.z;
        let n = self.size;
        let bias = 0.03 + dist * (3.0 / n as f32);
        let z = dist - bias;
        let (fx, fy) = (p.x - 0.5, p.y - 0.5);
        let (x0, y0) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - x0, fy - y0);
        let face = &self.depth[k];
        let top = (n - 1) as f32;
        let at = |xi: f32, yi: f32| -> f32 {
            let (xi, yi) = (xi.clamp(0.0, top) as usize, yi.clamp(0.0, top) as usize);
            if z <= face[yi * n + xi] {
                1.0
            } else {
                0.0
            }
        };
        let t = at(x0, y0) * (1.0 - tx) + at(x0 + 1.0, y0) * tx;
        let b = at(x0, y0 + 1.0) * (1.0 - tx) + at(x0 + 1.0, y0 + 1.0) * tx;
        t * (1.0 - ty) + b * ty
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roof(m: &mut CubeShadow) {
        // A 2×2 m roof 1 m under the light at y = 3.
        let p = |x: f32, z: f32| Vec3::new(x, 2.0, z);
        m.raster(p(-1.0, -1.0), p(1.0, -1.0), p(1.0, 1.0));
        m.raster(p(-1.0, -1.0), p(1.0, 1.0), p(-1.0, 1.0));
    }

    #[test]
    fn an_omni_light_casts_shadows_every_way() {
        let l = LocalLight::omni(Vec3::new(0.0, 3.0, 0.0), Vec3::ONE, 20.0);
        let mut m = CubeShadow::default();
        m.setup(&l);
        assert_eq!(m.faces, 0b11_1111);
        roof(&mut m);
        // And a wall 2 m to the +x side.
        let w = |y: f32, z: f32| Vec3::new(2.0, y, z);
        m.raster(w(0.0, -1.0), w(6.0, -1.0), w(6.0, 1.0));
        m.raster(w(0.0, -1.0), w(6.0, 1.0), w(0.0, 1.0));
        let lit = |p: Vec3| m.light(p - m.pos);
        assert_eq!(lit(Vec3::ZERO), 0.0, "under the roof");
        assert_eq!(lit(Vec3::new(0.0, 2.0, 0.0)), 1.0, "the roof itself");
        assert_eq!(lit(Vec3::new(0.0, 0.0, 6.0)), 1.0, "beside the roof");
        assert_eq!(lit(Vec3::new(6.0, 3.0, 0.0)), 0.0, "behind the wall");
        assert_eq!(lit(Vec3::new(-6.0, 3.0, 0.0)), 1.0, "the other way");
        assert_eq!(lit(Vec3::new(0.0, 6.0, 0.0)), 1.0, "above the light");
    }

    #[test]
    fn a_spot_draws_only_the_faces_its_cone_reaches() {
        let l = LocalLight::spot(Vec3::new(0.0, 3.0, 0.0), -Vec3::Y, Vec3::ONE, 20.0, 30.0);
        let mut m = CubeShadow::default();
        m.setup(&l);
        assert_eq!(m.faces, 1 << 3, "only the face looking down");
        assert_eq!(m.size, SPOT_FACE);
        roof(&mut m);
        assert_eq!(m.light(Vec3::ZERO - m.pos), 0.0);
        assert_eq!(m.light(Vec3::new(4.0, 0.0, 0.0) - m.pos), 1.0);
        // A slope seen from the light does not shade itself.
        m.setup(&l);
        let r = |x: f32, z: f32| Vec3::new(x, 0.5 * x, z);
        m.raster(r(0.2, -1.0), r(1.3, -1.0), r(1.3, 1.0));
        m.raster(r(0.2, -1.0), r(1.3, 1.0), r(0.2, 1.0));
        for i in 0..10 {
            let x = 0.3 + i as f32 * 0.1;
            assert_eq!(m.light(Vec3::new(x, 0.5 * x, 0.3) - m.pos), 1.0, "{x}");
        }
    }
}
