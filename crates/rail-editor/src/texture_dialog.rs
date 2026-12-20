//! Images: decoding PNG/JPG (with the `image` library, editor only), and
//! the Import dialog (double-click an image in the FileSystem): preview,
//! filter, repeat, largest size, and "Convert to PNG" for JPG files.

use crate::app::EditorApp;
use crate::{icons, theme};
use eframe::egui::{self, RichText};
use rail_assets::texture_import::{fit, Filter, TextureImport, MAX_SIZES};
use rail_editor_model::textures;
use rail_render::Image;
use std::path::Path;

/// Read a PNG or JPG file into an image.
pub fn decode(path: &Path) -> Result<Image, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !textures::needs_conversion(&path.to_string_lossy()) {
        if let Ok(img) = rail_assets::png::decode(&bytes) {
            return Ok(img);
        }
    }
    let rgba = image::load_from_memory(&bytes).map_err(|e| format!("{}: {e}", path.display()))?.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 || w > textures::MAX_IMPORT || h > textures::MAX_IMPORT {
        return Err(format!("{}: images must be 1..{} pixels on each side", path.display(), textures::MAX_IMPORT));
    }
    let px = rgba.pixels().map(|p| {
        let [r, g, b, a] = p.0;
        ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32
    });
    Ok(Image { w, h, px: px.collect() })
}

/// An egui texture of `img`, shrunk to at most `max` pixels per side.
pub fn to_egui(ctx: &egui::Context, name: String, img: Image, max: u32, linear: bool) -> egui::TextureHandle {
    let img = fit(img, max);
    let rgba: Vec<u8> = img.px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]).collect();
    let ci = egui::ColorImage::from_rgba_unmultiplied([img.w as usize, img.h as usize], &rgba);
    ctx.load_texture(name, ci, if linear { egui::TextureOptions::LINEAR } else { egui::TextureOptions::NEAREST })
}

pub struct TextureState {
    pub rel: String,
    pub settings: TextureImport,
    saved: TextureImport,
    info: String,
    preview: Option<egui::TextureHandle>,
    error: Option<String>,
}

impl TextureState {
    pub fn new(app: &EditorApp, rel: &str) -> TextureState {
        let settings = textures::settings(&app.scene.base, rel);
        TextureState { rel: rel.to_string(), settings, saved: settings, info: String::new(), preview: None, error: None }
    }
}

/// Draw the dialog. Returns false when it should close.
pub fn show(app: &mut EditorApp, ctx: &egui::Context, st: &mut TextureState) -> bool {
    let base = app.scene.base.clone();
    let path = base.join(&st.rel);
    if st.preview.is_none() && st.error.is_none() {
        match decode(&path) {
            Ok(img) => {
                let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                st.info = textures::describe(&img, bytes);
                st.preview = Some(to_egui(ctx, format!("import:{}", st.rel), img, 256, true));
            }
            Err(e) => st.error = Some(e),
        }
    }
    let jpg = textures::needs_conversion(&st.rel);
    let mut keep = true;
    let mut apply = false;
    let mut convert = false;
    egui::Window::new(format!("{}  Import: {}", icons::SPRITE, st.rel)).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).default_width(520.0).show(ctx, |ui| {
        ui.horizontal_top(|ui| {
            match (&st.preview, &st.error) {
                (Some(t), _) => {
                    let s = t.size_vec2();
                    let k = (160.0 / s.x.max(s.y)).min(4.0);
                    ui.add(egui::Image::new((t.id(), s * k)));
                }
                (None, Some(e)) => {
                    ui.label(RichText::new(e).color(theme::warning()));
                }
                _ => {}
            }
            ui.vertical(|ui| {
                ui.label(RichText::new(&st.info).color(theme::text_dim()));
                ui.add_space(4.0);
                if jpg {
                    ui.label(RichText::new("JPG files are not read by the game. Convert it to a PNG next to it, then use the PNG in materials.").color(theme::warning()));
                    if ui.add(egui::Button::new(format!("{}  Convert to PNG", icons::ADD)).min_size(egui::vec2(150.0, 26.0))).on_hover_text("Save a PNG copy of this image in the same folder.").clicked() {
                        convert = true;
                    }
                    return;
                }
                egui::Grid::new("tex_import").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                    ui.label("Filter").on_hover_text("Linear: smooth. Nearest: sharp pixels (pixel art).");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut st.settings.filter, Filter::Linear, "Linear");
                        ui.selectable_value(&mut st.settings.filter, Filter::Nearest, "Nearest");
                    });
                    ui.end_row();
                    ui.label("Repeat").on_hover_text("On: the texture tiles when the material's UV scale is above 1. Off: edges are stretched.");
                    ui.checkbox(&mut st.settings.repeat, "");
                    ui.end_row();
                    ui.label("Max size").on_hover_text("Bigger images are shrunk to this when the game loads them (uses less memory, can be faster). The file stays as it is.");
                    let name = |m: u32| if m == 0 { "No limit".to_string() } else { format!("{m} px") };
                    egui::ComboBox::from_id_salt("tex_max").selected_text(name(st.settings.max_size)).show_ui(ui, |ui| {
                        for m in MAX_SIZES {
                            ui.selectable_value(&mut st.settings.max_size, m, name(m));
                        }
                    });
                    ui.end_row();
                });
            });
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if !jpg {
                let changed = st.settings != st.saved;
                if ui.add_enabled(changed, egui::Button::new(format!("{}  Reimport", icons::REDO)).min_size(egui::vec2(110.0, 28.0))).on_hover_text("Save these settings (in a .import file next to the image) and reload the texture.").clicked() {
                    apply = true;
                }
                if ui.button("Defaults").on_hover_text("Linear, repeat, no size limit.").clicked() {
                    st.settings = TextureImport::default();
                }
            }
            if ui.button("Close").on_hover_text("Close (Esc). Unsaved settings are dropped.").clicked() {
                keep = false;
            }
        });
    });
    if apply {
        match textures::save_settings(&base, &st.rel, &st.settings) {
            Ok(()) => {
                st.saved = st.settings;
                // Scenes open in the editor see the change at once.
                if let Err(e) = app.scene.lib.reload_texture(&st.rel, &path.to_string_lossy()) {
                    app.log(format!("Could not reload {}: {e}", st.rel));
                }
                app.log(format!("Reimported {}.", st.rel));
            }
            Err(e) => app.log(format!("Could not save the import settings: {e}")),
        }
    }
    if convert {
        let folder = st.rel.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default();
        let name = st.rel.rsplit('/').next().unwrap_or(&st.rel).to_string();
        match decode(&path).and_then(|img| textures::save_png(&base, &folder, &name, &img)) {
            Ok(png) => {
                app.log(format!("Converted {} to {png}.", st.rel));
                app.files_dirty = true;
                *st = TextureState::new(app, &png);
            }
            Err(e) => app.log(format!("Could not convert {}: {e}", st.rel)),
        }
    }
    keep
}
