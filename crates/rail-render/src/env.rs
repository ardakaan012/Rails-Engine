//! Light, shadows and sky of a frame: what every backend draws the same.

use crate::draw2d::TextureHandle;
use rail_math::{Mat4, Vec3, Vec4};

/// The sun (directional light) and the ambient light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lighting {
    /// Unit direction from surfaces towards the light.
    pub dir: Vec3,
    pub color: Vec3,
    pub ambient: Vec3,
}

impl Lighting {
    /// The default light (no sun in the scene).
    pub const DEFAULT: Lighting = Lighting { dir: Vec3::new(0.423_999_15, 0.847_998_3, 0.317_999_36), color: Vec3::new(0.85, 0.85, 0.85), ambient: Vec3::new(0.25, 0.25, 0.25) };
}

impl Default for Lighting {
    fn default() -> Self {
        Lighting::DEFAULT
    }
}

/// How the frame looks after lighting: a scene's WorldEnvironment sets it.
/// The default is the classic look (everything off), so older scenes look
/// as they did; new scenes get [`Look::MODERN`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// Filmic light: colors are taken as sRGB and lit in linear space,
    /// highlights are physically based (GGX), bright parts roll off with
    /// ACES tone mapping and the image is sRGB again.
    pub filmic: bool,
    /// Brightness before tone mapping (filmic only; 1 = as lit).
    pub exposure: f32,
    /// Ambient light from the sky's colors (up from the top, sideways from
    /// the horizon, down from the ground) instead of one flat color, at
    /// this strength (0 = the flat ambient).
    pub sky_ambient: f32,
    /// Shadow edges softened over this many shadow-map texels (GPU; 0 = the
    /// classic one-texel edge).
    pub shadow_softness: f32,
    /// Ambient occlusion: creases and contact spots get darker (GPU).
    /// Strength (0 = off) and radius in meters.
    pub ssao: f32,
    pub ssao_radius: f32,
    /// Bright parts glow (GPU). Strength (0 = off) and the brightness where
    /// glowing starts (1 = white; emission and the sun's disk go beyond).
    pub bloom: f32,
    pub bloom_threshold: f32,
    /// Smooth jagged edges (FXAA, GPU).
    pub fxaa: bool,
}

impl Look {
    /// Everything off: how frames looked before.
    pub const CLASSIC: Look = Look { filmic: false, exposure: 1.0, sky_ambient: 0.0, shadow_softness: 0.0, ssao: 0.0, ssao_radius: 0.5, bloom: 0.0, bloom_threshold: 1.0, fxaa: false };
    /// What new scenes get.
    pub const MODERN: Look = Look { filmic: true, exposure: 1.0, sky_ambient: 1.0, shadow_softness: 1.5, ssao: 0.8, ssao_radius: 0.5, bloom: 0.3, bloom_threshold: 1.0, fxaa: true };

    /// Values a hand-written file may get wrong, put in range.
    pub fn sanitized(mut self) -> Look {
        let fin = |v: f32, d: f32| if v.is_finite() { v } else { d };
        self.exposure = fin(self.exposure, 1.0).clamp(0.01, 16.0);
        self.sky_ambient = fin(self.sky_ambient, 0.0).clamp(0.0, 4.0);
        self.shadow_softness = fin(self.shadow_softness, 0.0).clamp(0.0, 8.0);
        self.ssao = fin(self.ssao, 0.0).clamp(0.0, 2.0);
        self.ssao_radius = fin(self.ssao_radius, 0.5).clamp(0.05, 5.0);
        self.bloom = fin(self.bloom, 0.0).clamp(0.0, 2.0);
        self.bloom_threshold = fin(self.bloom_threshold, 1.0).clamp(0.0, 16.0);
        self
    }
}

impl Default for Look {
    fn default() -> Self {
        Look::CLASSIC
    }
}

/// sRGB (0..1) to linear light.
#[inline]
pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Linear light to sRGB (0..1).
#[inline]
pub fn linear_to_srgb(c: f32) -> f32 {
    let c = c.max(0.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// ACES filmic tone curve (Narkowicz's fit): linear HDR in, 0..1 out.
#[inline]
pub fn aces(x: f32) -> f32 {
    let x = x.max(0.0);
    ((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14)).clamp(0.0, 1.0)
}

/// The sky's ambient colors for `Look::sky_ambient`: (up, horizon, down).
pub fn sky_ambient_colors(sky: &SkyKind) -> Option<(Vec3, Vec3, Vec3)> {
    match *sky {
        SkyKind::Gradient { top, horizon, ground } => Some((top.lerp(horizon, 0.35), horizon, ground.lerp(horizon, 0.25))),
        SkyKind::Panorama(_) => None,
    }
}

/// A panorama's ambient colors (up, horizon, down): the average of its top
/// quarter, its middle half and its bottom quarter (sampled sparsely).
pub fn panorama_ambient(img: &crate::Image) -> (Vec3, Vec3, Vec3) {
    let (w, h) = (img.w.max(1), img.h.max(1));
    let mut sums = [Vec3::ZERO; 3];
    let mut counts = [0u32; 3];
    let step_x = (w / 64).max(1);
    let step_y = (h / 32).max(1);
    let mut y = step_y / 2;
    while y < h {
        let band = if y < h / 4 { 0 } else if y < h * 3 / 4 { 1 } else { 2 };
        let mut x = step_x / 2;
        while x < w {
            let p = img.get(x, y);
            sums[band] += Vec3::new(((p >> 16) & 255) as f32, ((p >> 8) & 255) as f32, (p & 255) as f32) * (1.0 / 255.0);
            counts[band] += 1;
            x += step_x;
        }
        y += step_y;
    }
    let avg = |i: usize| if counts[i] == 0 { Vec3::splat(0.5) } else { sums[i] * (1.0 / counts[i] as f32) };
    (avg(0), avg(1), avg(2))
}

/// How the sun's shadows are drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowSettings {
    /// Shadow map size in texels (square).
    pub size: usize,
    /// Shadows up to this far from the camera (meters).
    pub distance: f32,
}

impl Default for ShadowSettings {
    fn default() -> Self {
        ShadowSettings { size: 1024, distance: 40.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SkyKind {
    Gradient { top: Vec3, horizon: Vec3, ground: Vec3 },
    /// An equirectangular image (2:1) in the program's texture store.
    Panorama(TextureHandle),
}

/// The sky, drawn where no geometry is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkyDesc {
    pub kind: SkyKind,
    pub energy: f32,
    /// The sun's disk (in the light's direction): color and radius in
    /// degrees (0: none).
    pub sun_color: Vec3,
    pub sun_degrees: f32,
    /// Ambient colors from this sky (up, horizon, down) for
    /// `Look::sky_ambient`: from the gradient, or averaged from a panorama
    /// by whoever loads it (None: the flat ambient).
    pub ambient: Option<(Vec3, Vec3, Vec3)>,
}

/// Where the sun's shadow map lies: an orthographic box around the part of
/// the camera's view within `distance`. Its size does not change when the
/// camera turns (a sphere fit) and it moves in whole texels, so shadow
/// edges do not shimmer. Shared by all backends so they cast the same
/// shadows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ShadowFit {
    pub center: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    /// The direction the light travels.
    pub fwd: Vec3,
    pub radius: f32,
    /// Depth 0 is at `start` along `fwd`; depth 1 at `start + range`.
    pub start: f32,
    pub range: f32,
    /// Depth bias (depth units).
    pub bias: f32,
    pub size: usize,
}

impl ShadowFit {
    /// None when the light has no direction.
    pub fn new(view: &Mat4, proj: &Mat4, to_light: Vec3, s: &ShadowSettings) -> Option<ShadowFit> {
        let size = s.size.clamp(64, 4096);
        let fwd = (-to_light).normalize_or_zero();
        if fwd == Vec3::ZERO {
            return None;
        }
        let inv = view.inverse();
        let eye = inv.transform_point(Vec3::ZERO);
        let look = inv.transform_vector(Vec3::new(0.0, 0.0, -1.0)).normalize_or_zero();
        let (tx, ty) = (1.0 / proj.at(0, 0).abs().max(1e-6), 1.0 / proj.at(1, 1).abs().max(1e-6));
        let d = s.distance.max(1.0);
        let r = ((d * tx).powi(2) + (d * ty).powi(2) + (d * 0.5).powi(2)).sqrt();
        let center = eye + look * (d * 0.5);
        let up_ref = if fwd.y.abs() > 0.99 { Vec3::new(0.0, 0.0, 1.0) } else { Vec3::Y };
        let right = fwd.cross(up_ref).normalize_or_zero();
        let up = right.cross(fwd);
        let texel = 2.0 * r / size as f32;
        let snap = |v: f32| (v / texel).round() * texel;
        let c = right * snap(center.dot(right)) + up * snap(center.dot(up)) + fwd * center.dot(fwd);
        // Casters up to 2r + 20 m before the view (towards the light) count.
        let back = 2.0 * r + 20.0;
        let range = 2.0 * r + back;
        Some(ShadowFit { center: c, right, up, fwd, radius: r, start: c.dot(fwd) - r - back, range, bias: (texel * 1.5 + 0.03) / range, size })
    }

    /// World → (x, y in -1..1 with y up, depth 0..1): the light's
    /// "view-projection" matrix (GPU shadow pass and lookups).
    pub fn matrix(&self) -> Mat4 {
        let r = self.radius;
        let rows = [
            Vec4::new(self.right.x / r, self.right.y / r, self.right.z / r, -self.center.dot(self.right) / r),
            Vec4::new(self.up.x / r, self.up.y / r, self.up.z / r, -self.center.dot(self.up) / r),
            Vec4::new(self.fwd.x / self.range, self.fwd.y / self.range, self.fwd.z / self.range, -self.start / self.range),
            Vec4::new(0.0, 0.0, 0.0, 1.0),
        ];
        Mat4::from_cols(
            Vec4::new(rows[0].x, rows[1].x, rows[2].x, rows[3].x),
            Vec4::new(rows[0].y, rows[1].y, rows[2].y, rows[3].y),
            Vec4::new(rows[0].z, rows[1].z, rows[2].z, rows[3].z),
            Vec4::new(rows[0].w, rows[1].w, rows[2].w, rows[3].w),
        )
    }

    /// World point → shadow map texels (x right, y down) and depth.
    #[inline]
    pub fn project(&self, p: Vec3) -> Vec3 {
        let q = p - self.center;
        let s = self.size as f32;
        Vec3::new((q.dot(self.right) / self.radius * 0.5 + 0.5) * s, (0.5 - q.dot(self.up) / self.radius * 0.5) * s, (p.dot(self.fwd) - self.start) / self.range)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_matrix_agrees_with_project() {
        let view = Mat4::look_at_rh(Vec3::new(3.0, 4.0, 9.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh(1.1, 1.6, 0.1, 100.0);
        let f = ShadowFit::new(&view, &proj, Vec3::new(0.3, 1.0, -0.2), &ShadowSettings { size: 512, distance: 25.0 }).unwrap();
        let m = f.matrix();
        for p in [Vec3::ZERO, Vec3::new(5.0, 1.0, -3.0), Vec3::new(-7.0, 0.0, 4.0)] {
            let a = f.project(p);
            let b = m.mul_vec4(p.extend(1.0));
            let s = f.size as f32;
            assert!((a.x - (b.x * 0.5 + 0.5) * s).abs() < 1e-2 && (a.y - (0.5 - b.y * 0.5) * s).abs() < 1e-2 && (a.z - b.z).abs() < 1e-5, "{a:?} {b:?}");
            assert!((0.0..=1.0).contains(&a.z));
        }
        assert!(ShadowFit::new(&view, &proj, Vec3::ZERO, &ShadowSettings::default()).is_none());
    }
}
