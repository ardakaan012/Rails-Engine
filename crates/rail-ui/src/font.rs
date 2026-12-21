//! Fonts for in-game UI: signed distance field (SDF) atlases, drawn sharp
//! at any size. The built-in font is Inter Regular (see `assets/OFL.txt`);
//! the editor makes the same format from .ttf/.otf files.
//!
//! Format (little endian): `"RSDF"`, u32 version 1, f32 em / spread /
//! ascent / descent / line_height (px at the em size), u32 atlas_w /
//! atlas_h / glyph_count, then per glyph u32 codepoint, f32 advance / left
//! / top (bitmap corner from the pen, y up), u16 ax / ay / aw / ah, then the
//! atlas bytes (128 = on the outline, more = inside).

use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    pub ch: char,
    pub advance: f32,
    pub left: f32,
    pub top: f32,
    pub ax: u16,
    pub ay: u16,
    pub aw: u16,
    pub ah: u16,
}

#[derive(Clone, Debug)]
pub struct SdfFont {
    /// Pixels per em the atlas was made at.
    pub em: f32,
    /// Distance (px at `em`) from 128 to 0 or 255.
    pub spread: f32,
    pub ascent: f32,
    pub descent: f32,
    pub line_height: f32,
    pub atlas_w: usize,
    pub atlas_h: usize,
    pub atlas: Vec<u8>,
    glyphs: Vec<Glyph>,
    /// Glyph index for codepoints below 256 (u16::MAX = none).
    fast: [u16; 256],
    /// The atlas for the GPU (made the first time it is asked for).
    gpu: OnceLock<std::sync::Arc<rail_render::FontAtlas>>,
}

/// Ids of fonts' GPU atlases.
static NEXT_FONT_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

static BUILTIN: OnceLock<SdfFont> = OnceLock::new();

impl SdfFont {
    pub fn parse(b: &[u8]) -> Result<SdfFont, String> {
        let u32_at = |o: usize| -> Result<u32, String> { b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or_else(|| "font file is cut short".to_string()) };
        let f32_at = |o: usize| u32_at(o).map(f32::from_bits);
        let u16_at = |o: usize| -> Result<u16, String> { b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]])).ok_or_else(|| "font file is cut short".to_string()) };
        if b.get(0..4) != Some(b"RSDF") {
            return Err("not a Rail font (.rsdf)".into());
        }
        if u32_at(4)? != 1 {
            return Err("unknown font version".into());
        }
        let (em, spread, ascent, descent, line_height) = (f32_at(8)?, f32_at(12)?, f32_at(16)?, f32_at(20)?, f32_at(24)?);
        let (aw, ah, n) = (u32_at(28)? as usize, u32_at(32)? as usize, u32_at(36)? as usize);
        if aw == 0 || ah == 0 || aw > 8192 || ah > 8192 || n > 65535 || !(em > 0.0 && spread > 0.0) {
            return Err("font file has bad sizes".into());
        }
        let mut glyphs = Vec::with_capacity(n);
        let mut o = 40;
        for _ in 0..n {
            let ch = char::from_u32(u32_at(o)?).ok_or("bad character in font")?;
            let g = Glyph { ch, advance: f32_at(o + 4)?, left: f32_at(o + 8)?, top: f32_at(o + 12)?, ax: u16_at(o + 16)?, ay: u16_at(o + 18)?, aw: u16_at(o + 20)?, ah: u16_at(o + 22)? };
            if g.ax as usize + g.aw as usize > aw || g.ay as usize + g.ah as usize > ah {
                return Err("glyph outside the atlas".into());
            }
            glyphs.push(g);
            o += 24;
        }
        let atlas = b.get(o..o + aw * ah).ok_or("font atlas is cut short")?.to_vec();
        let mut fast = [u16::MAX; 256];
        for (i, g) in glyphs.iter().enumerate() {
            if (g.ch as u32) < 256 && fast[g.ch as usize] == u16::MAX {
                fast[g.ch as usize] = i as u16;
            }
        }
        Ok(SdfFont { em, spread, ascent, descent, line_height, atlas_w: aw, atlas_h: ah, atlas, glyphs, fast, gpu: OnceLock::new() })
    }

    /// The built-in font (Inter Regular).
    /// This font's atlas for drawing on the GPU (made once).
    pub fn gpu_atlas(&self) -> &std::sync::Arc<rail_render::FontAtlas> {
        self.gpu.get_or_init(|| {
            let id = NEXT_FONT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            std::sync::Arc::new(rail_render::FontAtlas { id, w: self.atlas_w, h: self.atlas_h, texels: self.atlas.clone() })
        })
    }

    /// The atlas as an image for the 3D renderer (Label3D): white, with the
    /// distance in alpha, so the 50 % cut is the edge of each letter.
    pub fn atlas_image(&self) -> rail_render::Image {
        let px = self.atlas.iter().map(|v| (*v as u32) << 24 | 0x00ff_ffff).collect();
        rail_render::Image { w: self.atlas_w as u32, h: self.atlas_h as u32, px }
    }

    /// A letter for Label3D (`rail_scene::collect_cards`).
    pub fn card_glyph(&self, c: char) -> Option<rail_scene::CardGlyph> {
        let g = self.glyph(c)?;
        let (aw, ah) = (self.atlas_w.max(1) as f32, self.atlas_h.max(1) as f32);
        Some(rail_scene::CardGlyph {
            uv: [g.ax as f32 / aw, g.ay as f32 / ah, g.aw as f32 / aw, g.ah as f32 / ah],
            w: g.aw as f32,
            h: g.ah as f32,
            left: g.left,
            top: g.top,
            advance: g.advance,
        })
    }

    pub fn builtin() -> &'static SdfFont {
        BUILTIN.get_or_init(|| SdfFont::parse(include_bytes!("../assets/ui_font.rsdf")).expect("built-in font"))
    }

    /// A glyph (`?` for characters the font does not have).
    pub fn glyph(&self, c: char) -> Option<&Glyph> {
        let i = if (c as u32) < 256 { self.fast[c as usize] } else { self.glyphs.iter().position(|g| g.ch == c).map(|i| i as u16).unwrap_or(u16::MAX) };
        if i != u16::MAX {
            return self.glyphs.get(i as usize);
        }
        if c == '?' {
            None
        } else {
            self.glyph('?')
        }
    }

    pub fn has(&self, c: char) -> bool {
        self.glyphs.iter().any(|g| g.ch == c)
    }

    pub fn line_height(&self, size: f32) -> f32 {
        self.line_height * size / self.em
    }

    pub fn ascent(&self, size: f32) -> f32 {
        self.ascent * size / self.em
    }

    /// Width of one line at `size` px.
    pub fn line_width(&self, text: &str, size: f32) -> f32 {
        let s = size / self.em;
        text.chars().filter(|c| *c != '\n').map(|c| self.glyph(c).map(|g| g.advance).unwrap_or(0.0)).sum::<f32>() * s
    }

    /// Break `text` into lines: at newlines, and (with `max_w`) between
    /// words so no line is wider than `max_w` (a word longer than that
    /// gets its own line).
    pub fn wrap(&self, text: &str, size: f32, max_w: Option<f32>) -> Vec<String> {
        let mut out = Vec::new();
        for para in text.split('\n') {
            let Some(max) = max_w else {
                out.push(para.to_string());
                continue;
            };
            let mut line = String::new();
            for word in para.split(' ') {
                let cand = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
                if !line.is_empty() && self.line_width(&cand, size) > max {
                    out.push(std::mem::take(&mut line));
                    line = word.to_string();
                } else {
                    line = cand;
                }
            }
            out.push(line);
        }
        out
    }

    /// Size of `text` at `size` px (lines at newlines).
    pub fn measure(&self, text: &str, size: f32) -> (f32, f32) {
        let lines = self.wrap(text, size, None);
        let w = lines.iter().map(|l| self.line_width(l, size)).fold(0.0, f32::max);
        (w, self.line_height(size) * lines.len().max(1) as f32)
    }

    /// Distance value (0..1, 0.5 = outline) at atlas position (x, y), bilinear.
    #[inline]
    pub fn sample(&self, x: f32, y: f32) -> f32 {
        let (w, h) = (self.atlas_w as i32, self.atlas_h as i32);
        let (fx, fy) = (x - 0.5, y - 0.5);
        let (x0, y0) = (fx.floor() as i32, fy.floor() as i32);
        let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
        let at = |x: i32, y: i32| self.atlas[(y.clamp(0, h - 1) * w + x.clamp(0, w - 1)) as usize] as f32;
        let top = at(x0, y0) + (at(x0 + 1, y0) - at(x0, y0)) * tx;
        let bot = at(x0, y0 + 1) + (at(x0 + 1, y0 + 1) - at(x0, y0 + 1)) * tx;
        (top + (bot - top) * ty) / 255.0
    }
}

/// One glyph drawn by a font rasterizer for `build`: coverage 0..255 in a
/// `w`×`h` bitmap at `UP`× the atlas size, with its corner relative to the
/// pen (x right, y up from the baseline) and its advance, in atlas px.
pub struct GlyphBitmap {
    pub ch: char,
    pub advance: f32,
    pub left: f32,
    pub top: f32,
    pub w: usize,
    pub h: usize,
    pub coverage: Vec<u8>,
}

/// A glyph while building: char, advance, left, top, size, SDF pixels.
type Cell = (char, f32, f32, f32, usize, usize, Vec<u8>);

/// How much bigger glyph bitmaps for `build` are drawn than the atlas.
pub const UP: usize = 4;

/// Exact squared distance transform along one line (Felzenszwalb).
fn edt_1d(f: &[f32], d: &mut [f32], v: &mut [usize], z: &mut [f32]) {
    let n = f.len();
    let mut k = 0usize;
    v[0] = 0;
    z[0] = f32::NEG_INFINITY;
    z[1] = f32::INFINITY;
    for q in 1..n {
        loop {
            let p = v[k];
            let s = ((f[q] + (q * q) as f32) - (f[p] + (p * p) as f32)) / (2.0 * q as f32 - 2.0 * p as f32);
            if s <= z[k] && k > 0 {
                k -= 1;
                continue;
            }
            if s <= z[k] {
                // k == 0: replace.
                v[0] = q;
                z[0] = f32::NEG_INFINITY;
                z[1] = f32::INFINITY;
                break;
            }
            k += 1;
            v[k] = q;
            z[k] = s;
            z[k + 1] = f32::INFINITY;
            break;
        }
    }
    k = 0;
    for (q, dq) in d.iter_mut().enumerate().take(n) {
        while z[k + 1] < q as f32 {
            k += 1;
        }
        let p = v[k];
        *dq = (q as f32 - p as f32).powi(2) + f[p];
    }
}

/// Distance (px) from each pixel to the nearest pixel where `inside` is
/// true (0 on those pixels).
fn edt(inside: &[bool], w: usize, h: usize) -> Vec<f32> {
    const INF: f32 = 1e20;
    let mut g: Vec<f32> = inside.iter().map(|&b| if b { 0.0 } else { INF }).collect();
    let n = w.max(h);
    let (mut f, mut d, mut v, mut z) = (vec![0.0; n], vec![0.0; n], vec![0usize; n], vec![0.0; n + 1]);
    for x in 0..w {
        for y in 0..h {
            f[y] = g[y * w + x];
        }
        edt_1d(&f[..h], &mut d[..h], &mut v, &mut z);
        for y in 0..h {
            g[y * w + x] = d[y];
        }
    }
    for y in 0..h {
        f[..w].copy_from_slice(&g[y * w..y * w + w]);
        edt_1d(&f[..w], &mut d[..w], &mut v, &mut z);
        g[y * w..y * w + w].copy_from_slice(&d[..w]);
    }
    g.iter().map(|x| x.sqrt()).collect()
}

impl SdfFont {
    /// Make an SDF font from glyph bitmaps (drawn `UP`× larger than `em`
    /// px per em). `ascent`/`descent`/`line_height` are in atlas px.
    pub fn build(glyphs: &[GlyphBitmap], em: f32, spread: f32, ascent: f32, descent: f32, line_height: f32) -> Result<SdfFont, String> {
        let pad = (spread * UP as f32).ceil() as usize;
        let mut cells: Vec<Cell> = Vec::with_capacity(glyphs.len());
        for g in glyphs {
            if g.w == 0 || g.h == 0 || g.coverage.len() < g.w * g.h {
                cells.push((g.ch, g.advance, 0.0, 0.0, 0, 0, Vec::new()));
                continue;
            }
            // Pad, round up to whole atlas pixels.
            let mut w = g.w + 2 * pad;
            let mut h = g.h + 2 * pad;
            w += (UP - w % UP) % UP;
            h += (UP - h % UP) % UP;
            let mut inside = vec![false; w * h];
            for y in 0..g.h {
                for x in 0..g.w {
                    inside[(y + pad) * w + x + pad] = g.coverage[y * g.w + x] >= 128;
                }
            }
            let outside: Vec<bool> = inside.iter().map(|b| !b).collect();
            let d_out = edt(&inside, w, h);
            let d_in = edt(&outside, w, h);
            let (cw, ch) = (w / UP, h / UP);
            let mut cell = vec![0u8; cw * ch];
            for cy in 0..ch {
                for cx in 0..cw {
                    let mut sum = 0.0;
                    for y in cy * UP..cy * UP + UP {
                        for x in cx * UP..cx * UP + UP {
                            let i = y * w + x;
                            sum += if inside[i] { d_in[i] } else { -d_out[i] };
                        }
                    }
                    let d = sum / (UP * UP) as f32 / UP as f32;
                    cell[cy * cw + cx] = (128.0 + d / spread * 127.0).clamp(0.0, 255.0) as u8;
                }
            }
            let left = g.left - pad as f32 / UP as f32;
            let top = g.top + pad as f32 / UP as f32;
            cells.push((g.ch, g.advance, left, top, cw, ch, cell));
        }
        // Shelf packing.
        let aw = 512usize;
        let (mut x, mut y, mut row) = (0usize, 0usize, 0usize);
        let mut placed = Vec::with_capacity(cells.len());
        for c in &cells {
            if c.4 == 0 {
                placed.push((0, 0));
                continue;
            }
            if c.4 > aw {
                return Err(format!("glyph '{}' is too big for the atlas", c.0));
            }
            if x + c.4 > aw {
                x = 0;
                y += row + 1;
                row = 0;
            }
            placed.push((x, y));
            x += c.4 + 1;
            row = row.max(c.5);
        }
        let ah = (y + row + 1).max(1);
        if ah > 8192 {
            return Err("too many glyphs for the atlas".into());
        }
        let mut atlas = vec![0u8; aw * ah];
        let mut out = Vec::with_capacity(cells.len());
        for (c, &(px, py)) in cells.iter().zip(&placed) {
            for row in 0..c.5 {
                atlas[(py + row) * aw + px..(py + row) * aw + px + c.4].copy_from_slice(&c.6[row * c.4..row * c.4 + c.4]);
            }
            out.push(Glyph { ch: c.0, advance: c.1, left: c.2, top: c.3, ax: px as u16, ay: py as u16, aw: c.4 as u16, ah: c.5 as u16 });
        }
        let mut f = SdfFont { em, spread, ascent, descent, line_height, atlas_w: aw, atlas_h: ah, atlas, glyphs: out, fast: [u16::MAX; 256], gpu: OnceLock::new() };
        for (i, g) in f.glyphs.iter().enumerate() {
            if (g.ch as u32) < 256 && f.fast[g.ch as usize] == u16::MAX {
                f.fast[g.ch as usize] = i as u16;
            }
        }
        Ok(f)
    }

    /// The `.rsdf` file form.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(40 + self.glyphs.len() * 24 + self.atlas.len());
        b.extend_from_slice(b"RSDF");
        b.extend_from_slice(&1u32.to_le_bytes());
        for v in [self.em, self.spread, self.ascent, self.descent, self.line_height] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        for v in [self.atlas_w as u32, self.atlas_h as u32, self.glyphs.len() as u32] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        for g in &self.glyphs {
            b.extend_from_slice(&(g.ch as u32).to_le_bytes());
            for v in [g.advance, g.left, g.top] {
                b.extend_from_slice(&v.to_le_bytes());
            }
            for v in [g.ax, g.ay, g.aw, g.ah] {
                b.extend_from_slice(&v.to_le_bytes());
            }
        }
        b.extend_from_slice(&self.atlas);
        b
    }
}

/// Characters a font made by the editor covers: printable ASCII, Turkish,
/// Azerbaijani and common European letters, and some signs.
pub const CHARSET: &str = " !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~çÇğĞıİöÖşŞüÜəƏâÂîÎûÛéÉèàáíóúñÑäÄßëïœ€£¥©®°±×÷•…–—‘’“”«»¿¡";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_font_has_latin_and_turkish_letters() {
        let f = SdfFont::builtin();
        for c in "AZaz09?!çÇğĞıİöÖşŞüÜəƏ€".chars() {
            assert!(f.has(c), "{c}");
        }
        assert_eq!(f.glyph('ж').map(|g| g.ch), Some('?'), "missing → ?");
        let (w, h) = f.measure("Hello", 32.0);
        assert!(w > 60.0 && w < 110.0, "{w}");
        assert!((h - f.line_height(32.0)).abs() < 1e-4);
        let (_, h2) = f.measure("a\nb", 16.0);
        assert!((h2 - 2.0 * f.line_height(16.0)).abs() < 1e-4);
        assert!(f.line_width("iiii", 20.0) < f.line_width("WWWW", 20.0));
        let lines = f.wrap("one two three four", 20.0, Some(f.line_width("three four", 20.0) + 1.0));
        assert_eq!(lines, vec!["one two", "three four"]);
        assert!(SdfFont::parse(b"nope").is_err());
        let mut bad = include_bytes!("../assets/ui_font.rsdf").to_vec();
        bad.truncate(100);
        assert!(SdfFont::parse(&bad).is_err());
    }

    #[test]
    fn build_round_trips_and_measures_distance() {
        // A 32x32 (at 4x) solid square glyph = 8x8 atlas px.
        let sq = GlyphBitmap { ch: 'A', advance: 10.0, left: 1.0, top: 8.0, w: 32, h: 32, coverage: vec![255; 32 * 32] };
        let space = GlyphBitmap { ch: ' ', advance: 4.0, left: 0.0, top: 0.0, w: 0, h: 0, coverage: Vec::new() };
        let f = SdfFont::build(&[sq, space], 16.0, 2.0, 12.0, 4.0, 18.0).unwrap();
        let g = *f.glyph('A').unwrap();
        assert_eq!((g.aw, g.ah), (12, 12), "8 px + 2 px padding each side");
        assert_eq!((g.left, g.top), (-1.0, 10.0));
        // Middle of the square is deep inside, the padding corner far outside.
        let at = |x: usize, y: usize| f.atlas[(g.ay as usize + y) * f.atlas_w + g.ax as usize + x];
        assert_eq!(at(6, 6), 255);
        assert!(at(0, 0) < 30, "{}", at(0, 0));
        // On the edge (between pixel 1 and 2) the value is about 128.
        let edge = (at(1, 6) as f32 + at(2, 6) as f32) / 2.0;
        assert!((edge - 128.0).abs() < 20.0, "{edge}");
        assert_eq!(f.line_width("A A", 16.0), 24.0);
        // Bytes round trip.
        let again = SdfFont::parse(&f.to_bytes()).unwrap();
        assert_eq!((again.glyph('A').copied(), again.atlas.len(), again.line_height), (Some(g), f.atlas.len(), 18.0));
        assert!(CHARSET.contains('ə') && CHARSET.contains('\\') && CHARSET.contains('"'));
    }

    #[test]
    fn distance_transform_is_exact() {
        // One inside pixel in the middle of 9x9: distances are Euclidean.
        let mut inside = vec![false; 81];
        inside[4 * 9 + 4] = true;
        let d = edt(&inside, 9, 9);
        assert_eq!(d[4 * 9 + 4], 0.0);
        assert_eq!(d[4 * 9 + 7], 3.0);
        assert!((d[0] - (32.0f32).sqrt()).abs() < 1e-4);
    }
}
