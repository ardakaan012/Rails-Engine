//! Texture import settings, kept next to the image in `<image>.import`
//! (like Godot): how the texture is sampled and the largest size it is
//! loaded at. The image file itself is never changed.
//!
//! ```text
//! TextureImport(filter: Linear, repeat: true, max_size: 1024)
//! ```

use crate::value::Value;
use rail_render::Image;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    /// Sharp texels (pixel art).
    Nearest,
    /// Smooth: blends the four nearest texels.
    Linear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureImport {
    pub filter: Filter,
    /// Tile outside 0..1 (true) or stretch the edge texels (false).
    pub repeat: bool,
    /// Largest width/height when loaded; bigger images are shrunk.
    /// 0 = no limit.
    pub max_size: u32,
}

impl Default for TextureImport {
    fn default() -> Self {
        Self { filter: Filter::Linear, repeat: true, max_size: 0 }
    }
}

/// Choices the editor offers for `max_size`.
pub const MAX_SIZES: [u32; 6] = [0, 128, 256, 512, 1024, 2048];

/// `<image path>.import`
pub fn sidecar_path(image_path: &str) -> String {
    format!("{image_path}.import")
}

impl TextureImport {
    pub fn parse(src: &str) -> Result<TextureImport, String> {
        let v = crate::parse_ron(src).map_err(|e| e.to_string())?;
        if v.name() != Some("TextureImport") {
            return Err("an import file must contain TextureImport(..)".into());
        }
        let d = TextureImport::default();
        let filter = match v.get("filter").and_then(|f| f.as_ident()) {
            None => d.filter,
            Some("Linear") => Filter::Linear,
            Some("Nearest") => Filter::Nearest,
            Some(o) => return Err(format!("unknown filter '{o}' (Linear or Nearest)")),
        };
        let repeat = v.get("repeat").and_then(|r| r.as_bool()).unwrap_or(d.repeat);
        let max_size = v.get("max_size").and_then(|m| m.as_u32()).unwrap_or(d.max_size).min(16384);
        Ok(TextureImport { filter, repeat, max_size })
    }

    pub fn to_ron(&self) -> String {
        crate::to_ron(&Value::st(
            "TextureImport",
            vec![
                ("filter", Value::ident(if self.filter == Filter::Linear { "Linear" } else { "Nearest" })),
                ("repeat", Value::Bool(self.repeat)),
                ("max_size", Value::num(self.max_size)),
            ],
        ))
    }

    /// Settings for an image file: its `.import` file, or the defaults
    /// when there is none.
    pub fn read(image_path: &str) -> Result<TextureImport, String> {
        match std::fs::read_to_string(sidecar_path(image_path)) {
            Ok(src) => TextureImport::parse(&src).map_err(|e| format!("{}: {e}", sidecar_path(image_path))),
            Err(_) => Ok(TextureImport::default()),
        }
    }

    pub fn write(&self, image_path: &str) -> Result<(), String> {
        std::fs::write(sidecar_path(image_path), self.to_ron()).map_err(|e| format!("{}: {e}", sidecar_path(image_path)))
    }
}

/// Load a PNG texture with its import settings applied (shrunk to `max_size`).
pub fn load_texture(path: &str) -> Result<(Image, TextureImport), String> {
    let settings = TextureImport::read(path)?;
    let img = crate::png::load(path)?;
    Ok((fit(img, settings.max_size), settings))
}

/// Shrink `img` so neither side is larger than `max` (0 = no limit),
/// keeping its shape. Each new texel is the average of the ones it covers.
pub fn fit(img: Image, max: u32) -> Image {
    if max == 0 || (img.w <= max && img.h <= max) || img.w == 0 || img.h == 0 {
        return img;
    }
    let scale = max as f64 / img.w.max(img.h) as f64;
    let dw = ((img.w as f64 * scale).round() as u32).clamp(1, max);
    let dh = ((img.h as f64 * scale).round() as u32).clamp(1, max);
    resize_box(&img, dw, dh)
}

/// Area-average resize to `dw`×`dh` (only for shrinking).
pub fn resize_box(img: &Image, dw: u32, dh: u32) -> Image {
    let mut out = Image::new(dw, dh, 0);
    let (sw, sh) = (img.w as u64, img.h as u64);
    for y in 0..dh {
        let y0 = (y as u64 * sh / dh as u64) as u32;
        let y1 = (((y as u64 + 1) * sh).div_ceil(dh as u64) as u32).max(y0 + 1).min(img.h);
        for x in 0..dw {
            let x0 = (x as u64 * sw / dw as u64) as u32;
            let x1 = (((x as u64 + 1) * sw).div_ceil(dw as u64) as u32).max(x0 + 1).min(img.w);
            let mut acc = [0u64; 4];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let p = img.get(sx, sy);
                    for (k, a) in acc.iter_mut().enumerate() {
                        *a += ((p >> (24 - 8 * k)) & 0xff) as u64;
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u64;
            let c = acc.iter().enumerate().fold(0u32, |c, (k, a)| c | (((a + n / 2) / n) as u32) << (24 - 8 * k));
            out.set(x, y, c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_defaults() {
        let s = TextureImport { filter: Filter::Nearest, repeat: false, max_size: 512 };
        assert_eq!(TextureImport::parse(&s.to_ron()).unwrap(), s);
        assert_eq!(TextureImport::parse("TextureImport()").unwrap(), TextureImport::default());
        assert!(TextureImport::parse("TextureImport(filter: Blurry)").is_err());
        assert!(TextureImport::parse("Material()").is_err());
        assert_eq!(TextureImport::read("/no/such/file.png").unwrap(), TextureImport::default());
    }

    #[test]
    fn fit_shrinks_keeping_shape_and_averages() {
        let mut img = Image::new(8, 4, 0xff000000);
        for y in 0..4 {
            for x in 0..8 {
                if (x + y) % 2 == 0 {
                    img.set(x, y, 0xffffffff);
                }
            }
        }
        let small = fit(img.clone(), 4);
        assert_eq!((small.w, small.h), (4, 2));
        // A checkerboard averages to grey.
        let g = (small.get(1, 1) >> 8) & 0xff;
        assert!((126..=129).contains(&g), "{g}");
        assert_eq!(small.get(1, 1) >> 24, 0xff);
        assert_eq!(fit(img.clone(), 0).w, 8);
        assert_eq!(fit(img, 16).w, 8);
        let odd = resize_box(&Image::new(5, 3, 0x80402010), 2, 2);
        assert_eq!(odd.get(1, 1), 0x80402010);
    }

    #[test]
    fn load_applies_the_import_file() {
        let dir = std::env::temp_dir().join(format!("rail-teximp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("big.png").to_string_lossy().into_owned();
        crate::png::write(&p, &vec![0xff112233; 64 * 32], 64, 32).unwrap();
        let (img, s) = load_texture(&p).unwrap();
        assert_eq!((img.w, s), (64, TextureImport::default()));
        TextureImport { max_size: 16, ..Default::default() }.write(&p).unwrap();
        let (img, _) = load_texture(&p).unwrap();
        assert_eq!((img.w, img.h, img.get(3, 3)), (16, 8, 0xff112233));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
