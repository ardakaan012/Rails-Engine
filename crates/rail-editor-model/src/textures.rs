//! Importing images into a project and their import settings.
//!
//! The game only reads PNG. A JPG is decoded by the editor (with an image
//! library, outside this crate) and saved next to it as PNG; this module
//! writes that PNG and the `.import` settings file.

use crate::files::safe_file_name;
use rail_assets::texture_import::TextureImport;
use rail_render::Image;
use std::path::Path;

/// Image files the editor can import.
pub fn is_image(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.ends_with(".png") || l.ends_with(".jpg") || l.ends_with(".jpeg")
}

/// A JPG, which has to become a PNG before the game can use it.
pub fn needs_conversion(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.ends_with(".jpg") || l.ends_with(".jpeg")
}

/// Largest image the editor imports (each side).
pub const MAX_IMPORT: u32 = 8192;

/// Save `img` as a PNG in `folder_rel` (project-relative, "" = the project
/// folder), named after `name` with a `.png` ending; a free name is chosen
/// if it exists. Returns the new file's project-relative path.
pub fn save_png(base: &Path, folder_rel: &str, name: &str, img: &Image) -> Result<String, String> {
    if img.w == 0 || img.h == 0 || img.w > MAX_IMPORT || img.h > MAX_IMPORT {
        return Err(format!("{name}: images must be 1..{MAX_IMPORT} pixels on each side (this one is {}×{})", img.w, img.h));
    }
    if folder_rel.split('/').any(|p| p == "..") {
        return Err("the folder must be inside the project".into());
    }
    let file = safe_file_name(name);
    let stem = match file.rsplit_once('.') {
        Some((s, _)) if !s.is_empty() => s.to_string(),
        _ => file.clone(),
    };
    let dir = if folder_rel.is_empty() { base.to_path_buf() } else { base.join(folder_rel) };
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let out = (1..)
        .map(|i| if i == 1 { format!("{stem}.png") } else { format!("{stem}_{i}.png") })
        .find(|f| !dir.join(f).exists())
        .expect("unbounded");
    rail_assets::png::write(&dir.join(&out).to_string_lossy(), &img.px, img.w as usize, img.h as usize).map_err(|e| format!("{out}: {e}"))?;
    Ok(if folder_rel.is_empty() { out } else { format!("{}/{out}", folder_rel.trim_end_matches('/')) })
}

/// Save a converted font (`.rsdf` bytes) in `folder_rel`, named after
/// `name` (a free name). Returns the project-relative path.
pub fn save_font(base: &Path, folder_rel: &str, name: &str, bytes: &[u8]) -> Result<String, String> {
    if folder_rel.split('/').any(|p| p == "..") {
        return Err("the folder must be inside the project".into());
    }
    let file = safe_file_name(name);
    let stem = match file.rsplit_once('.') {
        Some((s, _)) if !s.is_empty() => s.to_string(),
        _ => file.clone(),
    };
    let dir = if folder_rel.is_empty() { base.to_path_buf() } else { base.join(folder_rel) };
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let out = (1..).map(|i| if i == 1 { format!("{stem}.rsdf") } else { format!("{stem}_{i}.rsdf") }).find(|f| !dir.join(f).exists()).expect("unbounded");
    std::fs::write(dir.join(&out), bytes).map_err(|e| format!("{out}: {e}"))?;
    Ok(if folder_rel.is_empty() { out } else { format!("{}/{out}", folder_rel.trim_end_matches('/')) })
}

/// A .ttf/.otf file, which the editor turns into a `.rsdf` font.
pub fn is_font_source(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.ends_with(".ttf") || l.ends_with(".otf")
}

/// Import settings of a project image (defaults when it has none).
pub fn settings(base: &Path, rel: &str) -> TextureImport {
    TextureImport::read(&base.join(rel).to_string_lossy()).unwrap_or_default()
}

/// Save import settings; default settings remove the `.import` file.
pub fn save_settings(base: &Path, rel: &str, s: &TextureImport) -> Result<(), String> {
    let path = base.join(rel).to_string_lossy().into_owned();
    if *s == TextureImport::default() {
        let side = rail_assets::texture_import::sidecar_path(&path);
        if Path::new(&side).exists() {
            std::fs::remove_file(&side).map_err(|e| format!("{side}: {e}"))?;
        }
        return Ok(());
    }
    s.write(&path)
}

/// Short text about an image: "512×256, 3 KB".
pub fn describe(img: &Image, bytes: u64) -> String {
    let size = if bytes >= 1 << 20 { format!("{:.1} MB", bytes as f64 / (1u64 << 20) as f64) } else { format!("{} KB", bytes.div_ceil(1024)) };
    format!("{}×{}, {size}", img.w, img.h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rail_assets::texture_import::Filter;

    #[test]
    fn images_are_saved_as_png_with_free_names() {
        let dir = std::env::temp_dir().join(format!("rail-tex-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let img = Image::new(3, 2, 0xff336699);
        assert_eq!(save_png(&dir, "textures", "My Photo.JPG", &img).unwrap(), "textures/My_Photo.png");
        assert_eq!(save_png(&dir, "textures", "My Photo.JPG", &img).unwrap(), "textures/My_Photo_2.png");
        assert_eq!(save_png(&dir, "", "wall.jpeg", &img).unwrap(), "wall.png");
        let back = rail_assets::png::load(&dir.join("textures/My_Photo.png").to_string_lossy()).unwrap();
        assert_eq!((back.w, back.h, back.get(2, 1)), (3, 2, 0xff336699));
        assert!(save_png(&dir, "../x", "a.jpg", &img).is_err());
        assert!(save_png(&dir, "", "a.jpg", &Image::new(0, 0, 0)).is_err());
        assert!(is_image("a.JPEG") && needs_conversion("a.Jpg") && !needs_conversion("a.png") && !is_image("a.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_files_come_and_go() {
        let dir = std::env::temp_dir().join(format!("rail-tex-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(settings(&dir, "a.png"), TextureImport::default());
        let s = TextureImport { filter: Filter::Nearest, repeat: false, max_size: 256 };
        save_settings(&dir, "a.png", &s).unwrap();
        assert_eq!(settings(&dir, "a.png"), s);
        save_settings(&dir, "a.png", &TextureImport::default()).unwrap();
        assert!(!dir.join("a.png.import").exists());
        assert_eq!(describe(&Image::new(512, 256, 0), 3000), "512×256, 3 KB");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fonts_are_saved_with_free_names() {
        let dir = std::env::temp_dir().join(format!("rail-font-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(save_font(&dir, "fonts", "My Font.TTF", b"RSDF").unwrap(), "fonts/My_Font.rsdf");
        assert_eq!(save_font(&dir, "fonts", "My Font.TTF", b"RSDF").unwrap(), "fonts/My_Font_2.rsdf");
        assert!(save_font(&dir, "../x", "a.ttf", b"").is_err());
        assert!(is_font_source("a.OTF") && !is_font_source("a.rsdf"));
        assert_eq!(crate::files::FileKind::of("ui.rtheme"), crate::files::FileKind::Theme);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
