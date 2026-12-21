//! The GPU-independent part of the backend: how frame and draw data are
//! laid out for the shader, frustum culling, and the vertices of quads and
//! points. Tested without a GPU.

use rail_math::{Mat4, Vec3, Vec4};
use rail_render::{FrameDesc, ShadowFit, Shading, SkyKind, Surface};

/// Floats per vertex: position 3, normal 3, color 3, uv 2, tangent 4
/// (xyz, handedness; all zero: none, the shader makes a frame itself).
pub const VERTEX_FLOATS: usize = 15;
pub const VERTEX_BYTES: u64 = (VERTEX_FLOATS * 4) as u64;

/// `Globals` in the shader: 2 matrices + 21 vec4 + the local lights (4
/// vec4 each), all 16-byte aligned.
pub const GLOBALS_FLOATS: usize = 2 * 16 + 21 * 4 + rail_render::MAX_LOCAL_LIGHTS * 16 + rail_render::MAX_SPOT_SHADOWS * 16 + 3 * 4 + 16 + 4;

/// How far the sky's fog reaches (meters).
pub const FOG_SKY_FAR: f32 = 1500.0;
/// `Draw` in the shader: 2 matrices + 8 vec4.
pub const DRAW_FLOATS: usize = 2 * 16 + 8 * 4;

/// Which textures a draw has (the shader reads the others as "none").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DrawMaps {
    pub albedo: bool,
    pub normal: bool,
    pub metal_rough: bool,
    pub occlusion: bool,
    pub emission: bool,
}

fn put_mat(out: &mut Vec<f32>, m: &Mat4) {
    for c in &m.cols {
        out.extend_from_slice(&[c.x, c.y, c.z, c.w]);
    }
}

fn put4(out: &mut Vec<f32>, v: Vec3, w: f32) {
    out.extend_from_slice(&[v.x, v.y, v.z, w]);
}

/// Where `Globals.local_count.y` (the reflection cube is on) is.
pub const GLOBALS_ENV_ON: usize = 2 * 16 + 20 * 4 + 1;

/// Sky kinds in the shader.
pub const SKY_NONE: f32 = 0.0;
pub const SKY_GRADIENT: f32 = 1.0;
pub const SKY_PANORAMA: f32 = 2.0;

/// The `Globals` uniform for a frame (`fit`: the shadow map, when on),
/// written into `o` (cleared first; no allocation once it has room).
/// `spots`: the spot lights with shadow maps (light index, view-projection).
pub fn globals(o: &mut Vec<f32>, f: &FrameDesc, fit: Option<&ShadowFit>, spots: &[(usize, rail_math::Mat4)], w: u32, h: u32) {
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
    // Omni and spot lights: position + range, color, direction + cos outer,
    // cos inner (unused slots are zero).
    let ll = &f.local_lights;
    o.extend_from_slice(&[ll.count as f32, 0.0, 0.0, 0.0]);
    for i in 0..rail_render::MAX_LOCAL_LIGHTS {
        match ll.as_slice().get(i) {
            Some(x) => {
                put4(o, x.pos, x.range);
                put4(o, x.color, 0.0);
                put4(o, x.dir, x.cos_outer);
                // y: its (first) shadow map (-1: none).
                let slot = spots.iter().position(|s| s.0 == i).map_or(-1.0, |k| k as f32);
                o.extend_from_slice(&[x.cos_inner, slot, 0.0, 0.0]);
            }
            None => o.extend_from_slice(&[0.0; 16]),
        }
    }
    // The spot shadow maps' view-projections.
    for k in 0..rail_render::MAX_SPOT_SHADOWS {
        let m = spots.get(k).map_or(rail_math::Mat4::IDENTITY, |s| s.1);
        for c in &m.cols {
            o.extend_from_slice(&[c.x, c.y, c.z, c.w]);
        }
    }
    // Height fog: color + density, height, falloff, start, sun glow;
    // volumetric strength, how far the sky's fog reaches.
    let hf = &f.look.fog;
    put4(o, hf.color, if hf.is_on() { hf.density } else { 0.0 });
    o.extend_from_slice(&[hf.height, hf.falloff, hf.start, hf.sun_scatter]);
    o.extend_from_slice(&[hf.volumetric, FOG_SKY_FAR, 0.0, 0.0]);
    // Clip space back to the world (volumetric fog from the depth buffer).
    put_mat(o, &(f.proj * f.view).inverse());
    wind(o, f);
    debug_assert_eq!(o.len(), GLOBALS_FLOATS);
}

/// Shading modes in the shader.
pub fn shading_code(s: Shading) -> f32 {
    match s {
        Shading::Flat => 0.0,
        Shading::Vertex => 1.0,
        Shading::Unlit => 2.0,
        Shading::Baked => 3.0,
        Shading::Decal => 4.0,
    }
}

/// A `Draw` uniform: model and normal matrices, tint and opacity, emission
/// and roughness, (metallic, uv scale, shading), (textured, ...).
pub fn draw(out: &mut Vec<f32>, model: &Mat4, tint: Vec3, shading: Shading, s: &Surface, maps: DrawMaps) {
    put_mat(out, model);
    put_mat(out, &model.inverse().transpose());
    // Opacity as the software renderer rounds it (dither thresholds 0..255).
    let alpha = (s.opacity.clamp(0.0, 1.0) * 255.0).round();
    put4(out, tint, alpha);
    put4(out, s.emission, s.roughness);
    out.extend_from_slice(&[s.metallic, s.uv_scale.x, s.uv_scale.y, shading_code(shading)]);
    out.extend_from_slice(&[if maps.albedo { 1.0 } else { 0.0 }, if maps.normal { 1.0 } else { 0.0 }, s.uv_offset.x, s.uv_offset.y]);
    ambient(out, s.ambient, s);
    pbr(out, s, maps);
}

/// The wind as the shaders take it: direction x, z, strength, phase
/// (time × speed).
pub fn wind(o: &mut Vec<f32>, f: &FrameDesc) {
    let w = &f.look.wind;
    let d = w.dir();
    o.extend_from_slice(&[d.x, d.z, w.strength, f.time * w.speed]);
}

/// The sun's shadow pass globals: the light's view-projection, the wind.
pub fn shadow_globals(o: &mut Vec<f32>, m: &Mat4, f: &FrameDesc) {
    o.clear();
    put_mat(o, m);
    wind(o, f);
}

/// The PBR textures' use: metallic-roughness on, occlusion strength (0:
/// none), emission texture on, normal map strength.
fn pbr(out: &mut Vec<f32>, s: &Surface, maps: DrawMaps) {
    out.extend_from_slice(&[
        if maps.metal_rough { 1.0 } else { 0.0 },
        if maps.occlusion { s.occlusion_strength.clamp(0.0, 1.0) } else { 0.0 },
        if maps.emission { 1.0 } else { 0.0 },
        s.normal_scale,
    ]);
}

/// A draw's own ambient light (first w = 1: used, 0: the frame's); the
/// second w is how much it sways in the wind, the third 1 for double-sided.
fn ambient(out: &mut Vec<f32>, a: Option<[Vec3; 3]>, s: &Surface) {
    let [up, side, down] = a.unwrap_or([Vec3::ZERO; 3]);
    put4(out, up, if a.is_some() { 1.0 } else { 0.0 });
    put4(out, side, s.wind);
    put4(out, down, if s.double_sided { 1.0 } else { 0.0 });
}

/// A decal's `Draw` entry: model = its box (-0.5..0.5, the card's z the
/// depth), normal matrix slot = clip space → box space (inverse of
/// view-projection × box), the rest as `draw`.
pub fn decal(out: &mut Vec<f32>, boxm: &Mat4, view_proj: &Mat4, tint: Vec3, s: &Surface, textured: bool) {
    put_mat(out, boxm);
    put_mat(out, &(*view_proj * *boxm).inverse());
    let alpha = (s.opacity.clamp(0.0, 1.0) * 255.0).round();
    put4(out, tint, alpha);
    put4(out, s.emission, s.roughness);
    out.extend_from_slice(&[s.metallic, s.uv_scale.x, s.uv_scale.y, shading_code(Shading::Decal)]);
    out.extend_from_slice(&[if textured { 1.0 } else { 0.0 }, 0.0, s.uv_offset.x, s.uv_offset.y]);
    ambient(out, None, &Surface::PLAIN);
    pbr(out, s, DrawMaps::default());
}

/// Floats per copy in the instance buffer (see `instance`).
pub const INSTANCE_FLOATS: usize = 28;

/// One copy of a mesh: its model matrix (4 columns) and normal matrix (the
/// inverse transpose's first 3 columns).
pub fn instance(out: &mut Vec<f32>, model: &Mat4) {
    put_mat(out, model);
    let n = model.inverse().transpose();
    for c in &n.cols[..3] {
        out.extend_from_slice(&[c.x, c.y, c.z, 0.0]);
    }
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
    out.extend_from_slice(&[p.x, p.y, p.z, 0.0, 0.0, 0.0, color.x, color.y, color.z, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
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

/// The vertices of a mesh as the shader reads them. Tangents are made
/// from the texture coordinates when the mesh has none (`made`: a mesh
/// kept for that, reused).
pub fn mesh_vertices(m: &rail_render::Mesh, made: &mut rail_render::Mesh) -> Vec<f32> {
    let tangents: &[Vec4] = if m.tangents.len() == m.vertices.len() {
        &m.tangents
    } else {
        made.vertices.clear();
        made.vertices.extend_from_slice(&m.vertices);
        made.indices.clear();
        made.indices.extend_from_slice(&m.indices);
        made.compute_tangents();
        &made.tangents
    };
    let mut o = Vec::with_capacity(m.vertices.len() * VERTEX_FLOATS);
    for (v, t) in m.vertices.iter().zip(tangents) {
        o.extend_from_slice(&[v.pos.x, v.pos.y, v.pos.z, v.normal.x, v.normal.y, v.normal.z, v.color.x, v.color.y, v.color.z, v.uv.x, v.uv.y, t.x, t.y, t.z, t.w]);
    }
    o
}

/// The mip levels of an image as RGBA8 bytes (level 0 first), each half
/// the size of the one before (2×2 averages), down to 1×1.
pub fn mip_chain(img: &rail_render::Image) -> Vec<Vec<u8>> {
    let mut levels = vec![rgba_bytes(img)];
    let (mut w, mut h) = (img.w as usize, img.h as usize);
    while w > 1 || h > 1 {
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let prev = levels.last().expect("level 0");
        let mut next = vec![0u8; nw * nh * 4];
        for y in 0..nh {
            for x in 0..nw {
                for c in 0..4 {
                    let at = |xx: usize, yy: usize| prev[((yy.min(h - 1)) * w + xx.min(w - 1)) * 4 + c] as u32;
                    let sum = at(2 * x, 2 * y) + at(2 * x + 1, 2 * y) + at(2 * x, 2 * y + 1) + at(2 * x + 1, 2 * y + 1);
                    next[(y * nw + x) * 4 + c] = ((sum + 2) / 4) as u8;
                }
            }
        }
        levels.push(next);
        (w, h) = (nw, nh);
    }
    levels
}

/// f32 to IEEE half-float bits (round to nearest; overflow → infinity).
pub fn f16_bits(x: f32) -> u16 {
    let b = x.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32;
    let man = b & 0x7f_ffff;
    if exp == 255 {
        return sign | 0x7c00 | if man != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 31 {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = (man | 0x80_0000) >> (1 - e);
        return sign | ((m + 0x1000) >> 13) as u16;
    }
    let half = sign as u32 | ((e as u32) << 10) | (man >> 13);
    // Round half up on the dropped bits.
    (half + ((man >> 12) & 1)) as u16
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
        globals(&mut g, &f, None, &[], 64, 32);
        assert_eq!(g.len(), GLOBALS_FLOATS);
        f.sky = Some(SkyDesc { kind: SkyKind::Gradient { top: Vec3::Y, horizon: Vec3::X, ground: Vec3::Z }, energy: 1.5, sun_color: Vec3::ONE, sun_degrees: 3.0, ambient: None });
        f.visibility = Some(VisibilityMask { origin: Default::default(), dir: Default::default(), cos_half_angle: 0.5, range: 9.0, near_radius: 1.0, dim: 0.3 });
        let fit = ShadowFit::new(&f.view, &f.proj, Vec3::Y, &Default::default()).unwrap();
        let cap = g.capacity();
        globals(&mut g, &f, Some(&fit), &[], 64, 32);
        assert_eq!((g.len(), g.capacity()), (GLOBALS_FLOATS, cap), "reused, no new allocation");
        // light_dir.w = shadows on; ambient.w = map size; sky kind in sky_fwd.w.
        assert_eq!(g[32 + 4 + 3], 1.0);
        assert_eq!(g[32 + 12 + 3], 1024.0);
        assert_eq!(g[32 + 4 * 9 + 3], SKY_GRADIENT);
        assert_eq!(g[32 + 4 * 8], 1.0, "vision mask on");
        let mut d = Vec::new();
        draw(&mut d, &Mat4::IDENTITY, Vec3::ONE, Shading::Vertex, &Surface { opacity: 0.5, occlusion_strength: 0.5, normal_scale: 2.0, ..Surface::PLAIN }, DrawMaps { normal: true, occlusion: true, ..Default::default() });
        assert_eq!(d.len(), DRAW_FLOATS);
        assert_eq!((d[32 + 3], d[32 + 8 + 3]), (128.0, 1.0), "alpha 0..255, shading 1");
        assert_eq!(d[32 + 12 + 1], 1.0, "normal mapped");
        assert_eq!(&d[32 + 28..32 + 32], &[0.0, 0.5, 0.0, 2.0], "occlusion strength, normal strength");
        assert_eq!(DRAW_FLOATS * 4, 256);
        assert_eq!(GLOBALS_FLOATS * 4, 464 + rail_render::MAX_LOCAL_LIGHTS * 64 + rail_render::MAX_SPOT_SHADOWS * 64 + 48 + 64 + 16);
        // The look: filmic and sky ambient on, softness, and the ambient colors.
        f.look = rail_render::Look::MODERN;
        f.sky = Some(SkyDesc { kind: SkyKind::Gradient { top: Vec3::Y, horizon: Vec3::X, ground: Vec3::Z }, energy: 1.0, sun_color: Vec3::ONE, sun_degrees: 3.0, ambient: Some((Vec3::Y, Vec3::X, Vec3::Z)) });
        globals(&mut g, &f, None, &[], 64, 32);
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
        draw(&mut d, &Mat4::IDENTITY, Vec3::ONE, Shading::Flat, &Surface::PLAIN, DrawMaps::default());
        draw(&mut d, &Mat4::IDENTITY, Vec3::new(0.5, 0.5, 0.5), Shading::Flat, &Surface::PLAIN, DrawMaps { albedo: true, ..Default::default() });
        let mut out = Vec::new();
        draw_entries(&d, 256, &mut out);
        assert_eq!(out.len(), 256 + DRAW_FLOATS * 4);
        assert_eq!(out[256..260], 1.0f32.to_le_bytes(), "second entry at 256");
        let cap = out.capacity();
        draw_entries(&d, 256, &mut out);
        assert_eq!(out.capacity(), cap);
    }

    #[test]
    fn mips_half_floats_and_tangents() {
        let img = rail_render::Image { w: 4, h: 2, px: vec![0xffff_ffff, 0xff00_0000, 0xffff_ffff, 0xff00_0000, 0xffff_ffff, 0xff00_0000, 0xffff_ffff, 0xff00_0000] };
        let m = mip_chain(&img);
        assert_eq!(m.iter().map(|l| l.len()).collect::<Vec<_>>(), [32, 8, 4]);
        assert_eq!(m[1][0], 128, "black and white average to grey");
        assert_eq!(f16_bits(1.0), 0x3c00);
        assert_eq!(f16_bits(-2.0), 0xc000);
        assert_eq!(f16_bits(0.0), 0);
        assert_eq!(f16_bits(1e9), 0x7c00);
        assert_eq!(f16_bits(0.5), 0x3800);
        let mut mesh = rail_render::Mesh::new();
        mesh.push_quad(Vec3::ZERO, Vec3::X, Vec3::new(1.0, 1.0, 0.0), Vec3::Y, Vec3::ONE);
        for (v, uv) in mesh.vertices.iter_mut().zip([(0.0, 1.0), (1.0, 1.0), (1.0, 0.0), (0.0, 0.0)]) {
            v.uv = rail_math::Vec2::new(uv.0, uv.1);
        }
        let mut made = rail_render::Mesh::new();
        let v = mesh_vertices(&mesh, &mut made);
        assert_eq!(v.len(), mesh.vertices.len() * VERTEX_FLOATS);
        // Tangent = +u = +x; bitangent (normal × tangent × w) = image up = +y.
        assert_eq!(&v[11..15], &[1.0, 0.0, 0.0, if mesh.vertices[0].normal.z > 0.0 { 1.0 } else { -1.0 }]);
    }
}
