//! Raster stage: half-space (edge function) triangle rasterizer working on one
//! framebuffer band. 4-bit sub-pixel precision, exact top-left fill rule,
//! perspective-correct color and texture coordinates, depth test, linear
//! fog, optional vision mask, textures (nearest, repeating, alpha cut-out).

use crate::framebuffer::Band;
use crate::palette::Palette;
use crate::light_shadow::{CubeShadow, MAX_LIGHT_SHADOWS};
use crate::pipeline::{BumpTri, FrameData, FrameParams, ScreenPoint, ScreenTri, ShadowTri, SHADOW_ATTRS, VisibilityMask, TRI_BAKED, TRI_BUMP, TRI_DOOR, TRI_FOG, TRI_SHADOW, TRI_TEX, TRI_VIS_PIXEL};
use crate::shadow::ShadowMap;
use rail_render::{Image, Sampler, TextureHandle};

const SUB_BITS: i64 = 4;
const SUB: i64 = 1 << SUB_BITS;
const SUB_F: f32 = SUB as f32;

/// Rasterize all primitives that touch `band`, then post-process it.
pub fn raster_band(frame: &FrameData, band: &mut Band, palette: Option<&Palette>) {
    let p = &frame.params;
    band.clear(p.clear_color);
    if band.rows() == 0 {
        return;
    }
    let (y0, y1) = (band.y0 as f32, band.y1 as f32);
    let no_vis = VisibilityMask {
        origin: Default::default(),
        dir: Default::default(),
        cos_half_angle: 0.0,
        range: 0.0,
        near_radius: 0.0,
        dim: 1.0,
    };
    let vis = p.visibility.unwrap_or(no_vis);
    for t in &frame.tris {
        if t.maxy < y0 || t.miny >= y1 {
            continue;
        }
        // Monomorphized inner loops: pay for fog / per-pixel vision /
        // texturing only where needed.
        let (tex, smp) = match frame.textures.as_deref() {
            Some(s) if t.flags & TRI_TEX != 0 => (s.get(TextureHandle(t.tex)), s.sampler(TextureHandle(t.tex))),
            _ => (None, Sampler::default()),
        };
        let sh = if t.flags & TRI_SHADOW != 0 { frame.shadow_tris.get(t.shadow as usize).filter(|_| frame.shadow.active || frame.light_maps.iter().any(|m| m.active)) } else { None };
        let map = &frame.shadow;
        let cubes = &frame.light_maps;
        let bump = match frame.textures.as_deref() {
            Some(s) if t.flags & TRI_BUMP != 0 => frame.bump_tris.get(t.bump as usize).and_then(|b| s.get(TextureHandle(b.tex)).filter(|i| i.w > 0 && i.h > 0).map(|i| (i, b))),
            _ => None,
        };
        macro_rules! go {
            ($($f:literal $v:literal $s:literal),*) => {
                match (t.flags & TRI_FOG != 0, t.flags & TRI_VIS_PIXEL != 0, sh.is_some()) {
                    $(($f, $v, $s) => match tex {
                        None => raster_tri::<$f, $v, false, $s>(t, band, p, &vis, &EMPTY, smp, sh, map, cubes, None),
                        Some(img) => raster_tri::<$f, $v, true, $s>(t, band, p, &vis, img, smp, sh, map, cubes, bump),
                    },)*
                }
            };
        }
        go!(false false false, true false false, false true false, true true false, false false true, true false true, false true true, true true true);
    }
    if let Some(sky) = &p.sky {
        crate::sky::fill(sky, band, p.width, p.height, frame.textures.as_deref(), &p.height_fog, p.eye);
    }
    for pt in &frame.points {
        raster_point(pt, band);
    }
    if let Some(tone) = &p.tone {
        let n = band.rows() * band.w;
        tone.apply_rows(&mut band.color[..n], band.w, band.y0, p.width, p.height);
    }
    if let Some(pal) = palette {
        pal.apply(band, p.dither);
    }
}

/// Float 0..1 to byte via the 1.5*2^23 trick: one add + mask instead of a
/// saturating float->int conversion.
#[inline(always)]
fn to_byte(c: f32) -> u32 {
    (c.clamp(0.0, 1.0) * 255.0 + 12_582_912.0).to_bits() & 0xff
}

#[inline]
fn top_left_bias(ax: i64, ay: i64, bx: i64, by: i64) -> i64 {
    let dx = bx - ax;
    let dy = by - ay;
    if (dy == 0 && dx > 0) || dy < 0 {
        0
    } else {
        -1
    }
}

const NA: usize = 10; // z, iw, r, g, b, wx, wz, u, v, height fog

/// 4×4 ordered-dither thresholds (0..255) for see-through surfaces.
const BAYER: [u8; 16] = [8, 136, 40, 168, 200, 72, 232, 104, 56, 184, 24, 152, 248, 120, 216, 88];

/// Stand-in image for untextured triangles (never sampled).
static EMPTY: Image = Image { w: 0, h: 0, px: Vec::new() };

/// Blend of the four texels around texel coordinate (x, y), 0..255 per channel.
#[inline]
fn bilinear(img: &Image, x: f32, y: f32, repeat: bool) -> (f32, f32, f32, f32) {
    let (w, h) = (img.w as i64, img.h as i64);
    let (fx, fy) = (x.floor(), y.floor());
    let (ax, ay) = (x - fx, y - fy);
    let wrap = |i: i64, n: i64| if repeat { i.rem_euclid(n) } else { i.clamp(0, n - 1) };
    let (x0, y0) = (wrap(fx as i64, w), wrap(fy as i64, h));
    let (x1, y1) = (wrap(fx as i64 + 1, w), wrap(fy as i64 + 1, h));
    let px = |x: i64, y: i64| img.px[(y * w + x) as usize];
    let (c00, c10, c01, c11) = (px(x0, y0), px(x1, y0), px(x0, y1), px(x1, y1));
    let ch = |sh: u32| {
        let f = |c: u32| ((c >> sh) & 0xff) as f32;
        let top = f(c00) + (f(c10) - f(c00)) * ax;
        let bot = f(c01) + (f(c11) - f(c01)) * ax;
        top + (bot - top) * ay
    };
    (ch(16), ch(8), ch(0), ch(24))
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn raster_tri<const FOG: bool, const VISION: bool, const TEX: bool, const SHADOW: bool>(t: &ScreenTri, band: &mut Band, p: &FrameParams, vis: &VisibilityMask, img: &Image, smp: Sampler, sh: Option<&ShadowTri>, map: &ShadowMap, cubes: &[CubeShadow; MAX_LIGHT_SHADOWS], bump: Option<(&Image, &BumpTri)>) {
    let v = &t.v;
    let baked = TEX && t.flags & TRI_BAKED != 0;
    let snap = |f: f32| (f * SUB_F).round() as i64;
    let (x0, y0) = (snap(v[0].x), snap(v[0].y));
    let (x1, y1) = (snap(v[1].x), snap(v[1].y));
    let (x2, y2) = (snap(v[2].x), snap(v[2].y));
    let area = (x1 - x0) * (y2 - y0) - (y1 - y0) * (x2 - x0);
    if area <= 0 {
        return;
    }

    let w = band.w as i64;
    let min_px = (x0.min(x1).min(x2) >> SUB_BITS).max(0);
    let max_px = (x0.max(x1).max(x2) >> SUB_BITS).min(w - 1);
    let min_py = (y0.min(y1).min(y2) >> SUB_BITS).max(band.y0 as i64);
    let max_py = (y0.max(y1).max(y2) >> SUB_BITS).min(band.y1 as i64 - 1);
    if min_px > max_px || min_py > max_py {
        return;
    }

    // Edge functions: e0 = v1->v2, e1 = v2->v0, e2 = v0->v1.
    let px = min_px * SUB + SUB / 2;
    let py = min_py * SUB + SUB / 2;
    let ef = |ax: i64, ay: i64, bx: i64, by: i64| (bx - ax) * (py - ay) - (by - ay) * (px - ax);
    let w0s = ef(x1, y1, x2, y2);
    let w1s = ef(x2, y2, x0, y0);
    let w2s = ef(x0, y0, x1, y1);
    let mut w0_row = w0s + top_left_bias(x1, y1, x2, y2);
    let mut w1_row = w1s + top_left_bias(x2, y2, x0, y0);
    let mut w2_row = w2s + top_left_bias(x0, y0, x1, y1);
    let (s0x, s0y) = (-(y2 - y1) * SUB, (x2 - x1) * SUB);
    let (s1x, s1y) = (-(y0 - y2) * SUB, (x0 - x2) * SUB);
    let (s2x, s2y) = (-(y1 - y0) * SUB, (x1 - x0) * SUB);

    // Attribute planes from barycentrics.
    let inv_area = 1.0 / area as f32;
    let b1 = w1s as f32 * inv_area;
    let b2 = w2s as f32 * inv_area;
    let b1dx = s1x as f32 * inv_area;
    let b1dy = s1y as f32 * inv_area;
    let b2dx = s2x as f32 * inv_area;
    let b2dy = s2y as f32 * inv_area;
    let at = |sv: &crate::pipeline::ScreenVert| [sv.z, sv.iw, sv.r, sv.g, sv.b, sv.wx, sv.wz, sv.u, sv.v, sv.f];
    // Height fog: its color, and the amount is stepped (attribute 9).
    let hfog = t.hfog != crate::pipeline::NO_FOG;
    let (hr, hg, hb) = (((t.hfog >> 16) & 0xff) as f32 / 255.0, ((t.hfog >> 8) & 0xff) as f32 / 255.0, (t.hfog & 0xff) as f32 / 255.0);
    let (a0, a1, a2) = (at(&v[0]), at(&v[1]), at(&v[2]));
    let mut row = [0.0f32; NA];
    let mut dx = [0.0f32; NA];
    let mut dy = [0.0f32; NA];
    let na = if TEX || hfog {
        NA
    } else if VISION {
        7
    } else {
        5
    };
    let (tw, th) = (img.w as f32, img.h as f32);
    let (tmax_x, tmax_y) = (img.w.saturating_sub(1) as usize, img.h.saturating_sub(1) as usize);
    let tstride = img.w as usize;
    let door = t.flags & TRI_DOOR != 0;
    let alpha = t.alpha;
    const INV255: f32 = 1.0 / 255.0;
    for k in 0..na {
        let d1 = a1[k] - a0[k];
        let d2 = a2[k] - a0[k];
        row[k] = a0[k] + d1 * b1 + d2 * b2;
        dx[k] = d1 * b1dx + d2 * b2dx;
        dy[k] = d1 * b1dy + d2 * b2dy;
    }

    // Shadow-map position and shadow scale, × 1/w (only with SHADOW).
    let (mut srow, mut sdx, mut sdy) = ([0.0f32; SHADOW_ATTRS], [0.0f32; SHADOW_ATTRS], [0.0f32; SHADOW_ATTRS]);
    // Attributes to step: the sun's, and the cubes' that are on.
    let ns = if cubes.iter().any(|c| c.active) { SHADOW_ATTRS } else { 4 };
    if SHADOW {
        if let Some(st) = sh {
            let (s0, s1, s2) = (st.v[0], st.v[1], st.v[2]);
            for k in 0..ns {
                let d1 = s1[k] - s0[k];
                let d2 = s2[k] - s0[k];
                srow[k] = s0[k] + d1 * b1 + d2 * b2;
                sdx[k] = d1 * b1dx + d2 * b2dx;
                sdy[k] = d1 * b1dy + d2 * b2dy;
            }
        }
    }

    let fog_range = (p.fog_end - p.fog_start).max(1e-3);
    let inv_fog = 1.0 / fog_range;
    let (fr, fg, fb) = (p.fog_color.x, p.fog_color.y, p.fog_color.z);
    let stride = band.w;
    let base_y = band.y0;
    let color = &mut band.color;
    let depth = &mut band.depth;

    for py in min_py..=max_py {
        let (mut e0, mut e1, mut e2) = (w0_row, w1_row, w2_row);
        let mut a = row;
        let mut sa = srow;
        let off = (py as usize - base_y) * stride;
        let crow = &mut color[off..off + stride];
        let drow = &mut depth[off..off + stride];
        let mut inside_seen = false;
        for x in min_px as usize..=max_px as usize {
            if (e0 | e1 | e2) >= 0 {
                inside_seen = true;
                let z = a[0];
                // See-through surfaces skip pixels in a dither pattern.
                if z < drow[x] && !(door && BAYER[(py as usize & 3) * 4 + (x & 3)] >= alpha) {
                    let wv = 1.0 / a[1];
                    // A texel with alpha < 50 % is a hole: no color, no depth.
                    let mut hole = false;
                    let mut r = a[2] * wv;
                    let mut g = a[3] * wv;
                    let mut b = a[4] * wv;
                    // Lightmapped: the share of light kept in sun shadow.
                    let mut share = -1.0f32;
                    if TEX {
                        let u = a[7] * wv;
                        let v = a[8] * wv;
                        let (u, v) = if smp.repeat { (u - u.floor(), v - v.floor()) } else { (u.clamp(0.0, 1.0), v.clamp(0.0, 1.0)) };
                        let (tr, tg, tb, ta) = if smp.linear {
                            bilinear(img, u * tw - 0.5, v * th - 0.5, smp.repeat)
                        } else {
                            let tx = ((u * tw) as usize).min(tmax_x);
                            let ty = ((v * th) as usize).min(tmax_y);
                            let texel = img.px[ty * tstride + tx];
                            (((texel >> 16) & 0xff) as f32, ((texel >> 8) & 0xff) as f32, (texel & 0xff) as f32, (texel >> 24) as f32)
                        };
                        if baked {
                            // (In the filmic look the texture is sRGB, like
                            // the colors this renderer lights as they are.)
                            share = ((ta * INV255) * 2.0 - 1.0).clamp(0.0, 1.0);
                        } else if ta < 128.0 {
                            hole = true;
                        }
                        r *= tr * INV255;
                        g *= tg * INV255;
                        b *= tb * INV255;
                        // Normal map: brighter where it faces the sun.
                        if let Some((nm, bt)) = bump {
                            let nx = ((u * nm.w as f32) as usize).min(nm.w as usize - 1);
                            let ny = ((v * nm.h as f32) as usize).min(nm.h as usize - 1);
                            let q = nm.px[ny * nm.w as usize + nx];
                            const K: f32 = 2.0 / 255.0;
                            let d = (((q >> 16) & 0xff) as f32 * K - 1.0) * bt.light[0] + (((q >> 8) & 0xff) as f32 * K - 1.0) * bt.light[1] + ((q & 0xff) as f32 * K - 1.0) * bt.light[2];
                            let f = (bt.k0 + bt.k1 * d.max(0.0)).clamp(0.0, 2.0);
                            r *= f;
                            g *= f;
                            b *= f;
                        }
                    }
                    if !hole {
                        drow[x] = z;
                        if SHADOW {
                            let mut k = 1.0f32;
                            if map.active {
                                let lit = map.light(sa[0] * wv, sa[1] * wv, sa[2] * wv);
                                if lit < 1.0 {
                                    // Shadow takes away the sun's share.
                                    let keep = if share >= 0.0 { share } else { sa[3] * wv };
                                    k = 1.0 - (1.0 - keep) * (1.0 - lit);
                                }
                            }
                            // And each shadowed omni/spot light's share.
                            for (i, cube) in cubes.iter().enumerate() {
                                let o = 4 + 4 * i;
                                let lk = sa[o + 3] * wv;
                                if cube.active && lk > 0.002 {
                                    let lit = cube.light(rail_math::Vec3::new(sa[o] * wv, sa[o + 1] * wv, sa[o + 2] * wv));
                                    k -= lk * (1.0 - lit);
                                }
                            }
                            if k < 1.0 {
                                let k = k.max(0.0);
                                r *= k;
                                g *= k;
                                b *= k;
                            }
                        }
                        if VISION {
                            let wx = a[5] * wv - vis.origin.x;
                            let wz = a[6] * wv - vis.origin.y;
                            let d2 = wx * wx + wz * wz;
                            let visible = d2 <= vis.near_radius * vis.near_radius
                                || (d2 <= vis.range * vis.range
                                    && wx * vis.dir.x + wz * vis.dir.y >= vis.cos_half_angle * d2.sqrt());
                            if !visible {
                                r *= vis.dim;
                                g *= vis.dim;
                                b *= vis.dim;
                            }
                        }
                        if hfog {
                            let f = (a[9] * wv).clamp(0.0, 1.0);
                            r += (hr - r) * f;
                            g += (hg - g) * f;
                            b += (hb - b) * f;
                        }
                        if FOG {
                            let f = ((wv - p.fog_start) * inv_fog).clamp(0.0, 1.0);
                            r += (fr - r) * f;
                            g += (fg - g) * f;
                            b += (fb - b) * f;
                        }
                        crow[x] = (to_byte(r) << 16) | (to_byte(g) << 8) | to_byte(b);
                    }
                }
            } else if inside_seen {
                break; // convex: once we leave, the rest of the row is outside
            }
            e0 += s0x;
            e1 += s1x;
            e2 += s2x;
            for k in 0..na {
                a[k] += dx[k];
            }
            if SHADOW {
                for k in 0..ns {
                    sa[k] += sdx[k];
                }
            }
        }
        if SHADOW {
            for k in 0..ns {
                srow[k] += sdy[k];
            }
        }
        w0_row += s0y;
        w1_row += s1y;
        w2_row += s2y;
        for k in 0..na {
            row[k] += dy[k];
        }
    }
}

fn raster_point(p: &ScreenPoint, band: &mut Band) {
    let x0 = ((p.x - p.half) as i32).max(0);
    let x1 = ((p.x + p.half) as i32).min(band.w as i32 - 1);
    let y0 = ((p.y - p.half) as i32).max(band.y0 as i32);
    let y1 = ((p.y + p.half) as i32).min(band.y1 as i32 - 1);
    if x0 > x1 || y0 > y1 {
        return;
    }
    for y in y0..=y1 {
        let off = (y as usize - band.y0) * band.w;
        for x in x0 as usize..=x1 as usize {
            if p.z < band.depth[off + x] {
                band.color[off + x] = p.color;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::*;
    use rail_math::{Mat4, Vec3};

    fn setup(w: usize, h: usize) -> (Framebuffer, Renderer, Mat4, Mat4) {
        let fb = Framebuffer::new(w, h, 3);
        let r = Renderer::new(RendererConfig::default());
        let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh(1.0, w as f32 / h as f32, 0.05, 100.0);
        (fb, r, view, proj)
    }

    fn params(w: usize, h: usize) -> FrameParams {
        FrameParams { width: w, height: h, clear_color: 0, fog_start: 1000.0, fog_end: 2000.0, ..Default::default() }
    }

    /// A 20 m ground and a 2 m box floating 1.5 m above it, seen from
    /// above at an angle; the sun straight overhead.
    fn shadow_scene(shadow: Option<crate::shadow::ShadowSettings>, sky: bool) -> Framebuffer {
        let (w, h) = (160, 120);
        let mut fb = Framebuffer::new(w, h, 3);
        let mut r = Renderer::new(RendererConfig::default());
        let view = Mat4::look_at_rh(Vec3::new(0.0, 8.0, 8.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh(1.0, w as f32 / h as f32, 0.1, 100.0);
        r.light_dir = Vec3::Y;
        r.light_color = Vec3::splat(0.8);
        r.ambient = Vec3::splat(0.2);
        r.shadow = shadow;
        let mut p = params(w, h);
        if sky {
            p.sky = Some(crate::sky::SkyDraw::new(
                crate::sky::SkyKind::Gradient { top: Vec3::new(0.0, 0.0, 1.0), horizon: Vec3::new(0.0, 1.0, 0.0), ground: Vec3::new(1.0, 0.0, 0.0) },
                1.0,
                &view,
                &proj,
                Vec3::Y,
                Vec3::ONE,
                0.0,
            ));
        }
        r.begin_frame(&view, &proj, p);
        let ground = Mesh::grid(20.0, 20.0, 4, 4, Vec3::ONE);
        r.draw_mesh(&ground, &Mat4::IDENTITY, Vec3::ONE, Shading::Flat);
        let cube = Mesh::color_cube(1.0);
        r.draw_mesh(&cube, &Mat4::translation(Vec3::new(0.0, 2.5, 0.0)), Vec3::ONE, Shading::Flat);
        r.flush(&mut fb);
        fb
    }

    #[test]
    fn lightmapped_surfaces_show_the_baked_light_and_moving_shadows_take_the_sun_share() {
        use rail_render::{Image, Surface, TextureStore};
        use std::sync::Arc;
        let (w, h) = (160, 120);
        let mut fb = Framebuffer::new(w, h, 3);
        let mut r = Renderer::new(RendererConfig::default());
        let view = Mat4::look_at_rh(Vec3::new(0.0, 8.0, 8.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh(1.0, w as f32 / h as f32, 0.1, 100.0);
        r.light_dir = Vec3::Y;
        r.light_color = Vec3::splat(0.8);
        r.ambient = Vec3::splat(0.2);
        r.shadow = Some(crate::shadow::ShadowSettings { size: 512, distance: 30.0 });
        // Baked light 0.8 everywhere (stored as 0.4). Left half: the bake
        // saw no sun there (all of it stays in shadow); right half: a
        // quarter of it is not the sun's.
        let mut img = Image::new(2, 1, 0);
        img.px[0] = 0xff66_6666;
        img.px[1] = (160u32 << 24) | 0x0066_6666;
        let mut store = TextureStore::new();
        let tex = store.add(img);
        r.set_textures(Some(Arc::new(store)));
        r.begin_frame(&view, &proj, params(w, h));
        let ground = Mesh::grid(20.0, 20.0, 4, 4, Vec3::splat(0.3));
        r.draw_mesh_surface(&ground, &Mat4::IDENTITY, Vec3::ONE, Shading::Baked, &Surface { texture: Some(tex), ..Surface::PLAIN });
        // A moving box overhead (not baked) casts a sun shadow on it.
        r.draw_mesh(&Mesh::color_cube(1.0), &Mat4::translation(Vec3::new(0.0, 2.5, 0.0)), Vec3::ONE, Shading::Flat);
        r.flush(&mut fb);
        let at = |p: Vec3| {
            let c = (proj * view).mul_vec4(p.extend(1.0));
            let (x, y) = (((c.x / c.w * 0.5 + 0.5) * w as f32) as usize, ((0.5 - c.y / c.w * 0.5) * h as f32) as usize);
            (fb.pixel(x, y) >> 8) & 255
        };
        // In the open: the baked light, both halves (0.4 × 2 = 0.8 → 204).
        assert!((at(Vec3::new(-6.0, 0.0, 4.0)) as i32 - 204).abs() <= 3, "{}", at(Vec3::new(-6.0, 0.0, 4.0)));
        assert!((at(Vec3::new(6.0, 0.0, 4.0)) as i32 - 204).abs() <= 3, "{}", at(Vec3::new(6.0, 0.0, 4.0)));
        // In the box's shadow: the left half keeps everything (the bake had
        // no sun there), the right keeps its quarter.
        assert!((at(Vec3::new(-0.5, 0.0, 0.0)) as i32 - 204).abs() <= 3, "{}", at(Vec3::new(-0.5, 0.0, 0.0)));
        let right = at(Vec3::new(0.5, 0.0, 0.0)) as i32;
        assert!((right - 51).abs() <= 8, "a quarter of 204: {right}");
    }

    /// Ground and a box 2.5 m up, lit only by one omni or spot light
    /// 5 m up (with Shadow on); green of the ground under the box and
    /// 3 m beside it.
    fn light_shadow_scene(spot: bool, on: bool) -> (u32, u32) {
        let (w, h) = (160, 120);
        let mut fb = Framebuffer::new(w, h, 3);
        let mut r = Renderer::new(RendererConfig::default());
        let view = Mat4::look_at_rh(Vec3::new(0.0, 8.0, 8.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh(1.0, w as f32 / h as f32, 0.1, 100.0);
        r.light_color = Vec3::ZERO;
        r.ambient = Vec3::splat(0.1);
        r.light_shadows = on;
        let pos = Vec3::new(0.0, 5.0, 0.0);
        let l = if spot { rail_render::LocalLight::spot(pos, -Vec3::Y, Vec3::splat(2.0), 15.0, 50.0) } else { rail_render::LocalLight::omni(pos, Vec3::splat(2.0), 15.0) };
        r.local_lights.push(rail_render::LocalLight { shadow: true, ..l }, Vec3::ZERO);
        // Three frames: the cube is redrawn every second one, and the last
        // uses the one kept from the frame before.
        for _ in 0..3 {
            r.begin_frame(&view, &proj, params(w, h));
            r.draw_mesh(&Mesh::grid(20.0, 20.0, 8, 8, Vec3::ONE), &Mat4::IDENTITY, Vec3::ONE, Shading::Flat);
            r.draw_mesh(&Mesh::color_cube(0.5), &Mat4::translation(Vec3::new(0.0, 2.5, 0.0)), Vec3::ONE, Shading::Flat);
            r.flush(&mut fb);
        }
        let at = |p: Vec3| {
            let c = (proj * view).mul_vec4(p.extend(1.0));
            let (x, y) = (((c.x / c.w * 0.5 + 0.5) * w as f32) as usize, ((0.5 - c.y / c.w * 0.5) * h as f32) as usize);
            (fb.pixel(x, y) >> 8) & 255
        };
        (at(Vec3::new(0.0, 0.0, 0.3)), at(Vec3::new(3.0, 0.0, 0.3)))
    }

    #[test]
    fn omni_and_spot_lights_cast_shadows_when_asked() {
        for spot in [false, true] {
            let (under, beside) = light_shadow_scene(spot, true);
            assert!(under < 50 && beside > 120, "spot {spot}: under {under}, beside {beside}");
            // Off (the default): the box casts none from the light.
            let (under, beside) = light_shadow_scene(spot, false);
            assert!(under > beside, "spot {spot}: under {under}, beside {beside}");
        }
    }

    #[test]
    fn surfaces_that_cast_no_shadow_leave_the_ground_lit() {
        let lum = |c: u32| ((c >> 16) & 255) + ((c >> 8) & 255) + (c & 255);
        let (w, h) = (160, 120);
        let mut fb = Framebuffer::new(w, h, 3);
        let mut r = Renderer::new(RendererConfig::default());
        let view = Mat4::look_at_rh(Vec3::new(0.0, 8.0, 8.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh(1.0, w as f32 / h as f32, 0.1, 100.0);
        r.light_dir = Vec3::Y;
        r.light_color = Vec3::splat(0.8);
        r.ambient = Vec3::splat(0.2);
        r.shadow = Some(crate::shadow::ShadowSettings { size: 512, distance: 30.0 });
        r.begin_frame(&view, &proj, params(w, h));
        r.draw_mesh(&Mesh::grid(20.0, 20.0, 4, 4, Vec3::ONE), &Mat4::IDENTITY, Vec3::ONE, Shading::Flat);
        let no_cast = rail_render::Surface { cast_shadow: false, ..rail_render::Surface::PLAIN };
        r.draw_mesh_surface(&Mesh::color_cube(1.0), &Mat4::translation(Vec3::new(0.0, 2.5, 0.0)), Vec3::ONE, Shading::Unlit, &no_cast);
        r.flush(&mut fb);
        let c = (proj * view).mul_vec4(Vec3::ZERO.extend(1.0));
        let under = (((c.x / c.w * 0.5 + 0.5) * w as f32) as usize, ((0.5 - c.y / c.w * 0.5) * h as f32) as usize);
        let c = (proj * view).mul_vec4(Vec3::new(4.0, 0.0, 3.0).extend(1.0));
        let beside = (((c.x / c.w * 0.5 + 0.5) * w as f32) as usize, ((0.5 - c.y / c.w * 0.5) * h as f32) as usize);
        assert_eq!(lum(fb.pixel(under.0, under.1)), lum(fb.pixel(beside.0, beside.1)), "no shadow under it");
    }

    #[test]
    fn the_sun_casts_shadows() {
        let lum = |c: u32| ((c >> 16) & 255) + ((c >> 8) & 255) + (c & 255);
        // Where the origin and a ground point 6 m to the side land on screen.
        let (w, h) = (160.0f32, 120.0f32);
        let view = Mat4::look_at_rh(Vec3::new(0.0, 8.0, 8.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh(1.0, w / h, 0.1, 100.0);
        let px = |p: Vec3| {
            let c = (proj * view).mul_vec4(p.extend(1.0));
            (((c.x / c.w * 0.5 + 0.5) * w) as usize, ((0.5 - c.y / c.w * 0.5) * h) as usize)
        };
        let under = px(Vec3::new(0.0, 0.0, 0.0));
        let beside = px(Vec3::new(4.0, 0.0, 3.0));
        let off = shadow_scene(None, false);
        let on = shadow_scene(Some(crate::shadow::ShadowSettings { size: 512, distance: 30.0 }), false);
        let (a, b) = (lum(on.pixel(under.0, under.1)), lum(on.pixel(beside.0, beside.1)));
        // Only the ambient part stays in the shadow: 0.2 of 1.0.
        assert!(a * 4 < b, "shadow {a} vs lit {b}");
        assert_eq!(on.pixel(beside.0, beside.1), off.pixel(beside.0, beside.1), "lit ground is unchanged");
        assert_eq!(lum(off.pixel(under.0, under.1)), b, "no shadow without the setting");
        // The box's top (facing the sun) is not shadowed by itself.
        let top = px(Vec3::new(0.0, 3.5, 0.0));
        assert_eq!(on.pixel(top.0, top.1), off.pixel(top.0, top.1));
    }

    #[test]
    fn the_sky_fills_what_geometry_leaves() {
        let fb = shadow_scene(None, true);
        // The camera looks down 45° (fov 1 rad): the top row is still ~16°
        // below the horizon and past the 20 m ground: the sky's ground color.
        let top = fb.pixel(80, 0);
        assert_eq!(top, 0xff0000, "{top:06x}");
        assert_eq!(fb.pixel(80, 60), shadow_scene(None, false).pixel(80, 60));
    }

    #[test]
    fn cube_covers_center_and_not_corners() {
        let (mut fb, mut r, view, proj) = setup(64, 48);
        r.begin_frame(&view, &proj, params(64, 48));
        r.draw_mesh(&Mesh::color_cube(0.5), &Mat4::IDENTITY, Vec3::ONE, Shading::Unlit);
        r.flush(&mut fb);
        assert_ne!(fb.pixel(32, 24), 0);
        assert_eq!(fb.pixel(0, 0), 0);
        // Exactly the +Z face is visible (6 faces in, 2 tris out after culling).
        assert_eq!(r.stats.tris_out, 2);
        assert_eq!(r.stats.tris_backface, 10); // 4 sides + back face
    }

    #[test]
    fn linear_filter_blends_and_clamp_stretches_edges() {
        use rail_render::{Image, Sampler, Surface, TextureStore};
        use std::sync::Arc;
        // 2×1 texture: black | white.
        let mut img = Image::new(2, 1, 0xff00_0000);
        img.set(1, 0, 0xffff_ffff);
        let mut store = TextureStore::new();
        let tex = store.add(img);
        let mut m = Mesh::new();
        m.push_quad(Vec3::new(-1.0, -1.0, 0.5), Vec3::new(1.0, -1.0, 0.5), Vec3::new(1.0, 1.0, 0.5), Vec3::new(-1.0, 1.0, 0.5), Vec3::ONE);
        let (mut fb, mut r, _, _) = setup(40, 8);
        let p = params(40, 8);
        r.cull_backfaces = false;
        let mut row = |store: &TextureStore, scale: f32| {
            r.set_textures(Some(Arc::new(store.clone())));
            r.begin_frame(&Mat4::IDENTITY, &Mat4::IDENTITY, p);
            r.draw_mesh_surface(&m, &Mat4::IDENTITY, Vec3::ONE, Shading::Unlit, &Surface { texture: Some(tex), uv_scale: rail_math::Vec2::new(scale, 1.0), ..Surface::PLAIN });
            r.flush(&mut fb);
            (0..40).map(|x| fb.pixel(x, 4) & 0xff).collect::<Vec<u32>>()
        };
        // Nearest: two hard halves.
        let near = row(&store, 1.0);
        assert_eq!((near[5], near[15], near[25], near[35]), (0, 0, 255, 255));
        // Linear + clamp: a smooth ramp in the middle, solid at the edges.
        store.set_sampler(tex, Sampler { linear: true, repeat: false });
        let lin = row(&store, 1.0);
        assert_eq!((lin[1], lin[38]), (0, 255));
        assert!((100..156).contains(&lin[20]), "middle is grey: {}", lin[20]);
        assert!(lin.windows(2).all(|w| w[0] <= w[1]), "ramp only goes up: {lin:?}");
        // Clamp: uv beyond 1 keeps the last texel; repeat would tile.
        let clamped = row(&store, 2.0);
        assert!(clamped[30..].iter().all(|&c| c == 255), "{clamped:?}");
        store.set_sampler(tex, Sampler { linear: false, repeat: true });
        let tiled = row(&store, 2.0);
        assert_eq!((tiled[22], tiled[32]), (0, 255));
    }

    #[test]
    fn textures_are_sampled_and_cut_out() {
        use rail_render::{Image, TextureStore};
        use std::sync::Arc;
        // 2×2 texture: red, green / blue, transparent.
        let mut img = Image::new(2, 2, 0);
        img.set(0, 0, 0xffff_0000);
        img.set(1, 0, 0xff00_ff00);
        img.set(0, 1, 0xff00_00ff);
        img.set(1, 1, 0x0000_0000);
        let mut store = TextureStore::new();
        let tex = store.add(img);
        let (mut fb, mut r, _, _) = setup(40, 40);
        r.set_textures(Some(Arc::new(store)));
        let mut p = params(40, 40);
        p.clear_color = 0x0011_2233;
        r.begin_frame(&Mat4::IDENTITY, &Mat4::IDENTITY, p);
        r.cull_backfaces = false;
        // A full-screen quad: uv (0,0) at the top-left of the screen.
        let mut m = Mesh::new();
        m.push_quad(Vec3::new(-1.0, -1.0, 0.5), Vec3::new(1.0, -1.0, 0.5), Vec3::new(1.0, 1.0, 0.5), Vec3::new(-1.0, 1.0, 0.5), Vec3::ONE);
        // Behind it: a white quad that shows through the hole.
        let mut back = Mesh::new();
        back.push_quad(Vec3::new(-1.0, -1.0, 0.9), Vec3::new(1.0, -1.0, 0.9), Vec3::new(1.0, 1.0, 0.9), Vec3::new(-1.0, 1.0, 0.9), Vec3::ONE);
        r.draw_mesh_textured(&m, &Mat4::IDENTITY, Vec3::ONE, Shading::Unlit, Some(tex));
        r.draw_mesh(&back, &Mat4::IDENTITY, Vec3::ONE, Shading::Unlit);
        r.flush(&mut fb);
        assert_eq!(fb.pixel(10, 10), 0xff0000, "top-left texel");
        assert_eq!(fb.pixel(30, 10), 0x00ff00, "top-right texel");
        assert_eq!(fb.pixel(10, 30), 0x0000ff, "bottom-left texel");
        assert_eq!(fb.pixel(30, 30), 0xffffff, "the transparent texel is a hole: the back quad shows");
        assert_eq!(r.stats.tris_out, 4);
        // Without a texture store the same call draws plain color.
        r.set_textures(None);
        r.begin_frame(&Mat4::IDENTITY, &Mat4::IDENTITY, p);
        r.draw_mesh_textured(&m, &Mat4::IDENTITY, Vec3::new(0.5, 0.5, 0.5), Shading::Unlit, Some(tex));
        r.flush(&mut fb);
        assert_eq!(fb.pixel(30, 30), 0x808080);
    }

    #[test]
    fn surfaces_emission_opacity_and_highlights() {
        use rail_render::Surface;
        let quad = |z: f32| {
            let mut m = Mesh::new();
            m.push_quad(Vec3::new(-1.0, -1.0, z), Vec3::new(1.0, -1.0, z), Vec3::new(1.0, 1.0, z), Vec3::new(-1.0, 1.0, z), Vec3::ONE);
            m
        };
        let (mut fb, mut r, _, _) = setup(32, 32);
        let p = params(32, 32);
        // Emission: added after lighting, even for a black surface.
        r.begin_frame(&Mat4::IDENTITY, &Mat4::IDENTITY, p);
        r.draw_mesh_surface(&quad(0.5), &Mat4::IDENTITY, Vec3::ZERO, Shading::Unlit, &Surface { emission: Vec3::new(0.0, 1.0, 0.0), ..Surface::PLAIN });
        r.flush(&mut fb);
        assert_eq!(fb.pixel(16, 16), 0x00ff00);
        // Opacity 50 %: about half of the pixels show the surface, the rest the background.
        r.begin_frame(&Mat4::IDENTITY, &Mat4::IDENTITY, p);
        r.draw_mesh_surface(&quad(0.5), &Mat4::IDENTITY, Vec3::ONE, Shading::Unlit, &Surface { opacity: 0.5, ..Surface::PLAIN });
        r.flush(&mut fb);
        let drawn = (0..32).flat_map(|y| (0..32).map(move |x| (x, y))).filter(|&(x, y)| fb.pixel(x, y) == 0xffffff).count();
        assert!((480..=544).contains(&drawn), "{drawn} of 1024");
        // Opacity 0: nothing at all.
        r.begin_frame(&Mat4::IDENTITY, &Mat4::IDENTITY, p);
        r.draw_mesh_surface(&quad(0.5), &Mat4::IDENTITY, Vec3::ONE, Shading::Unlit, &Surface { opacity: 0.0, ..Surface::PLAIN });
        assert_eq!(r.stats.tris_out, 0);
        // A smooth surface facing the light and the camera is brighter than a matte one.
        let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh(1.0, 1.0, 0.05, 100.0);
        r.light_dir = Vec3::new(0.0, 0.0, 1.0);
        let center = |r: &mut Renderer, fb: &mut Framebuffer, s: Surface| {
            r.begin_frame(&view, &proj, p);
            r.draw_mesh_surface(&quad(0.0), &Mat4::IDENTITY, Vec3::splat(0.5), Shading::Flat, &s);
            r.flush(fb);
            fb.pixel(16, 16) & 0xff
        };
        let matte = center(&mut r, &mut fb, Surface::PLAIN);
        let shiny = center(&mut r, &mut fb, Surface { roughness: 0.1, ..Surface::PLAIN });
        let metal = center(&mut r, &mut fb, Surface { roughness: 0.1, metallic: 1.0, ..Surface::PLAIN });
        assert!(shiny > matte + 40, "highlight: {matte} -> {shiny}");
        assert!(metal < shiny, "metal: darker diffuse, highlight tinted by the color: {metal} vs {shiny}");
    }

    #[test]
    fn normal_maps_light_the_pixels_facing_the_sun() {
        use rail_render::{Image, Surface, TextureStore};
        let mut quad = Mesh::new();
        quad.push_quad(Vec3::new(-1.0, -1.0, 0.0), Vec3::new(1.0, -1.0, 0.0), Vec3::new(1.0, 1.0, 0.0), Vec3::new(-1.0, 1.0, 0.0), Vec3::ONE);
        let (mut fb, mut r, _, _) = setup(32, 32);
        let p = params(32, 32);
        let mut store = TextureStore::new();
        let white = store.add(Image::new(2, 2, 0xffff_ffff));
        // Tilted toward +x (red high), and toward -x.
        let east = store.add(Image::new(2, 2, 0xffe0_80b0));
        let west = store.add(Image::new(2, 2, 0xff20_80b0));
        r.set_textures(Some(std::sync::Arc::new(store)));
        let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh(1.0, 1.0, 0.05, 100.0);
        r.light_dir = Vec3::new(0.8, 0.0, 0.6);
        r.ambient = Vec3::splat(0.1);
        let center = |r: &mut Renderer, fb: &mut Framebuffer, s: Surface| {
            r.begin_frame(&view, &proj, p);
            r.draw_mesh_surface(&quad, &Mat4::IDENTITY, Vec3::splat(0.6), Shading::Flat, &s);
            r.flush(fb);
            fb.pixel(16, 16) & 0xff
        };
        let flat = center(&mut r, &mut fb, Surface { texture: Some(white), ..Surface::PLAIN });
        let toward = center(&mut r, &mut fb, Surface { texture: Some(white), normal_texture: Some(east), ..Surface::PLAIN });
        let away = center(&mut r, &mut fb, Surface { texture: Some(white), normal_texture: Some(west), ..Surface::PLAIN });
        let off = center(&mut r, &mut fb, Surface { texture: Some(white), normal_texture: Some(east), normal_scale: 0.0, ..Surface::PLAIN });
        assert!(toward > flat + 15 && away + 15 < flat, "{away} < {flat} < {toward}");
        assert_eq!(off, flat, "strength 0: flat");
        // Untextured surfaces ignore it (no coordinates are stepped).
        let plain = center(&mut r, &mut fb, Surface { normal_texture: Some(east), ..Surface::PLAIN });
        assert_eq!(plain, center(&mut r, &mut fb, Surface::PLAIN));
    }

    #[test]
    fn height_fog_hides_far_ground_and_the_horizon() {
        use rail_render::HeightFog;
        let (mut fb, mut r, _, _) = setup(64, 64);
        let view = Mat4::look_at_rh(Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 1.0, -10.0), Vec3::Y);
        let proj = Mat4::perspective_rh(1.0, 1.0, 0.1, 500.0);
        let sky = crate::sky::SkyDraw::new(rail_render::SkyKind::Gradient { top: Vec3::new(0.0, 0.0, 1.0), horizon: Vec3::new(0.0, 0.0, 1.0), ground: Vec3::new(0.0, 0.0, 1.0) }, 1.0, &view, &proj, Vec3::Y, Vec3::ONE, 0.0);
        let fog = HeightFog { color: Vec3::new(0.0, 1.0, 0.0), density: 0.08, height: 0.0, falloff: 0.5, start: 1.0, sun_scatter: 0.0, volumetric: 0.0 };
        let p = FrameParams { sky: Some(sky), height_fog: fog, ..params(64, 64) };
        r.begin_frame(&view, &proj, p);
        // A red wall near on the left, a big one 80 m away on the right.
        let near = Mesh::cuboid(Vec3::new(0.3, 0.3, 0.1), Vec3::new(1.0, 0.0, 0.0));
        let far = Mesh::cuboid(Vec3::new(30.0, 5.0, 0.5), Vec3::new(1.0, 0.0, 0.0));
        r.draw_mesh(&near, &Mat4::translation(Vec3::new(-0.75, 1.0, -2.0)), Vec3::ONE, Shading::Unlit);
        r.draw_mesh(&far, &Mat4::translation(Vec3::new(30.0, 1.0, -80.0)), Vec3::ONE, Shading::Unlit);
        r.flush(&mut fb);
        let c = |x: usize, y: usize| { let p = fb.pixel(x, y); [(p >> 16) & 255, (p >> 8) & 255, p & 255] };
        let (n, f, hz, up) = (c(10, 32), c(56, 33), c(32, 32), c(32, 2));
        assert!(n[0] > 150 && n[1] < 100, "near stays red: {n:?}");
        assert!(f[1] > 150 && f[0] < 100, "far is in the fog: {f:?}");
        assert!(hz[1] > 200 && hz[2] < 60, "the horizon is fog: {hz:?}");
        assert!(up[2] > up[1], "up: more sky: {up:?}");
    }

    #[test]
    fn double_sided_and_wind() {
        use rail_render::Surface;
        // Inside a box: its faces point away, so only a double-sided one shows.
        let (mut fb, mut r, _, proj) = setup(32, 32);
        let view = Mat4::look_at_rh(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0), Vec3::Y);
        let room = Mesh::cuboid(Vec3::splat(2.0), Vec3::new(1.0, 0.0, 0.0));
        for (two, seen) in [(false, false), (true, true)] {
            r.begin_frame(&view, &proj, params(32, 32));
            r.draw_mesh_surface(&room, &Mat4::IDENTITY, Vec3::ONE, Shading::Unlit, &Surface { double_sided: two, ..Surface::PLAIN });
            r.flush(&mut fb);
            assert_eq!(fb.pixel(16, 16) != 0, seen, "double-sided {two}");
        }
        // A pole: wind blowing toward -X moves its top left, the bottom stays.
        let view = Mat4::look_at_rh(Vec3::new(0.0, 1.0, 4.0), Vec3::new(0.0, 1.0, 0.0), Vec3::Y);
        let pole = Mesh::cuboid(Vec3::new(0.1, 1.0, 0.1), Vec3::new(1.0, 0.0, 0.0));
        let red_middle = |fb: &Framebuffer, y: usize| {
            let xs: Vec<usize> = (0..64).filter(|&x| (fb.pixel(x, y) >> 16) & 255 > 128).collect();
            xs.iter().sum::<usize>() as f32 / xs.len().max(1) as f32
        };
        let mut at = [[0.0; 2]; 2];
        for (k, strength) in [0.0, 2.0].into_iter().enumerate() {
            let (mut fb, mut r, _, proj) = setup(64, 64);
            let p = FrameParams { wind: rail_render::Wind { direction: 90.0, strength, speed: 1.0 }, time: 0.0, ..params(64, 64) };
            r.begin_frame(&view, &proj, p);
            r.draw_mesh_surface(&pole, &Mat4::translation(Vec3::new(0.0, 1.0, 0.0)), Vec3::ONE, Shading::Unlit, &Surface { wind: 1.0, ..Surface::PLAIN });
            r.flush(&mut fb);
            at[k] = [red_middle(&fb, 20), red_middle(&fb, 50)];
        }
        assert!(at[1][0] < at[0][0] - 4.0, "the top sways: {at:?}");
        assert!((at[1][1] - at[0][1]).abs() < (at[1][0] - at[0][0]).abs() / 4.0, "the bottom stays: {at:?}");
    }

    #[test]
    fn depth_test_nearest_wins() {
        let (mut fb, mut r, view, proj) = setup(32, 32);
        r.begin_frame(&view, &proj, params(32, 32));
        let far = Mesh::cuboid(Vec3::splat(0.5), Vec3::new(0.0, 0.0, 1.0));
        let near = Mesh::cuboid(Vec3::splat(0.2), Vec3::new(1.0, 0.0, 0.0));
        // Draw near first, then far: depth test must keep near.
        r.draw_mesh(&near, &Mat4::translation(Vec3::new(0.0, 0.0, 1.0)), Vec3::ONE, Shading::Unlit);
        r.draw_mesh(&far, &Mat4::IDENTITY, Vec3::ONE, Shading::Unlit);
        r.flush(&mut fb);
        assert_eq!(fb.pixel(16, 16) >> 16 & 0xff, 255);
    }

    #[test]
    fn near_plane_clipping_keeps_visible_part() {
        // Camera inside a big floor quad: geometry crosses the near plane.
        let (mut fb, mut r, _, proj) = setup(64, 64);
        let view = Mat4::look_at_rh(Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.5, -1.0), Vec3::Y);
        r.begin_frame(&view, &proj, params(64, 64));
        let floor = Mesh::grid(200.0, 200.0, 1, 1, Vec3::new(0.0, 1.0, 0.0));
        r.draw_mesh(&floor, &Mat4::IDENTITY, Vec3::ONE, Shading::Unlit);
        r.flush(&mut fb);
        assert!(r.stats.tris_clipped > 0, "{:?}", r.stats);
        assert_ne!(fb.pixel(32, 63), 0, "floor visible at bottom of screen");
        assert_eq!(fb.pixel(32, 0), 0, "sky at top");
        for y in 0..64 {
            for x in 0..64 {
                assert!(fb.depth_at(x, y) >= 0.0);
            }
        }
    }

    #[test]
    fn shared_edges_have_no_gaps_or_overdraw() {
        // Two triangles of a full-screen quad: every pixel drawn exactly once.
        let (mut fb, mut r, _, _) = setup(37, 23);
        let view = Mat4::IDENTITY;
        let proj = Mat4::IDENTITY;
        let mut p = params(37, 23);
        p.clear_color = 0;
        r.begin_frame(&view, &proj, p);
        r.cull_backfaces = false;
        let q = [
            Vec3::new(-1.0, -1.0, 0.5),
            Vec3::new(1.0, -1.0, 0.5),
            Vec3::new(1.0, 1.0, 0.5),
            Vec3::new(-1.0, 1.0, 0.5),
        ];
        r.draw_quad(q, Vec3::ONE, true);
        r.flush(&mut fb);
        for y in 0..23 {
            for x in 0..37 {
                assert_eq!(fb.pixel(x, y), 0xffffff, "gap at {x},{y}");
            }
        }
    }

    #[test]
    fn triangle_classification_matches_per_pixel_reference() {
        let render = |reference: bool| {
            let (mut fb, mut r, _, proj) = setup(160, 90);
            r.reference_shading = reference;
            let view = Mat4::look_at_rh(Vec3::new(0.0, 18.0, 8.0), Vec3::ZERO, Vec3::Y);
            let vision = VisibilityMask {
                origin: rail_math::Vec2::new(1.0, -2.0),
                dir: rail_math::Vec2::new(0.6, -0.8),
                cos_half_angle: 50f32.to_radians().cos(),
                range: 12.0,
                near_radius: 2.5,
                dim: 0.3,
            };
            let p = FrameParams { width: 160, height: 90, clear_color: 0, fog_start: 19.0, fog_end: 40.0, visibility: Some(vision), ..Default::default() };
            r.begin_frame(&view, &proj, p);
            r.draw_mesh(&Mesh::grid(60.0, 60.0, 30, 30, Vec3::splat(0.6)), &Mat4::IDENTITY, Vec3::ONE, Shading::Vertex);
            for i in 0..20 {
                let a = i as f32 * 0.7;
                let m = Mat4::translation(Vec3::new(a.cos() * (3.0 + i as f32), 1.0, a.sin() * (3.0 + i as f32)));
                r.draw_mesh(&Mesh::color_cube(0.8), &m, Vec3::ONE, Shading::Flat);
            }
            r.flush(&mut fb);
            (0..90).flat_map(|y| (0..160).map(move |x| (x, y))).map(|(x, y)| fb.pixel(x, y)).collect::<Vec<u32>>()
        };
        let fast = render(false);
        let reference = render(true);
        let diff = fast
            .iter()
            .zip(&reference)
            .filter(|(a, b)| {
                let d = |s: u32| ((**a >> s & 0xff) as i32 - (**b >> s & 0xff) as i32).abs();
                d(0) > 1 || d(8) > 1 || d(16) > 1
            })
            .count();
        assert!(diff <= 2, "{diff} pixels differ");
    }

    #[test]
    fn resolution_change_does_not_reallocate() {
        let (mut fb, mut r, view, proj) = setup(128, 96);
        let caps: Vec<usize> = fb.bands().iter().map(|b| b.lock().unwrap().color.capacity()).collect();
        for (w, h) in [(64, 48), (96, 72), (128, 96)] {
            fb.set_size(w, h);
            r.begin_frame(&view, &proj, params(w, h));
            r.draw_mesh(&Mesh::color_cube(0.5), &Mat4::IDENTITY, Vec3::ONE, Shading::Flat);
            r.flush(&mut fb);
        }
        let after: Vec<usize> = fb.bands().iter().map(|b| b.lock().unwrap().color.capacity()).collect();
        assert_eq!(caps, after);
    }
}
