//! .ttf/.otf → .rsdf: the editor draws every glyph of the UI character set
//! with ab_glyph and turns the bitmaps into a signed-distance atlas. The
//! game reads only the .rsdf file, so it needs no font library.

use ab_glyph::{Font, FontVec, PxScale};
use rail_ui::font::{GlyphBitmap, SdfFont, CHARSET, UP};

/// Atlas pixels per em and SDF spread (the same as the built-in font).
const EM: f32 = 32.0;
const SPREAD: f32 = 4.0;

/// Convert a TrueType/OpenType font file to .rsdf bytes.
pub fn ttf_to_rsdf(bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    let font = FontVec::try_from_vec(bytes).map_err(|e| format!("not a font file: {e}"))?;
    let upem = font.units_per_em().filter(|u| *u > 0.0).ok_or("the font has no size information")?;
    // Font units → atlas pixels, and the ab_glyph scale (it counts in
    // ascent-to-descent height) that draws one em as EM·UP pixels.
    let k = EM / upem;
    let scale = PxScale::from(EM * UP as f32 * font.height_unscaled() / upem);
    let mut glyphs = Vec::new();
    for ch in CHARSET.chars() {
        let id = font.glyph_id(ch);
        if id.0 == 0 && ch != ' ' {
            continue; // not in this font: shown as "?"
        }
        let advance = font.h_advance_unscaled(id) * k;
        let mut g = GlyphBitmap { ch, advance, left: 0.0, top: 0.0, w: 0, h: 0, coverage: Vec::new() };
        if let Some(o) = font.outline_glyph(id.with_scale_and_position(scale, ab_glyph::point(0.0, 0.0))) {
            let b = o.px_bounds();
            let (w, h) = ((b.max.x - b.min.x).max(0.0) as usize, (b.max.y - b.min.y).max(0.0) as usize);
            if w > 0 && h > 0 {
                let mut cov = vec![0u8; w * h];
                o.draw(|x, y, c| {
                    let (x, y) = (x as usize, y as usize);
                    if x < w && y < h {
                        cov[y * w + x] = (c.clamp(0.0, 1.0) * 255.0) as u8;
                    }
                });
                g.left = b.min.x / UP as f32;
                g.top = -b.min.y / UP as f32;
                g.w = w;
                g.h = h;
                g.coverage = cov;
            }
        }
        glyphs.push(g);
    }
    if glyphs.iter().all(|g| g.w == 0) {
        return Err("the font has none of the usual letters".into());
    }
    let ascent = font.ascent_unscaled() * k;
    let descent = -font.descent_unscaled() * k;
    let line_height = (font.ascent_unscaled() - font.descent_unscaled() + font.line_gap_unscaled()) * k;
    Ok(SdfFont::build(&glyphs, EM, SPREAD, ascent, descent, line_height)?.to_bytes())
}
