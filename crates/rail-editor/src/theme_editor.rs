//! Theme editor: a window for one `.rtheme` file — its font and the default
//! look of each kind of UI control. Controls that use the theme (set on
//! them or on a control above them) take these values unless they override
//! a field in the Inspector. Open it by double-clicking a .rtheme file, or
//! with Edit next to a control's Theme in the Inspector.

use crate::app::EditorApp;
use crate::{icons, theme};
use eframe::egui::{self, RichText};
use rail_editor_model::ui_tools::ThemeDoc;
use rail_math::Vec4;
use rail_scene::theme::THEMED;
use rail_scene::Widget;

pub struct ThemeEditor {
    pub doc: ThemeDoc,
}

/// Open the editor for `rel` (replacing one that is open).
pub fn open(app: &mut EditorApp, rel: &str) {
    match ThemeDoc::open(&app.scene.base, rel) {
        Ok(doc) => app.theme_editor = Some(ThemeEditor { doc }),
        Err(e) => app.log(format!("Could not open the theme: {e}")),
    }
}

fn color(ui: &mut egui::Ui, label: &str, tip: &str, c: &mut Vec4) {
    ui.label(label).on_hover_text(tip);
    let mut a = [c.x, c.y, c.z, c.w];
    if ui.color_edit_button_rgba_unmultiplied(&mut a).changed() {
        *c = Vec4::new(a[0], a[1], a[2], a[3]);
    }
    ui.end_row();
}

fn num(ui: &mut egui::Ui, label: &str, v: &mut f32, hi: f32) {
    ui.label(label);
    ui.add(egui::DragValue::new(v).speed(0.5).range(0.0..=hi));
    ui.end_row();
}

/// The style fields of one control type.
fn style_ui(ui: &mut egui::Ui, w: &mut Widget) {
    match w {
        Widget::Panel { color: c, border, border_width, radius } => {
            color(ui, "Color", "Fill color.", c);
            color(ui, "Border", "Border color.", border);
            num(ui, "Border Width", border_width, 64.0);
            num(ui, "Corner Radius", radius, 256.0);
        }
        Widget::Label { color: c, size, .. } => {
            color(ui, "Color", "Text color.", c);
            num(ui, "Font Size", size, 256.0);
        }
        Widget::Button { color: c, text_color, size, radius, .. } => {
            color(ui, "Color", "Button color (lighter when hovered, darker when pressed).", c);
            color(ui, "Text Color", "Text color.", text_color);
            num(ui, "Font Size", size, 256.0);
            num(ui, "Corner Radius", radius, 256.0);
        }
        Widget::ProgressBar { fill, back, radius, .. } => {
            color(ui, "Fill", "The filled part.", fill);
            color(ui, "Background", "The empty part.", back);
            num(ui, "Corner Radius", radius, 256.0);
        }
        _ => {}
    }
}

/// Draw the window (if open). Called every frame.
pub fn show(app: &mut EditorApp, ctx: &egui::Context) {
    let Some(mut ed) = app.theme_editor.take() else { return };
    let fonts: Vec<String> = app.files.iter().filter(|f| !f.is_dir() && f.rel.to_ascii_lowercase().ends_with(".rsdf")).map(|f| f.rel.clone()).collect();
    let mut open = true;
    let (mut save, mut revert) = (false, false);
    let title = format!("{}  Theme: {}{}", icons::CONTROL, ed.doc.rel, if ed.doc.dirty() { " (*)" } else { "" });
    egui::Window::new(title).id(egui::Id::new("theme_editor")).open(&mut open).resizable(false).default_width(360.0).show(ctx, |ui| {
        let font = &mut ed.doc.theme.font;
        ui.horizontal(|ui| {
            ui.label("Font").on_hover_text("A .rsdf font (drop a .ttf/.otf on the editor to make one). Empty: the built-in font.");
            let shown = if font.is_empty() { "(built-in)".to_string() } else { font.clone() };
            let r = egui::ComboBox::from_id_salt("theme_font").width(220.0).selected_text(shown).show_ui(ui, |ui| {
                if ui.selectable_label(font.is_empty(), "(built-in)").clicked() {
                    font.clear();
                }
                for f in &fonts {
                    if ui.selectable_label(*font == *f, f.as_str()).clicked() {
                        *font = f.clone();
                    }
                }
            });
            if let Some(path) = r.response.dnd_release_payload::<String>() {
                if path.to_ascii_lowercase().ends_with(".rsdf") {
                    *font = path.to_string();
                }
            }
        });
        if !font.is_empty() && !fonts.contains(font) {
            ui.label(RichText::new(format!("{font} is not in the project: the built-in font is used.")).color(theme::warning()));
        }
        ui.separator();
        for (i, name) in THEMED.iter().enumerate() {
            egui::CollapsingHeader::new(*name).id_salt(("theme_type", i)).default_open(i < 2).show(ui, |ui| {
                egui::Grid::new(("theme_grid", i)).num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| style_ui(ui, &mut ed.doc.theme.styles[i]));
            });
        }
        ui.separator();
        ui.label(RichText::new("Controls using this theme take these values, except fields they change themselves.").color(theme::text_dim()));
        ui.horizontal(|ui| {
            save = ui.add_enabled(ed.doc.dirty(), egui::Button::new("Save")).clicked();
            revert = ui.add_enabled(ed.doc.dirty(), egui::Button::new("Revert")).clicked();
        });
    });
    if revert {
        ed.doc.revert();
    }
    if save {
        match ed.doc.save(&mut app.scene) {
            Ok(()) => {
                // The font may have changed: the 2D view loads it again.
                app.view2d.ui.reload_fonts();
                app.log(format!("Saved {}.", ed.doc.rel));
            }
            Err(e) => app.log(format!("ERROR: could not save the theme: {e}")),
        }
    }
    if open {
        app.theme_editor = Some(ed);
    } else if ed.doc.dirty() {
        app.log(format!("Closed {} without saving.", ed.doc.rel));
    }
}
