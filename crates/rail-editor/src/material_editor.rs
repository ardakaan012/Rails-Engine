//! Material editor: a window for one `.rmat` file with a live preview.
//! Changes show at once in the preview and in the 3D view (on every node
//! that uses the file); Save writes the file, Revert/Close drops them.
//! Open it by double-clicking a .rmat file in the FileSystem, or with Edit
//! next to a MeshInstance3D's Material in the Inspector.

use crate::app::EditorApp;
use crate::{icons, theme};
use eframe::egui::{self, RichText};
use rail_editor_model::files::FileKind;
use rail_editor_model::materials::{MaterialDoc, MaterialPreview, PreviewShape};
use rail_math::{Vec2, Vec3};
use std::path::PathBuf;

const PREVIEW: usize = 200;

pub struct MaterialEditor {
    pub doc: MaterialDoc,
    saved: MaterialDoc,
    /// What the open scene shows (and which scene file that was).
    applied: Option<(Option<PathBuf>, MaterialDoc)>,
    shape: PreviewShape,
    yaw: f32,
    spin: bool,
    preview: MaterialPreview,
    rgba: Vec<u8>,
    texture: Option<egui::TextureHandle>,
    shown: Option<(MaterialDocKey, PreviewShape, u32, u64)>,
    error: Option<String>,
}

/// Values that change the preview (compared bit for bit).
type MaterialDocKey = String;

impl MaterialEditor {
    pub fn open(app: &EditorApp, rel: &str) -> Result<MaterialEditor, String> {
        let doc = MaterialDoc::load(&app.scene.base, rel)?;
        Ok(MaterialEditor {
            saved: doc.clone(),
            doc,
            applied: None,
            shape: PreviewShape::Sphere,
            yaw: 0.6,
            spin: true,
            preview: MaterialPreview::new(),
            rgba: Vec::new(),
            texture: None,
            shown: None,
            error: None,
        })
    }

    pub fn dirty(&self) -> bool {
        self.doc != self.saved
    }
}

/// Open the editor for `rel` (replacing one that is open; its unsaved
/// changes are dropped).
pub fn open(app: &mut EditorApp, rel: &str) {
    if let Some(old) = app.material_editor.take() {
        let _ = app.scene.revert_material(&old.doc.rel);
    }
    match MaterialEditor::open(app, rel) {
        Ok(ed) => app.material_editor = Some(ed),
        Err(e) => app.log(format!("Could not open the material: {e}")),
    }
}

fn v3(v: Vec3) -> [f32; 3] {
    [v.x, v.y, v.z]
}

/// One texture slot: a list of the project's PNG files, "(none)", and a
/// drop target for a PNG dragged from the FileSystem.
fn texture_slot(ui: &mut egui::Ui, id: &str, value: &mut String, pngs: &[String]) {
    let text = if value.is_empty() { "(none)".to_string() } else { value.clone() };
    let r = egui::ComboBox::from_id_salt(id).width(220.0).selected_text(text).show_ui(ui, |ui| {
        if ui.selectable_label(value.is_empty(), "(none)").clicked() {
            value.clear();
        }
        for p in pngs {
            if ui.selectable_label(*value == *p, p.as_str()).clicked() {
                *value = p.clone();
            }
        }
    });
    if let Some(path) = r.response.dnd_release_payload::<String>() {
        if path.to_ascii_lowercase().ends_with(".png") {
            *value = path.to_string();
        }
    }
}

fn slider(ui: &mut egui::Ui, v: &mut f32, tip: &str) {
    ui.add(egui::Slider::new(v, 0.0..=1.0).fixed_decimals(2)).on_hover_text(tip);
}

/// Draw the window (if open). Called every frame.
pub fn show(app: &mut EditorApp, ctx: &egui::Context) {
    let Some(mut ed) = app.material_editor.take() else { return };
    // Live: push changed values to the scene (also after another scene was opened).
    let scene_path = app.scene.path.clone();
    if ed.applied.as_ref().is_none_or(|(p, d)| *p != scene_path || *d != ed.doc) {
        match app.scene.preview_material(&ed.doc) {
            Ok(_) => ed.error = None,
            Err(e) => ed.error = Some(e),
        }
        ed.applied = Some((scene_path, ed.doc.clone()));
    }
    // Preview image.
    if ed.spin {
        ed.yaw = (ed.yaw + ctx.input(|i| i.stable_dt).min(0.1) * 0.6) % std::f32::consts::TAU;
        ctx.request_repaint();
    }
    let key = (ed.doc.to_ron(), ed.shape, ed.yaw.to_bits(), app.scene.revision);
    if ed.shown.as_ref() != Some(&key) || ed.texture.is_none() {
        let m = app.scene.resolve_material(&ed.doc).unwrap_or(ed.doc.values);
        ed.preview.render(&m, app.scene.lib.textures(), ed.shape, ed.yaw, PREVIEW);
        ed.rgba.clear();
        for p in &ed.preview.pixels {
            ed.rgba.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]);
        }
        let image = egui::ColorImage::from_rgba_unmultiplied([ed.preview.size, ed.preview.size], &ed.rgba);
        match &mut ed.texture {
            Some(t) => t.set(image, egui::TextureOptions::LINEAR),
            None => ed.texture = Some(ctx.load_texture("material_preview", image, egui::TextureOptions::LINEAR)),
        }
        ed.shown = Some(key);
    }
    let pngs: Vec<String> = app.files.iter().filter(|f| f.kind == FileKind::Image && f.rel.to_ascii_lowercase().ends_with(".png")).map(|f| f.rel.clone()).collect();
    let mut open = true;
    let (mut save, mut revert) = (false, false);
    let title = format!("{}  Material: {}{}", icons::PALETTE, ed.doc.rel, if ed.dirty() { " (*)" } else { "" });
    egui::Window::new(title).id(egui::Id::new("material_editor")).open(&mut open).resizable(false).default_width(560.0).show(ctx, |ui| {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                if let Some(t) = &ed.texture {
                    ui.add(egui::Image::new((t.id(), egui::vec2(PREVIEW as f32, PREVIEW as f32))));
                }
                ui.horizontal(|ui| {
                    for s in PreviewShape::ALL {
                        ui.selectable_value(&mut ed.shape, s, s.label());
                    }
                });
                ui.checkbox(&mut ed.spin, "Spin").on_hover_text("Turn the preview slowly.");
            });
            ui.vertical(|ui| {
                let d = &mut ed.doc;
                egui::Grid::new("material_grid").num_columns(2).spacing([10.0, 7.0]).show(ui, |ui| {
                    ui.label("Albedo").on_hover_text("Base color. Multiplied with the texture and with the node's Color.");
                    let mut c = v3(d.values.albedo);
                    if ui.color_edit_button_rgb(&mut c).changed() {
                        d.values.albedo = Vec3::new(c[0], c[1], c[2]);
                    }
                    ui.end_row();
                    ui.label("Albedo Texture").on_hover_text("A PNG image painted on the surface. Drop one from the FileSystem.");
                    texture_slot(ui, "albedo_tex", &mut d.textures.albedo, &pngs);
                    ui.end_row();
                    ui.label("UV Scale").on_hover_text("How many times the texture repeats across the surface (needs Repeat in the image's import settings).");
                    ui.horizontal(|ui| {
                        let mut uv = [d.values.uv_scale.x, d.values.uv_scale.y];
                        let a = ui.add(egui::DragValue::new(&mut uv[0]).speed(0.05).range(0.01..=1000.0).prefix("x "));
                        let b = ui.add(egui::DragValue::new(&mut uv[1]).speed(0.05).range(0.01..=1000.0).prefix("y "));
                        if a.changed() || b.changed() {
                            d.values.uv_scale = Vec2::new(uv[0], uv[1]);
                        }
                    });
                    ui.end_row();
                    ui.label("Emission").on_hover_text("Glow: added on top of the lighting, also in the dark. Black = none.");
                    let mut e = v3(d.values.emission);
                    if ui.color_edit_button_rgb(&mut e).changed() {
                        d.values.emission = Vec3::new(e[0], e[1], e[2]);
                    }
                    ui.end_row();
                    ui.label("Opacity").on_hover_text("1 = solid. Lower values let things behind show through (drawn as a fine dot pattern).");
                    slider(ui, &mut d.values.opacity, "How solid the surface is.");
                    ui.end_row();
                    ui.label("Roughness").on_hover_text("1 = matte. Lower values add a shiny highlight and sharper reflections of the sky.");
                    slider(ui, &mut d.values.roughness, "1 = matte, 0 = very shiny.");
                    ui.end_row();
                    ui.label("Metallic").on_hover_text("1 = metal: the highlight takes the albedo color and the base gets darker.");
                    slider(ui, &mut d.values.metallic, "0 = plastic/wood, 1 = metal.");
                    ui.end_row();
                    ui.label("Normal Map").on_hover_text("Bumps painted in a texture (tangent space, green up as glTF). The GPU uses it fully; the software renderer as a simple per-pixel brightness.");
                    texture_slot(ui, "normal_tex", &mut d.textures.normal, &pngs);
                    ui.end_row();
                    ui.label("Normal Strength").on_hover_text("How much the normal map bends the light (1 = as painted, 0 = flat).");
                    ui.add(egui::Slider::new(&mut d.values.normal_scale, 0.0..=4.0));
                    ui.end_row();
                    ui.label("Metal / Rough Map").on_hover_text("glTF's metallic-roughness texture: green × Roughness, blue × Metallic (GPU).");
                    texture_slot(ui, "metal_rough_tex", &mut d.textures.metal_rough, &pngs);
                    ui.end_row();
                    ui.label("Occlusion Map").on_hover_text("Ambient occlusion (red): creases get less ambient light and fewer reflections (GPU).");
                    texture_slot(ui, "occlusion_tex", &mut d.textures.occlusion, &pngs);
                    ui.end_row();
                    ui.label("Occlusion Strength").on_hover_text("0 = ignore the occlusion map, 1 = use it fully.");
                    slider(ui, &mut d.values.occlusion_strength, "How much of the occlusion map is used.");
                    ui.end_row();
                    ui.label("Emission Map").on_hover_text("Glow painted in a texture, × Emission (GPU). With black Emission the texture glows at its own color.");
                    texture_slot(ui, "emission_tex", &mut d.textures.emission, &pngs);
                    ui.end_row();
                    ui.label("Double Sided").on_hover_text("Both sides are drawn (leaves, grass, fences). With a color texture its see-through pixels also leave holes in the shadows (GPU), and some sun shines through.");
                    ui.checkbox(&mut d.values.double_sided, "");
                    ui.end_row();
                    ui.label("Wind").on_hover_text("How much it sways in the WorldEnvironment's wind, growing with height above the mesh's origin: 0 still, grass about 0.3, bushes 0.15, trees 0.03.");
                    ui.add(egui::Slider::new(&mut d.values.wind, 0.0..=1.0));
                    ui.end_row();
                });
                if let Some(e) = &ed.error {
                    ui.label(RichText::new(e).color(theme::warning()));
                }
            });
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let dirty = ed.dirty();
            if ui.add_enabled(dirty, egui::Button::new(format!("{}  Save", icons::SAVE)).min_size(egui::vec2(90.0, 28.0))).on_hover_text("Write the material file.").clicked() {
                save = true;
            }
            if ui.add_enabled(dirty, egui::Button::new(format!("{}  Revert", icons::RESET))).on_hover_text("Go back to the values in the file.").clicked() {
                revert = true;
            }
            if dirty {
                ui.label(RichText::new("Unsaved changes are dropped when the window closes.").color(theme::text_dim()));
            }
        });
    });
    if save {
        match ed.doc.save(&app.scene.base) {
            Ok(()) => {
                ed.saved = ed.doc.clone();
                app.log(format!("Saved {}.", ed.doc.rel));
            }
            Err(e) => app.log(format!("Could not save the material: {e}")),
        }
    }
    if revert {
        ed.doc = ed.saved.clone();
    }
    if open {
        app.material_editor = Some(ed);
    } else if ed.dirty() {
        // Closed without saving: the scene shows the file again.
        if let Err(e) = app.scene.revert_material(&ed.doc.rel) {
            app.log(format!("Could not reload {}: {e}", ed.doc.rel));
        }
    }
}
