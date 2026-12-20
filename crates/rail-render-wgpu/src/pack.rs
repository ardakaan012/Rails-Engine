//! The GPU-independent part of the backend: how frame and draw data are
//! laid out for the shader, frustum culling, and the vertices of quads and
//! points. Tested without a GPU.

use rail_math::{Mat4, Vec3, Vec4};
use rail_render::{FrameDesc, ShadowFit, Shading, SkyKind, Surface};

/// Floats per vertex: position 3, normal 3, color 3, uv 2.
pub const VERTEX_FLOATS: usize = 11;
pub const VERTEX_BYTES: u64 = (VERTEX_FLOATS * 4) as u64;

/// `Globals` in the shader: 2 matrices + 20 vec4 (all 16-byte aligned).
pub const GLOBALS_FLOATS: usize = 2 * 16 + 20 * 4;
/// `Draw` in the shader: 2 matrices + 4 vec4.
pub const DRAW_FLOATS: usize = 2 * 16 + 4 * 4;

fn put_mat(out: &mut Vec<f32>, m: &Mat4) {
    for c in &m.cols {
        out.extend_from_slice(&[c.x, c.y, c.z, c.w]);
    }
}

fn put4(out: &mut Vec<f32>, v: Vec3, w: f32) {
    out.extend_from_slice(&[v.x, v.y, v.z, w]);
}

/// Sky kinds in the shader.
pub const SKY_NONE: f32 = 0.0;
pub const SKY_GRADIENT: f32 = 1.0;
pub const SKY_PANORAMA: f32 = 2.0;

/// The `Globals` uniform for a frame (`fit`: the shadow map, when on),
/// written into `o` (cleared first; no allocation once it has room).
pub fn globals(o: &mut Vec<f32>, f: &FrameDesc, fit: Option<&ShadowFit>, w: u32, h: u32) {
    o.clear();
    put_mat(o, &(f.proj * f.view));
    put_mat(o, &fit.map_or(Mat4::IDENTITY, |s| s.matrix()));
    let inv = f.view.inverse();
    let eye = inv.transform_point(Vec3::ZERO);
    let l = &f.light;
    put4(o, eye, 0.0);
    put4(o, l.dir, if fit.is_some() { 1.0 } else { 0.0 });
    put4(o, l.color, fit.map_or(0.0, |s| s.bias));
    put4(o, l.ambient, fit.map_or(0.0, |s| s.size as f32));
    let fog_on = f.fog_end > f.fog_start;
    put4(o, f.fog_color, if fog_on { 1.0 } else { 0.0 });
    o.extend_from_slice(&[f.fog_start, 1.0 / (f.fog_end - f.fog_start).max(1e-3), w as f32, h as f32]);
    match &f.visibility {
        Some(m) => {
            o.extend_from_slice(&[m.origin.x, m.origin.y, m.dir.x, m.dir.y]);
            o.extend_from_slice(&[m.cos_half_angle, m.range, m.near_radius, m.dim]);
            o.extend_from_slice(&[1.0, 0.0, 0.0, 0.0]);
        }
        None => o.extend_from_slice(&[0.0; 12]),
    }
    // Sky: the camera's directions (as in rail_raster::SkyDraw).
    let (tx, ty) = (1.0 / f.proj.at(0, 0).abs().max(1e-6), 1.0 / f.proj.at(1, 1).abs().max(1e-6));
    let fwd = inv.transform_vector(Vec3::new(0.0, 0.0, -1.0)).normalize_or_zero();
    let right = inv.transform_vector(Vec3::X).normalize_or_zero() * tx;
    let up = inv.transform_vector(Vec3::Y).normalize_or_zero() * ty;
    let (kind, energy, sun_cos, top, horizon, ground, sun) = match &f.sky {
        None => (SKY_NONE, 1.0, 2.0, Vec3::ZERO, Vec3::ZERO, Vec3::ZERO, Vec3::ZERO),
        Some(s) => {
            let sun_cos = if s.sun_degrees > 0.0 { s.sun_degrees.to_radians().cos() } else { 2.0 };
            match s.kind {
                SkyKind::Gradient { top, horizon, ground } => (SKY_GRADIENT, s.energy, sun_cos, top, horizon, ground, s.sun_color),
                SkyKind::Panorama(_) => (SKY_PANORAMA, s.energy, sun_cos, Vec3::ZERO, Vec3::ZERO, Vec3::ZERO, s.sun_color),
            }
        }
    };
    put4(o, fwd, kind);
    put4(o, right, energy);
    put4(o, up, sun_cos);
    put4(o, top, 0.0);
    put4(o, horizon, 0.0);
    put4(o, ground, 0.0);
    put4(o, sun, 0.0);
    // The look: filmic, sky ambient, shadow softness; the sky's ambient.
    let look = &f.look;
    let amb = rail_raster::sky_ambient_for(f.sky.as_ref(), look);
    let texel = fit.map_or(0.0, |s| 2.0 * s.radius / s.size as f32);
    o.extend_from_slice(&[if look.filmic { 1.0 } else { 0.0 }, if amb.is_some() { 1.0 } else { 0.0 }, look.shadow_softness, texel]);
    let (au, ah, ad) = amb.unwrap_or((l.ambient, l.ambient, l.ambient));
    put4(o, au, 0.0);
    put4(o, ah, 0.0);
    put4(o, ad, 0.0);
    debug_assert_eq!(o.len(), GLOBALS_FLOATS);
}

/// Shading modes in the shader.
pub fn shading_code(s: Shading) -> f32 {
    match s {
        Shading::Flat => 0.0,
        Shading::Vertex => 1.0,
        Shading::Unlit => 2.0,
    }
}

/// A `Draw` uniform: model and normal matrices, tint and opacity, emission
/// and roughness, (metallic, uv scale, shading), (textured, ...).
pub fn draw(out: &mut Vec<f32>, model: &Mat4, tint: Vec3, shading: Shading, s: &Surface, textured: bool, normal_mapped: bool) {
    put_mat(out, model);
    put_mat(out, &model.inverse().transpose());
    // Opacity as the software renderer rounds it (dither thresholds 0..255).
    let alpha = (s.opacity.clamp(0.0, 1.0) * 255.0).round();
    put4(out, tint, alpha);
    put4(out, s.emission, s.roughness);
    out.extend_from_slice(&[s.metallic, s.uv_scale.x, s.uv_scale.y, shading_code(shading)]);
    out.extend_from_slice(&[if textured { 1.0 } else { 0.0 }, if normal_mapped { 1.0 } else { 0.0 }, 0.0, 0.0]);
}

/// The six clip planes (normalized) of a view-projection matrix.
pub fn frustum(vp: &Mat4) -> [Vec4; 6] {
    let (r0, r1, r2, r3) = (vp.row(0), vp.row(1), vp.row(2), vp.row(3));
    [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r2, r3 - r2].map(|r| {
        let l = r.xyz().length().max(1e-8);
        r * (1.0 / l)
    })
}

pub fn sphere_visible(planes: &[Vec4; 6], c: Vec3, r: f32) -> bool {
    planes.iter().all(|p| p.xyz().dot(c) + p.w >= -r)
}

/// The largest scale of a model matrix (for bounding spheres).
pub fn max_scale(m: &Mat4) -> f32 {
    m.cols[0].xyz().length().max(m.cols[1].xyz().length()).max(m.cols[2].xyz().length())
}

fn vertex(out: &mut Vec<f32>, p: Vec3, color: Vec3) {
    out.extend_from_slice(&[p.x, p.y, p.z, 0.0, 0.0, 0.0, color.x, color.y, color.z, 0.0, 0.0]);
}

/// Two triangles of a quad (unlit, world space).
pub fn quad(out: &mut Vec<f32>, p: [Vec3; 4], color: Vec3) {
    for i in [0, 1, 2, 0, 2, 3] {
        vertex(out, p[i], color);
    }
}

/// A camera-facing square of `size` meters around `p` (`right`, `up`:
/// the camera's unit axes).
pub fn point(out: &mut Vec<f32>, p: Vec3, size: f32, color: Vec3, right: Vec3, up: Vec3) {
    let (r, u) = (right * (size * 0.5), up * (size * 0.5));
    quad(out, [p - r - u, p + r - u, p + r + u, p - r + u], color);
}

/// The vertices of a mesh as the shader reads them.
pub fn mesh_vertices(m: &rail_render::Mesh) -> Vec<f32> {
    let mut o = Vec::with_capacity(m.vertices.len() * VERTEX_FLOATS);
    for v in &m.vertices {
        o.extend_from_slice(&[v.pos.x, v.pos.y, v.pos.z, v.normal.x, v.normal.y, v.normal.z, v.color.x, v.color.y, v.color.z, v.uv.x, v.uv.y]);
    }
    o
}

/// An image (`0xAARRGGBB`) as RGBA8 bytes.
pub fn rgba_bytes(img: &rail_render::Image) -> Vec<u8> {
    let mut o = Vec::with_capacity(img.px.len() * 4);
    for p in &img.px {
        o.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]);
    }
    o
}

/// Bytes per row of a read-back buffer (rows padded to 256 bytes).
pub fn padded_row(w: u32) -> u32 {
    (w * 4).div_ceil(256) * 256
}

/// Bytes as the GPU wants them (little-endian f32).
pub fn bytes(f: &[f32]) -> Vec<u8> {
    let mut o = Vec::with_capacity(f.len() * 4);
    bytes_into(f, &mut o);
    o
}

/// Append `f` as little-endian bytes to `out` (no allocation once it has room).
pub fn bytes_into(f: &[f32], out: &mut Vec<u8>) {
    for x in f {
        out.extend_from_slice(&x.to_le_bytes());
    }
}

/// The draw entries as one buffer, each at a multiple of `stride` bytes
/// (the GPU's uniform offset alignment), into `out`.
pub fn draw_entries(data: &[f32], stride: usize, out: &mut Vec<u8>) {
    out.clear();
    for (k, chunk) in data.chunks_exact(DRAW_FLOATS).enumerate() {
        out.resize(k * stride, 0);
        bytes_into(chunk, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rail_render::{SkyDesc, VisibilityMask};

    #[test]
    fn layouts_have_the_shader_sizes() {
        let mut g = Vec::new();
        let mut f = FrameDesc { view: Mat4::look_at_rh(Vec3::new(1.0, 2.0, 3.0), Vec3::ZERO, Vec3::Y), proj: Mat4::perspective_rh(1.0, 1.5, 0.1, 50.0), ..Default::default() };
        globals(&mut g, &f, None, 64, 32);
        assert_eq!(g.len(), GLOBALS_FLOATS);
        f.sky = Some(SkyDesc { kind: SkyKind::Gradient { top: Vec3::Y, horizon: Vec3::X, ground: Vec3::Z }, energy: 1.5, sun_color: Vec3::ONE, sun_degrees: 3.0, ambient: None });
        f.visibility = Some(VisibilityMask { origin: Default::default(), dir: Default::default(), cos_half_angle: 0.5, range: 9.0, near_radius: 1.0, dim: 0.3 });
        let fit = ShadowFit::new(&f.view, &f.proj, Vec3::Y, &Default::default()).unwrap();
        let cap = g.capacity();
        globals(&mut g, &f, Some(&fit), 64, 32);
        assert_eq!((g.len(), g.capacity()), (GLOBALS_FLOATS, cap), "reused, no new allocation");
        // light_dir.w = shadows on; ambient.w = map size; sky kind in sky_fwd.w.
        assert_eq!(g[32 + 4 + 3], 1.0);
        assert_eq!(g[32 + 12 + 3], 1024.0);
        assert_eq!(g[32 + 4 * 9 + 3], SKY_GRADIENT);
        assert_eq!(g[32 + 4 * 8], 1.0, "vision mask on");
        let mut d = Vec::new();
        draw(&mut d, &Mat4::IDENTITY, Vec3::ONE, Shading::Vertex, &Surface { opacity: 0.5, ..Surface::PLAIN }, false, true);
        assert_eq!(d.len(), DRAW_FLOATS);
        assert_eq!((d[32 + 3], d[32 + 8 + 3]), (128.0, 1.0), "alpha 0..255, shading 1");
        assert_eq!(d[32 + 12 + 1], 1.0, "normal mapped");
        assert_eq!(DRAW_FLOATS * 4, 192);
        assert_eq!(GLOBALS_FLOATS * 4, 448);
        // The look: filmic and sky ambient on, softness, and the ambient colors.
        f.look = rail_render::Look::MODERN;
        f.sky = Some(SkyDesc { kind: SkyKind::Gradient { top: Vec3::Y, horizon: Vec3::X, ground: Vec3::Z }, energy: 1.0, sun_color: Vec3::ONE, sun_degrees: 3.0, ambient: Some((Vec3::Y, Vec3::X, Vec3::Z)) });
        globals(&mut g, &f, None, 64, 32);
        let look0 = 32 + 16 * 4;
        assert_eq!(&g[look0..look0 + 3], &[1.0, 1.0, rail_render::Look::MODERN.shadow_softness]);
        assert!(g[look0 + 4 + 1] > 0.0 && g[look0 + 8] > 0.0, "up is green, horizon red (scaled)");
    }

    #[test]
    fn culling_quads_points_and_images() {
        let vp = Mat4::perspective_rh(1.0, 1.0, 0.1, 100.0) * Mat4::look_at_rh(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0), Vec3::Y);
        let pl = frustum(&vp);
        assert!(sphere_visible(&pl, Vec3::new(0.0, 0.0, -10.0), 1.0));
        assert!(!sphere_visible(&pl, Vec3::new(0.0, 0.0, 10.0), 1.0));
        assert!(!sphere_visible(&pl, Vec3::new(0.0, 0.0, -200.0), 1.0));
        let mut v = Vec::new();
        point(&mut v, Vec3::ZERO, 2.0, Vec3::ONE, Vec3::X, Vec3::Y);
        assert_eq!(v.len(), 6 * VERTEX_FLOATS);
        assert_eq!((v[0], v[1]), (-1.0, -1.0));
        assert_eq!(max_scale(&Mat4::scale(Vec3::new(1.0, 3.0, 2.0))), 3.0);
        let img = rail_render::Image { w: 1, h: 1, px: vec![0x80ff_2010] };
        assert_eq!(rgba_bytes(&img), vec![0xff, 0x20, 0x10, 0x80]);
        assert_eq!(padded_row(65), 512);
        assert_eq!(bytes(&[1.0])[3], 0x3f);
        // Draw entries at their aligned offsets.
        let mut d = Vec::new();
        draw(&mut d, &Mat4::IDENTITY, Vec3::ONE, Shading::Flat, &Surface::PLAIN, false, false);
        draw(&mut d, &Mat4::IDENTITY, Vec3::new(0.5, 0.5, 0.5), Shading::Flat, &Surface::PLAIN, true, false);
        let mut out = Vec::new();
        draw_entries(&d, 256, &mut out);
        assert_eq!(out.len(), 256 + DRAW_FLOATS * 4);
        assert_eq!(out[256..260], 1.0f32.to_le_bytes(), "second entry at 256");
        let cap = out.capacity();
        draw_entries(&d, 256, &mut out);
        assert_eq!(out.capacity(), cap);
    }
}
