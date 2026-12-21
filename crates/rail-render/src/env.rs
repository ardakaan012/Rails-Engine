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
    /// Height fog (density 0 = off).
    pub fog: HeightFog,
    /// Color grading after tone mapping (neutral = off).
    pub grade: ColorGrade,
    /// Wind for materials that sway (`Material::wind`).
    pub wind: Wind,
}

/// The wind that sways grass, leaves and branches (materials with
/// `wind` > 0): which way it blows, how hard, how fast it gusts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wind {
    /// Where it blows toward, in degrees around Y (0 = toward -Z, 90 =
    /// toward -X).
    pub direction: f32,
    /// How far things lean (0 = no wind).
    pub strength: f32,
    /// How fast it sways.
    pub speed: f32,
}

impl Wind {
    pub const CALM: Wind = Wind { direction: 0.0, strength: 0.0, speed: 1.0 };

    /// The unit direction it blows toward (in XZ).
    pub fn dir(&self) -> Vec3 {
        let a = self.direction.to_radians();
        Vec3::new(-a.sin(), 0.0, -a.cos())
    }

    /// How far a point at `world` that is `height` × the material's wind
    /// above its origin moves at `time` (both renderers: the GPU's vertex
    /// shader does the same sums). Grows with the height squared: trunks
    /// and roots stay, tips sway.
    pub fn sway(&self, world: Vec3, height: f32, time: f32) -> Vec3 {
        if self.strength <= 0.0 || height <= 0.0 {
            return Vec3::ZERO;
        }
        let ph = world.x * 0.13 + world.z * 0.17;
        let t = time * self.speed;
        let s = (t + ph).sin() * 0.6 + (t * 2.3 + ph * 1.7).sin() * 0.25 + 0.35;
        let k = self.strength * s * height * height;
        let d = self.dir();
        Vec3::new(d.x * k, -0.25 * k.abs(), d.z * k)
    }

    pub fn sanitized(mut self) -> Wind {
        let fin = |v: f32, d: f32, lo: f32, hi: f32| if v.is_finite() { v.clamp(lo, hi) } else { d };
        self.direction = fin(self.direction, 0.0, -3600.0, 3600.0);
        self.strength = fin(self.strength, 0.0, 0.0, 4.0);
        self.speed = fin(self.speed, 1.0, 0.0, 20.0);
        self
    }
}

/// Color grading, after tone mapping (on the final sRGB colors): a color
/// lookup table, contrast, saturation, tints for the shadows, the middle
/// and the highlights, a dark vignette and film grain. The GPU does all of
/// it; the software renderer contrast, tints, saturation and vignette (no
/// table, no grain).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorGrade {
    /// A 3D color table as a strip image: N slices of N×N side by side
    /// (16 → 256×16): red across a slice, green down, blue from slice to
    /// slice. Identity: each texel's color is its own position.
    pub lut: Option<TextureHandle>,
    /// How much of the table's colors are used (0..1).
    pub lut_strength: f32,
    /// 1 = as is, 0 = grey, above 1 = more colorful.
    pub saturation: f32,
    /// 1 = as is; above 1 darker darks and brighter lights.
    pub contrast: f32,
    /// Tints (white = none): their hue is pushed into the dark, middle and
    /// bright parts, by `tint_strength`.
    pub shadows: Vec3,
    pub midtones: Vec3,
    pub highlights: Vec3,
    pub tint_strength: f32,
    /// Darker corners (0 = none).
    pub vignette: f32,
    /// Film grain (GPU; 0 = none).
    pub grain: f32,
}

impl ColorGrade {
    pub const NEUTRAL: ColorGrade = ColorGrade { lut: None, lut_strength: 1.0, saturation: 1.0, contrast: 1.0, shadows: Vec3::ONE, midtones: Vec3::ONE, highlights: Vec3::ONE, tint_strength: 0.5, vignette: 0.0, grain: 0.0 };

    pub fn is_neutral(&self) -> bool {
        *self == ColorGrade::NEUTRAL
    }

    pub fn sanitized(mut self) -> ColorGrade {
        let fin = |v: f32, d: f32, lo: f32, hi: f32| if v.is_finite() { v.clamp(lo, hi) } else { d };
        let col = |c: Vec3| Vec3::new(fin(c.x, 1.0, 0.0, 1.0), fin(c.y, 1.0, 0.0, 1.0), fin(c.z, 1.0, 0.0, 1.0));
        self.lut_strength = fin(self.lut_strength, 1.0, 0.0, 1.0);
        self.saturation = fin(self.saturation, 1.0, 0.0, 3.0);
        self.contrast = fin(self.contrast, 1.0, 0.2, 3.0);
        self.shadows = col(self.shadows);
        self.midtones = col(self.midtones);
        self.highlights = col(self.highlights);
        self.tint_strength = fin(self.tint_strength, 0.5, 0.0, 1.0);
        self.vignette = fin(self.vignette, 0.0, 0.0, 1.0);
        self.grain = fin(self.grain, 0.0, 0.0, 1.0);
        self
    }

    /// A tint as a multiplier: its hue at the brightness of white, partly
    /// (`tint_strength`).
    pub fn tint_factor(&self, c: Vec3) -> Vec3 {
        let l = (c.x * 0.2126 + c.y * 0.7152 + c.z * 0.0722).max(1e-3);
        Vec3::ONE.lerp(c * (1.0 / l), self.tint_strength)
    }

    /// The grade of one finished color (sRGB 0..1), without the table:
    /// contrast, saturation, tints (by brightness). The GPU does the same.
    pub fn apply(&self, c: Vec3) -> Vec3 {
        let c = (c - Vec3::splat(0.5)) * self.contrast + Vec3::splat(0.5);
        let l = c.x * 0.2126 + c.y * 0.7152 + c.z * 0.0722;
        let c = Vec3::splat(l).lerp(c, self.saturation);
        let l = l.clamp(0.0, 1.0);
        let (ws, wh) = ((1.0 - l) * (1.0 - l), l * l);
        let wm = (1.0 - ws - wh).max(0.0);
        let k = self.tint_factor(self.shadows) * ws + self.tint_factor(self.midtones) * wm + self.tint_factor(self.highlights) * wh;
        Vec3::new((c.x * k.x).clamp(0.0, 1.0), (c.y * k.y).clamp(0.0, 1.0), (c.z * k.z).clamp(0.0, 1.0))
    }

    /// Per channel (the software renderer's table): contrast and tints with
    /// the channel's own value as its brightness.
    pub fn apply_channel(&self, x: f32, channel: usize) -> f32 {
        let x = (x - 0.5) * self.contrast + 0.5;
        let l = x.clamp(0.0, 1.0);
        let (ws, wh) = ((1.0 - l) * (1.0 - l), l * l);
        let wm = (1.0 - ws - wh).max(0.0);
        let pick = |v: Vec3| [v.x, v.y, v.z][channel.min(2)];
        let k = pick(self.tint_factor(self.shadows)) * ws + pick(self.tint_factor(self.midtones)) * wm + pick(self.tint_factor(self.highlights)) * wh;
        (x * k).clamp(0.0, 1.0)
    }

    /// The vignette's darkening at a point of the picture (`u`, `v` in
    /// 0..1, `aspect` = width / height): 1 in the middle.
    pub fn vignette_at(&self, u: f32, v: f32, aspect: f32) -> f32 {
        vignette(self.vignette, u, v, aspect)
    }
}

/// A vignette of `strength` at (`u`, `v`) (0..1) of a picture `aspect`
/// wide per high: 1 in the middle, darker toward the corners.
pub fn vignette(strength: f32, u: f32, v: f32, aspect: f32) -> f32 {
    if strength <= 0.0 {
        return 1.0;
    }
    let aspect = aspect.max(1e-3);
    let (dx, dy) = ((u - 0.5) * aspect, v - 0.5);
    let r = (dx * dx + dy * dy).sqrt() / (0.25 * aspect * aspect + 0.25).sqrt();
    let t = ((r - 0.35) / 0.65).clamp(0.0, 1.0);
    1.0 - strength * t * t * (3.0 - 2.0 * t)
}

impl Default for ColorGrade {
    fn default() -> Self {
        ColorGrade::NEUTRAL
    }
}

/// Fog that is thick near the ground and thins out upward, and builds up
/// with distance: density × e^(-falloff × (y - height)) per meter, from
/// `start` meters on. Looking toward the sun it is brighter (light
/// scattered toward the eye). Both renderers draw it; the GPU can also
/// add light shafts through it (`volumetric`, the sun's shadows in the
/// fog, drawn at a lower resolution).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeightFog {
    /// Its color (sRGB, as the other colors).
    pub color: Vec3,
    /// How thick it is at `height` (per meter; 0 = no fog).
    pub density: f32,
    /// Where it is `density` thick (world y).
    pub height: f32,
    /// How fast it thins out upward (per meter; 0 = the same everywhere).
    pub falloff: f32,
    /// No fog nearer than this (meters).
    pub start: f32,
    /// How much brighter it is toward the sun (0 = not at all).
    pub sun_scatter: f32,
    /// Light shafts: the sun's light in the fog, with its shadows (GPU; 0 =
    /// off).
    pub volumetric: f32,
}

impl HeightFog {
    pub const OFF: HeightFog = HeightFog { color: Vec3::new(0.55, 0.62, 0.68), density: 0.0, height: 0.0, falloff: 0.1, start: 0.0, sun_scatter: 0.3, volumetric: 0.0 };

    pub fn is_on(&self) -> bool {
        self.density > 0.0
    }

    /// Values a hand-written file may get wrong, put in range.
    pub fn sanitized(mut self) -> HeightFog {
        let fin = |v: f32, d: f32| if v.is_finite() { v } else { d };
        self.density = fin(self.density, 0.0).clamp(0.0, 1.0);
        self.height = fin(self.height, 0.0).clamp(-10_000.0, 10_000.0);
        self.falloff = fin(self.falloff, 0.1).clamp(0.0, 10.0);
        self.start = fin(self.start, 0.0).clamp(0.0, 10_000.0);
        self.sun_scatter = fin(self.sun_scatter, 0.0).clamp(0.0, 4.0);
        self.volumetric = fin(self.volumetric, 0.0).clamp(0.0, 4.0);
        self.color = Vec3::new(fin(self.color.x, 0.5).clamp(0.0, 1.0), fin(self.color.y, 0.5).clamp(0.0, 1.0), fin(self.color.z, 0.5).clamp(0.0, 1.0));
        self
    }

    /// How much fog (0..1) is between `eye` and `p` (the GPU shader does
    /// the same sums).
    pub fn amount(&self, eye: Vec3, p: Vec3) -> f32 {
        if self.density <= 0.0 {
            return 0.0;
        }
        let d = p - eye;
        let dist = d.length();
        if dist <= self.start {
            return 0.0;
        }
        let s = self.start / dist;
        let a = eye + d * s;
        let len = dist - self.start;
        let dy = d.y * (1.0 - s);
        1.0 - (-self.depth(a.y, dy, len)).exp()
    }

    /// The fog's optical depth along a stretch `len` long that starts at
    /// height `y0` and rises `dy`.
    fn depth(&self, y0: f32, dy: f32, len: f32) -> f32 {
        let base = self.density * (-self.falloff * (y0 - self.height)).clamp(-40.0, 40.0).exp();
        let fy = self.falloff * dy;
        let k = if fy.abs() > 1e-4 { (1.0 - (-fy).clamp(-40.0, 40.0).exp()) / fy } else { 1.0 };
        base * len * k
    }

    /// The fog over the sky in direction `dir` (unit) from `eye`: fog out to
    /// `far` meters.
    pub fn sky_amount(&self, eye: Vec3, dir: Vec3, far: f32) -> f32 {
        self.amount(eye, eye + dir * far)
    }

    /// The fog's color seen in direction `dir` (unit; sRGB): brighter toward
    /// the sun (`to_sun`, unit) by `sun_scatter`.
    pub fn color_toward(&self, dir: Vec3, to_sun: Vec3, sun_color: Vec3) -> Vec3 {
        let k = dir.dot(to_sun).max(0.0);
        let k = k * k;
        let k = k * k;
        let k = k * k;
        (self.color + sun_color * (k * self.sun_scatter)).min(Vec3::ONE)
    }
}

impl Look {
    /// Everything off: how frames looked before.
    pub const CLASSIC: Look = Look { filmic: false, exposure: 1.0, sky_ambient: 0.0, shadow_softness: 0.0, ssao: 0.0, ssao_radius: 0.5, bloom: 0.0, bloom_threshold: 1.0, fxaa: false, fog: HeightFog::OFF, grade: ColorGrade::NEUTRAL, wind: Wind::CALM };
    /// What new scenes get.
    pub const MODERN: Look = Look { filmic: true, exposure: 1.0, sky_ambient: 1.0, shadow_softness: 1.5, ssao: 0.8, ssao_radius: 0.5, bloom: 0.3, bloom_threshold: 1.0, fxaa: true, fog: HeightFog::OFF, grade: ColorGrade::NEUTRAL, wind: Wind::CALM };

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
        self.fog = self.fog.sanitized();
        self.grade = self.grade.sanitized();
        self.wind = self.wind.sanitized();
        self
    }

    /// The look with `preset`'s light and screen settings and its own fog
    /// (and color grading): what the Inspector's presets do.
    pub fn with_preset(self, preset: Look) -> Look {
        Look { fog: self.fog, grade: self.grade, wind: self.wind, ..preset }
    }

    /// The same light and screen settings as `preset` (fog and grading aside).
    pub fn is_preset(&self, preset: &Look) -> bool {
        self.with_preset(*preset) == *self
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

/// Most omni and spot lights in one frame (the nearest to the camera win).
pub const MAX_LOCAL_LIGHTS: usize = 16;

/// An OmniLight3D or SpotLight3D: light from a point that fades out at
/// `range` meters. A spot only lights inside its cone around `dir`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalLight {
    pub pos: Vec3,
    /// Color × energy (in the sun's units).
    pub color: Vec3,
    pub range: f32,
    /// Where a spot points (unit); unused for omni lights.
    pub dir: Vec3,
    /// Cosine of the cone's half angle (edge), and where it is at full
    /// strength; both -2 for an omni light.
    pub cos_outer: f32,
    pub cos_inner: f32,
    /// It casts shadows (GPU renderer; see MAX_SPOT_SHADOWS).
    pub shadow: bool,
}

/// Shadow maps for omni and spot lights (GPU): a spot light takes one, an
/// omni light six (a cube); the lights nearest the camera get them.
pub const MAX_SPOT_SHADOWS: usize = 16;

impl LocalLight {
    pub const NONE: LocalLight = LocalLight { pos: Vec3::ZERO, color: Vec3::ZERO, range: 0.0, dir: Vec3::new(0.0, 0.0, -1.0), cos_outer: -2.0, cos_inner: -2.0, shadow: false };

    pub fn omni(pos: Vec3, color: Vec3, range: f32) -> LocalLight {
        LocalLight { pos, color, range, ..LocalLight::NONE }
    }

    /// `angle`: the cone's half angle in degrees.
    pub fn spot(pos: Vec3, dir: Vec3, color: Vec3, range: f32, angle: f32) -> LocalLight {
        let outer = angle.clamp(0.5, 89.5).to_radians();
        let inner = outer * 0.8;
        LocalLight { pos, color, range, dir: dir.normalize_or_zero(), cos_outer: outer.cos(), cos_inner: inner.cos(), shadow: false }
    }

    pub fn is_spot(&self) -> bool {
        self.cos_outer > -1.5
    }

    /// How much of the light reaches point `p` (0..=1, before the angle to
    /// the surface): distance falloff, and the cone for spots.
    pub fn reach(&self, p: Vec3) -> f32 {
        let d = p - self.pos;
        let dist = d.length();
        if dist >= self.range || self.range <= 0.0 {
            return 0.0;
        }
        let t = 1.0 - dist / self.range;
        let mut k = t * t;
        if self.is_spot() && dist > 1e-6 {
            let c = (d * (1.0 / dist)).dot(self.dir);
            if c <= self.cos_outer {
                return 0.0;
            }
            let e = ((c - self.cos_outer) / (self.cos_inner - self.cos_outer).max(1e-4)).clamp(0.0, 1.0);
            k *= e * e * (3.0 - 2.0 * e);
        }
        k
    }

    /// Diffuse light (color) on a surface at `p` facing `n`.
    pub fn diffuse(&self, p: Vec3, n: Vec3) -> Vec3 {
        let k = self.reach(p);
        if k <= 0.0 {
            return Vec3::ZERO;
        }
        let l = (self.pos - p).normalize_or_zero();
        self.color * (k * n.dot(l).max(0.0))
    }
}

/// The omni and spot lights of a frame (a fixed array, no allocation).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalLights {
    pub lights: [LocalLight; MAX_LOCAL_LIGHTS],
    pub count: usize,
}

impl Default for LocalLights {
    fn default() -> Self {
        LocalLights { lights: [LocalLight::NONE; MAX_LOCAL_LIGHTS], count: 0 }
    }
}

impl LocalLights {
    pub fn clear(&mut self) {
        self.count = 0;
    }

    pub fn as_slice(&self) -> &[LocalLight] {
        &self.lights[..self.count]
    }

    /// Add a light; when full, it takes the place of the farthest one from
    /// `eye` if it is nearer.
    pub fn push(&mut self, l: LocalLight, eye: Vec3) {
        if self.count < MAX_LOCAL_LIGHTS {
            self.lights[self.count] = l;
            self.count += 1;
            return;
        }
        let d = |x: &LocalLight| (x.pos - eye).length() - x.range;
        let (far, fd) = self.lights.iter().enumerate().map(|(i, x)| (i, d(x))).fold((0, f32::MIN), |a, b| if b.1 > a.1 { b } else { a });
        if d(&l) < fd {
            self.lights[far] = l;
        }
    }

    /// Diffuse light from all of them on a surface at `p` facing `n`.
    pub fn diffuse(&self, p: Vec3, n: Vec3) -> Vec3 {
        self.as_slice().iter().fold(Vec3::ZERO, |a, l| a + l.diffuse(p, n))
    }

    /// The lights that can reach a sphere (a mesh's bounds), into `out`.
    pub fn touching(&self, center: Vec3, radius: f32, out: &mut LocalLights) {
        out.clear();
        for l in self.as_slice() {
            if (l.pos - center).length() < l.range + radius {
                out.lights[out.count] = *l;
                out.count += 1;
            }
        }
    }
}

#[cfg(test)]
mod wind_tests {
    use super::*;

    #[test]
    fn wind_sways_tips_not_roots() {
        let w = Wind { direction: 90.0, strength: 0.5, speed: 2.0 };
        assert!((w.dir() - Vec3::new(-1.0, 0.0, 0.0)).length() < 1e-5);
        assert_eq!(w.sway(Vec3::ZERO, 0.0, 1.0), Vec3::ZERO, "the root stays");
        let low = w.sway(Vec3::ZERO, 0.5, 1.0).length();
        let high = w.sway(Vec3::ZERO, 1.0, 1.0).length();
        assert!(high > low * 3.0, "{low} {high}");
        assert!((w.sway(Vec3::ZERO, 1.0, 1.0) - w.sway(Vec3::ZERO, 1.0, 1.3)).length() > 1e-3, "it moves");
        assert_eq!(Wind::CALM.sway(Vec3::ZERO, 1.0, 1.0), Vec3::ZERO);
    }
}

#[cfg(test)]
mod grade_tests {
    use super::*;

    #[test]
    fn grading_is_neutral_by_default_and_does_what_it_says() {
        let g = ColorGrade::NEUTRAL;
        let c = Vec3::new(0.2, 0.5, 0.8);
        assert!((g.apply(c) - c).length() < 1e-5);
        assert!((0..3).all(|i| (g.apply_channel([c.x, c.y, c.z][i], i) - [c.x, c.y, c.z][i]).abs() < 1e-5));
        let grey = ColorGrade { saturation: 0.0, ..g }.apply(c);
        assert!((grey.x - grey.z).abs() < 1e-5);
        let hard = ColorGrade { contrast: 2.0, ..g };
        assert!(hard.apply(Vec3::splat(0.25)).x < 0.25 && hard.apply(Vec3::splat(0.75)).x > 0.75);
        let cold = ColorGrade { shadows: Vec3::new(0.3, 0.5, 1.0), tint_strength: 1.0, ..g };
        let dark = cold.apply(Vec3::splat(0.1));
        assert!(dark.z > dark.x, "blue shadows: {dark:?}");
        assert_eq!(g.vignette_at(0.0, 0.0, 1.6), 1.0);
        let v = ColorGrade { vignette: 0.5, ..g };
        assert!(v.vignette_at(0.5, 0.5, 1.6) > 0.99 && v.vignette_at(0.0, 0.0, 1.6) < 0.6);
    }
}

#[cfg(test)]
mod fog_tests {
    use super::*;

    #[test]
    fn height_fog_is_thick_low_and_far_and_thin_high() {
        let f = HeightFog { density: 0.05, height: 0.0, falloff: 0.2, start: 2.0, ..HeightFog::OFF };
        let eye = Vec3::new(0.0, 1.7, 0.0);
        assert_eq!(f.amount(eye, Vec3::new(0.0, 1.7, -1.5)), 0.0, "nearer than start");
        let near = f.amount(eye, Vec3::new(0.0, 0.0, -10.0));
        let far = f.amount(eye, Vec3::new(0.0, 0.0, -100.0));
        assert!(far > near && far > 0.9 && near > 0.1, "{near} {far}");
        let up = f.sky_amount(eye, Vec3::Y, 1000.0);
        let level = f.sky_amount(eye, Vec3::new(1.0, 0.0, 0.0), 1000.0);
        assert!(up < 0.5 && level > 0.99, "{up} {level}");
        // Level and climbing: the numbers stay finite.
        assert!(f.amount(Vec3::new(0.0, -500.0, 0.0), Vec3::new(0.0, 500.0, -10.0)).is_finite());
        assert_eq!(HeightFog::OFF.amount(eye, Vec3::new(0.0, 0.0, -100.0)), 0.0);
        let sun = Vec3::new(0.0, 0.2, -1.0).normalize_or_zero();
        assert!(f.color_toward(sun, sun, Vec3::ONE).x > f.color_toward(-sun, sun, Vec3::ONE).x);
    }
}

#[cfg(test)]
mod local_light_tests {
    use super::*;

    #[test]
    fn omni_and_spot_lights_fade_and_aim() {
        let o = LocalLight::omni(Vec3::new(0.0, 2.0, 0.0), Vec3::ONE, 5.0);
        let up = Vec3::Y;
        let near = o.diffuse(Vec3::ZERO, up).x;
        let far = o.diffuse(Vec3::new(3.0, 0.0, 0.0), up).x;
        assert!(near > far && far > 0.0, "{near} {far}");
        assert_eq!(o.diffuse(Vec3::new(10.0, 0.0, 0.0), up), Vec3::ZERO);
        assert_eq!(o.diffuse(Vec3::ZERO, -up), Vec3::ZERO, "facing away");
        let s = LocalLight::spot(Vec3::new(0.0, 4.0, 0.0), -up, Vec3::ONE, 10.0, 20.0);
        assert!(s.diffuse(Vec3::ZERO, up).x > 0.3);
        assert_eq!(s.diffuse(Vec3::new(4.0, 0.0, 0.0), up), Vec3::ZERO, "outside the cone");
        let mut all = LocalLights::default();
        for i in 0..20 {
            all.push(LocalLight::omni(Vec3::new(i as f32 * 10.0, 0.0, 0.0), Vec3::ONE, 1.0), Vec3::ZERO);
        }
        assert_eq!(all.count, MAX_LOCAL_LIGHTS);
        assert!(all.as_slice().iter().all(|l| l.pos.x < 160.0), "the nearest are kept");
        let mut out = LocalLights::default();
        all.touching(Vec3::ZERO, 0.5, &mut out);
        assert_eq!(out.count, 1);
    }
}
