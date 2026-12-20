//! Drawing in-game UI onto a `0x00RRGGBB` image: rectangles with rounded
//! corners and borders, images, and text with an SDF font. Edges are
//! anti-aliased; colors are RGBA 0..1 (alpha blends with what is below).

use crate::font::SdfFont;
use rail_math::Vec4;
use rail_render::Image;

pub struct UiCanvas<'a> {
    px: &'a mut [u32],
    pub w: usize,
    pub h: usize,
    /// Drawing stays inside (x0, y0, x1, y1).
    clip: (i32, i32, i32, i32),
    /// Recording quads for the GPU instead of drawing pixels.
    rec: Option<&'a mut rail_render::Draw2DList>,
}

/// `src` over `dst`. The top byte of a pixel is its transparency (0:
/// opaque, as every image drawn on; 255: nothing there yet, on a layer that
/// goes over a GPU's 3D image) with the color already multiplied in, so
/// the same formula draws on both. See `rail_render::LAYER_CLEAR`.
#[inline]
fn blend(dst: u32, r: f32, g: f32, b: f32, a: f32) -> u32 {
    if a >= 0.999 {
        return ((r.clamp(0.0, 1.0) * 255.0) as u32) << 16 | ((g.clamp(0.0, 1.0) * 255.0) as u32) << 8 | (b.clamp(0.0, 1.0) * 255.0) as u32;
    }
    let ch = |s: u32, c: f32| {
        let d = (s & 0xff) as f32 / 255.0;
        ((d + (c.clamp(0.0, 1.0) - d) * a) * 255.0 + 0.5) as u32
    };
    let t = ((dst >> 24) as f32 * (1.0 - a.max(0.0)) + 0.5) as u32;
    t << 24 | ch(dst >> 16, r) << 16 | ch(dst >> 8, g) << 8 | ch(dst, b)
}

/// Signed distance from (px, py) to a rounded box (centre, half size, radius).
#[inline]
fn round_box(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - hx + r;
    let qy = (py - cy).abs() - hy + r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

impl<'a> UiCanvas<'a> {
    pub fn new(px: &'a mut [u32], w: usize, h: usize) -> Self {
        let n = (w * h).min(px.len());
        UiCanvas { px: &mut px[..n], w, h, clip: (0, 0, w as i32, h as i32), rec: None }
    }

    /// A canvas that records GPU quads into `list` (a `w × h` frame) instead
    /// of drawing: the same calls, drawn later by the GPU.
    pub fn recording(list: &'a mut rail_render::Draw2DList, w: usize, h: usize) -> Self {
        UiCanvas { px: &mut [], w, h, clip: (0, 0, w as i32, h as i32), rec: Some(list) }
    }

    fn clip_f(&self) -> [f32; 4] {
        [self.clip.0 as f32, self.clip.1 as f32, self.clip.2 as f32, self.clip.3 as f32]
    }

    fn record_box(&mut self, x: f32, y: f32, w: f32, h: f32, kind: rail_render::QuadKind, radius: f32, border: f32, color: Vec4) {
        let clip = self.clip_f();
        if let Some(rec) = self.rec.as_deref_mut() {
            rec.push(rail_render::Quad2D {
                center: rail_math::Vec2::new(x + w * 0.5, y + h * 0.5),
                half: rail_math::Vec2::new(w * 0.5, h * 0.5),
                rot: 0.0,
                kind,
                tex: rail_render::QuadTex::None,
                linear: false,
                uv: [0.0, 0.0, 1.0, 1.0],
                color: [color.x, color.y, color.z, color.w],
                radius,
                border,
                clip,
            });
        }
    }

    /// Limit drawing to a rectangle (None = the whole image).
    pub fn set_clip(&mut self, r: Option<(f32, f32, f32, f32)>) {
        self.clip = match r {
            Some((x, y, w, h)) => ((x.floor() as i32).max(0), (y.floor() as i32).max(0), ((x + w).ceil() as i32).min(self.w as i32), ((y + h).ceil() as i32).min(self.h as i32)),
            None => (0, 0, self.w as i32, self.h as i32),
        };
    }

    /// Pixel range (x0..x1, y0..y1) of a float box, inside the clip.
    fn span(&self, x: f32, y: f32, w: f32, h: f32) -> (i32, i32, i32, i32) {
        ((x.floor() as i32).max(self.clip.0), (y.floor() as i32).max(self.clip.1), ((x + w).ceil() as i32).min(self.clip.2), ((y + h).ceil() as i32).min(self.clip.3))
    }

    #[inline]
    fn put(&mut self, x: i32, y: i32, c: Vec4, cover: f32) {
        let a = c.w * cover;
        if a <= 0.002 {
            return;
        }
        let i = y as usize * self.w + x as usize;
        if let Some(p) = self.px.get_mut(i) {
            *p = blend(*p, c.x, c.y, c.z, a);
        }
    }

    /// A filled box with rounded corners (`radius` px).
    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Vec4) {
        if w <= 0.0 || h <= 0.0 || color.w <= 0.0 {
            return;
        }
        let r = radius.clamp(0.0, w.min(h) * 0.5);
        if self.rec.is_some() {
            self.record_box(x, y, w, h, rail_render::QuadKind::Fill, r, 0.0, color);
            return;
        }
        let (cx, cy, hx, hy) = (x + w * 0.5, y + h * 0.5, w * 0.5, h * 0.5);
        let (x0, y0, x1, y1) = self.span(x, y, w, h);
        for py in y0..y1 {
            for px in x0..x1 {
                let d = round_box(px as f32 + 0.5, py as f32 + 0.5, cx, cy, hx, hy, r);
                let cover = (0.5 - d).clamp(0.0, 1.0);
                if cover > 0.0 {
                    self.put(px, py, color, cover);
                }
            }
        }
    }

    /// A border `width` px thick, inside the box.
    pub fn stroke_rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, width: f32, color: Vec4) {
        if w <= 0.0 || h <= 0.0 || width <= 0.0 || color.w <= 0.0 {
            return;
        }
        let r = radius.clamp(0.0, w.min(h) * 0.5);
        if self.rec.is_some() {
            self.record_box(x, y, w, h, rail_render::QuadKind::Border, r, width, color);
            return;
        }
        let (cx, cy, hx, hy) = (x + w * 0.5, y + h * 0.5, w * 0.5, h * 0.5);
        let (x0, y0, x1, y1) = self.span(x, y, w, h);
        for py in y0..y1 {
            for px in x0..x1 {
                let d = round_box(px as f32 + 0.5, py as f32 + 0.5, cx, cy, hx, hy, r);
                let cover = (0.5 - d).clamp(0.0, 1.0) * (0.5 + d + width).clamp(0.0, 1.0);
                if cover > 0.0 {
                    self.put(px, py, color, cover);
                }
            }
        }
    }

    /// `image` of a texture the GPU knows by `handle` (a recording canvas
    /// needs the handle; a drawing one uses `img`).
    #[allow(clippy::too_many_arguments)]
    pub fn image_tex(&mut self, x: f32, y: f32, w: f32, h: f32, handle: rail_render::TextureHandle, img: &Image, tint: Vec4, linear: bool) {
        if self.rec.is_some() {
            if w <= 0.0 || h <= 0.0 {
                return;
            }
            let clip = self.clip_f();
            if let Some(rec) = self.rec.as_deref_mut() {
                rec.push(rail_render::Quad2D {
                    center: rail_math::Vec2::new(x + w * 0.5, y + h * 0.5),
                    half: rail_math::Vec2::new(w * 0.5, h * 0.5),
                    rot: 0.0,
                    kind: rail_render::QuadKind::Image,
                    tex: rail_render::QuadTex::Texture(handle),
                    linear,
                    uv: [0.0, 0.0, 1.0, 1.0],
                    color: [tint.x, tint.y, tint.z, tint.w],
                    radius: 0.0,
                    border: 0.0,
                    clip,
                });
            }
            return;
        }
        self.image(x, y, w, h, img, tint, linear);
    }

    /// Draw `img` stretched over the box, times `tint` (smooth when `linear`).
    pub fn image(&mut self, x: f32, y: f32, w: f32, h: f32, img: &Image, tint: Vec4, linear: bool) {
        if w <= 0.0 || h <= 0.0 || img.w == 0 || img.h == 0 || self.rec.is_some() {
            return;
        }
        let (iw, ih) = (img.w as f32, img.h as f32);
        let (x0, y0, x1, y1) = self.span(x, y, w, h);
        let texel = |tx: i32, ty: i32| img.px[(ty.clamp(0, img.h as i32 - 1) as u32 * img.w + tx.clamp(0, img.w as i32 - 1) as u32) as usize];
        let ch = |c: u32, s: u32| ((c >> s) & 0xff) as f32 / 255.0;
        for py in y0..y1 {
            let v = ((py as f32 + 0.5 - y) / h) * ih;
            for px in x0..x1 {
                let u = ((px as f32 + 0.5 - x) / w) * iw;
                let (r, g, b, a) = if linear {
                    let (fu, fv) = (u - 0.5, v - 0.5);
                    let (u0, v0) = (fu.floor() as i32, fv.floor() as i32);
                    let (tu, tv) = (fu - u0 as f32, fv - v0 as f32);
                    let c = [texel(u0, v0), texel(u0 + 1, v0), texel(u0, v0 + 1), texel(u0 + 1, v0 + 1)];
                    let mix = |s: u32| {
                        let top = ch(c[0], s) + (ch(c[1], s) - ch(c[0], s)) * tu;
                        let bot = ch(c[2], s) + (ch(c[3], s) - ch(c[2], s)) * tu;
                        top + (bot - top) * tv
                    };
                    (mix(16), mix(8), mix(0), mix(24))
                } else {
                    let c = texel(u as i32, v as i32);
                    (ch(c, 16), ch(c, 8), ch(c, 0), ch(c, 24))
                };
                self.put(px, py, Vec4::new(r * tint.x, g * tint.y, b * tint.z, tint.w), a);
            }
        }
    }

    /// One line of text; (x, y) is the top-left of the line. Returns its width.
    pub fn text(&mut self, font: &SdfFont, x: f32, y: f32, size: f32, color: Vec4, text: &str) -> f32 {
        let s = size / font.em;
        let base = y + font.ascent * s;
        let mut pen = x;
        // Softness of the edge, in distance units, for about 1 px.
        let px_in_dist = 1.0 / (font.spread * s) * 0.5;
        if self.rec.is_some() {
            let atlas = font.gpu_atlas().clone();
            let clip = self.clip_f();
            let (aw, ah) = (font.atlas_w as f32, font.atlas_h as f32);
            let rec = self.rec.as_deref_mut().expect("recording");
            rec.use_font(&atlas);
            for c in text.chars() {
                let Some(g) = font.glyph(c) else { continue };
                if g.aw > 0 {
                    let gx = pen + g.left * s;
                    let gy = base - g.top * s;
                    let (gw, gh) = (g.aw as f32 * s, g.ah as f32 * s);
                    rec.push(rail_render::Quad2D {
                        center: rail_math::Vec2::new(gx + gw * 0.5, gy + gh * 0.5),
                        half: rail_math::Vec2::new(gw * 0.5, gh * 0.5),
                        rot: 0.0,
                        kind: rail_render::QuadKind::Glyph,
                        tex: rail_render::QuadTex::Font(atlas.id),
                        linear: true,
                        uv: [g.ax as f32 / aw, g.ay as f32 / ah, (g.ax + g.aw) as f32 / aw, (g.ay + g.ah) as f32 / ah],
                        color: [color.x, color.y, color.z, color.w],
                        radius: 0.0,
                        border: px_in_dist * 2.0,
                        clip,
                    });
                }
                pen += g.advance * s;
            }
            return pen - x;
        }
        for c in text.chars() {
            let Some(g) = font.glyph(c) else { continue };
            if g.aw > 0 {
                let gx = pen + g.left * s;
                let gy = base - g.top * s;
                let (gw, gh) = (g.aw as f32 * s, g.ah as f32 * s);
                let (x0, y0, x1, y1) = self.span(gx, gy, gw, gh);
                for py in y0..y1 {
                    let ay = g.ay as f32 + (py as f32 + 0.5 - gy) / s;
                    for px in x0..x1 {
                        let ax = g.ax as f32 + (px as f32 + 0.5 - gx) / s;
                        let d = font.sample(ax, ay);
                        let cover = ((d - 0.5) / (px_in_dist * 2.0) + 0.5).clamp(0.0, 1.0);
                        if cover > 0.0 {
                            self.put(px, py, color, cover);
                        }
                    }
                }
            }
            pen += g.advance * s;
        }
        pen - x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rects_borders_images_and_text() {
        let (w, h) = (64usize, 48usize);
        let mut px = vec![0u32; w * h];
        let mut c = UiCanvas::new(&mut px, w, h);
        c.fill_rect(8.0, 8.0, 32.0, 16.0, 6.0, Vec4::new(1.0, 0.0, 0.0, 1.0));
        c.fill_rect(0.0, 30.0, 10.0, 10.0, 0.0, Vec4::new(0.0, 0.0, 1.0, 0.5));
        assert_eq!(px[16 * w + 24], 0xff0000, "inside");
        assert_eq!(px[8 * w + 8], 0, "the rounded corner is cut");
        assert_eq!(px[4 * w + 24], 0, "outside");
        assert_eq!(px[35 * w + 5], 0x000080, "half transparent blue over black");
        // Border only.
        let mut px = vec![0u32; w * h];
        let mut c = UiCanvas::new(&mut px, w, h);
        c.stroke_rect(4.0, 4.0, 40.0, 30.0, 0.0, 2.0, Vec4::new(0.0, 1.0, 0.0, 1.0));
        assert_eq!(px[4 * w + 20], 0x00ff00);
        assert_eq!(px[20 * w + 20], 0, "hollow");
        // Image: a 2x1 red|blue image stretched, with transparency.
        let mut img = Image::new(2, 1, 0xffff_0000);
        img.set(1, 0, 0x0000_00ff);
        let mut px = vec![0x00ff_ffffu32; w * h];
        let mut c = UiCanvas::new(&mut px, w, h);
        c.image(0.0, 0.0, 20.0, 10.0, &img, Vec4::new(1.0, 1.0, 1.0, 1.0), false);
        assert_eq!(px[5 * w + 2], 0xff0000);
        assert_eq!(px[5 * w + 18], 0xffffff, "transparent half shows what was below");
        // Text: draws pixels, clipped.
        let f = SdfFont::builtin();
        let mut px = vec![0u32; w * h];
        let mut c = UiCanvas::new(&mut px, w, h);
        c.set_clip(Some((0.0, 0.0, 32.0, 48.0)));
        let tw = c.text(f, 2.0, 2.0, 20.0, Vec4::new(1.0, 1.0, 1.0, 1.0), "HIH");
        assert!((tw - f.line_width("HIH", 20.0)).abs() < 1e-3);
        let lit = px.iter().filter(|p| **p != 0).count();
        assert!(lit > 40, "{lit}");
        assert!((0..h).all(|y| (32..w).all(|x| px[y * w + x] == 0)), "clipped");
    }
}

