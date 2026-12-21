//! FileSystem dock: the project's folders and files. Double-click a scene to
//! open it, a script to edit it. Images show a small thumbnail.

use crate::app::EditorApp;
use crate::{icons, theme};
use eframe::egui::{self, RichText, Sense};
use rail_editor_model::files::{FileEntry, FileKind};
use std::collections::HashMap;

pub fn kind_icon(k: FileKind) -> &'static str {
    match k {
        FileKind::Folder => icons::FOLDER,
        FileKind::Scene => icons::SCENE,
        FileKind::Script => icons::SCRIPT_BADGE,
        FileKind::Image => icons::SPRITE,
        FileKind::Material => icons::PALETTE,
        FileKind::Animation => icons::ANIMATION,
        FileKind::Font => icons::FONT,
        FileKind::Theme => icons::CONTROL,
        FileKind::Model => icons::MESH,
        FileKind::Sound => icons::AUDIO,
        FileKind::Project => icons::SETTINGS,
        FileKind::Other => icons::FILE,
    }
}

/// Small image previews, loaded once per file.
#[derive(Default)]
pub struct Thumbnails {
    map: HashMap<String, Option<egui::TextureHandle>>,
}

impl Thumbnails {
    pub fn clear(&mut self) {
        self.map.clear();
    }

    fn get(&mut self, ctx: &egui::Context, root: &std::path::Path, e: &FileEntry) -> Option<egui::TextureHandle> {
        self.map
            .entry(e.rel.clone())
            .or_insert_with(|| {
                // PNG or JPG, shrunk to a small preview (big photos stay cheap).
                let img = crate::texture_dialog::decode(&e.abs(root)).ok()?;
                Some(crate::texture_dialog::to_egui(ctx, format!("thumb:{}", e.rel), img, 96, false))
            })
            .clone()
    }
}

pub fn filesystem(app: &mut EditorApp, ui: &mut egui::Ui) {
    crate::panels::header(ui, icons::FOLDER, "FileSystem", "The files in your project folder. Double-click a scene to open it, or a script to edit it.");
    if app.files_dirty {
        app.refresh_files();
    }
    ui.horizontal(|ui| {
        if ui.add(egui::Button::new(icons::REDO).min_size(egui::vec2(28.0, 24.0))).on_hover_text("Refresh: read the project folder again.").clicked() {
            app.files_dirty = true;
        }
        ui.add(egui::TextEdit::singleline(&mut app.file_filter).hint_text(format!("{}  Filter files", icons::SEARCH)).desired_width(f32::INFINITY));
    });
    ui.label(RichText::new(format!("{}  {}", icons::FOLDER, app.scene.base.display())).color(theme::text_dim()).small()).on_hover_text("The project folder.");
    let filter = app.file_filter.trim().to_lowercase();
    let mut open: Option<FileEntry> = None;
    let mut reimport: Option<String> = None;
    let mut toggle: Option<String> = None;
    let entries = app.files.clone();
    let root = app.scene.base.clone();
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        if entries.is_empty() {
            crate::panels::hint(ui, "This folder is empty.");
        }
        let mut hidden_below: Option<usize> = None;
        for e in &entries {
            if filter.is_empty() {
                // Skip the contents of collapsed folders.
                if let Some(d) = hidden_below {
                    if e.depth > d {
                        continue;
                    }
                    hidden_below = None;
                }
                if e.is_dir() && app.fs_collapsed.contains(&e.rel) {
                    hidden_below = Some(e.depth);
                }
            } else if e.is_dir() || !e.name.to_lowercase().contains(&filter) {
                continue;
            }
            let depth = if filter.is_empty() { e.depth } else { 0 };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_space(depth as f32 * 14.0);
                if e.is_dir() {
                    let arrow = if app.fs_collapsed.contains(&e.rel) { "⏵" } else { "⏷" };
                    ui.label(RichText::new(arrow).color(theme::text_dim()));
                } else {
                    ui.add_space(12.0);
                }
                let thumb = if e.kind == FileKind::Image { app.thumbnails.get(ui.ctx(), &root, e) } else { None };
                if let Some(t) = &thumb {
                    ui.add(egui::Image::new((t.id(), egui::vec2(16.0, 16.0))));
                }
                let text = if thumb.is_some() { e.name.clone() } else { format!("{}  {}", kind_icon(e.kind), e.name) };
                let selected = app.fs_selected.as_deref() == Some(e.rel.as_str());
                let r = ui.selectable_label(selected, text).interact(Sense::click_and_drag());
                if !e.is_dir() && r.drag_started() {
                    // Drop on a script or file property in the Inspector,
                    // or a model or scene into the view / onto a node in the Scene panel.
                    r.dnd_set_drag_payload(e.rel.clone());
                }
                let tip = match e.kind {
                    FileKind::Folder => "Folder. Click to open or close it.",
                    FileKind::Scene => "Scene. Double-click to open it. Drag it into the view or onto a node in the Scene panel to add it to the open scene as an instance.",
                    FileKind::Script => "Script. Double-click to edit it.",
                    FileKind::Image => "Image. Double-click for its import settings (filter, repeat, size); JPG files can be converted to PNG there.",
                    FileKind::Material => "Material. Double-click to edit it; drop it on a MeshInstance3D's Material in the Inspector.",
                    FileKind::Animation => "Animation (.ranim: add it to an Animator) or animation tree (.rtree: set it on an AnimationTree). Drop it on the Inspector.",
                    FileKind::Font => "Font. Double-click a .ttf/.otf to make a UI font (.rsdf) from it; pick a .rsdf as a theme's font.",
                    FileKind::Theme => "UI theme. Double-click to edit it; set it on a UI control (and so on its children) in the Inspector.",
                    FileKind::Model => "3D model (.glb, .gltf, .obj). Drag it into the 3D view or onto a node in the Scene panel, or double-click to add it under the selected node. Animated glTF models get an Animator.",
                    FileKind::Sound => "Sound (.wav or .ogg). Drop it on an AudioSource's Stream in the Inspector.",
                    FileKind::Project => "Project settings.",
                    FileKind::Other => "File.",
                };
                let r = match &thumb {
                    Some(t) => r.on_hover_ui(|ui| {
                        ui.label(&e.rel);
                        ui.add(egui::Image::new((t.id(), egui::vec2(96.0, 96.0))));
                    }),
                    None => r.on_hover_text(format!("{}\n{tip}", e.rel)),
                };
                if r.clicked() {
                    app.fs_selected = Some(e.rel.clone());
                    if e.is_dir() {
                        toggle = Some(e.rel.clone());
                    }
                }
                if r.double_clicked() && !e.is_dir() {
                    open = Some(e.clone());
                }
                r.context_menu(|ui| {
                    if e.kind == FileKind::Model && ui.button(format!("{}   Add to Scene", icons::ADD)).on_hover_text("Add this model under the selected node (double-click does the same).").clicked() {
                        open = Some(e.clone());
                        ui.close_menu();
                    }
                    if e.kind == FileKind::Model && ui.button(format!("{}   Import Settings…", icons::SETTINGS)).on_hover_text("Scale (cm → m) and up axis (Z up) of this model.").clicked() {
                        let abs = app.scene.base.join(&e.rel).to_string_lossy().into_owned();
                        match rail_assets::model_import::ModelImport::read(&abs) {
                            Ok(settings) => app.dialog = Some(crate::dialogs::Dialog::ModelImport { rel: e.rel.clone(), settings }),
                            Err(err) => app.log(format!("ERROR: {err}")),
                        }
                        ui.close_menu();
                    }
                    if e.kind == FileKind::Sound && ui.button(format!("{}   Import Settings…", icons::SETTINGS)).on_hover_text("Volume, normalize, trim silence, mono and sample rate of this sound.").clicked() {
                        let p = app.scene.base.join(rail_scene::library::sound_import_path(&e.rel));
                        let settings = rail_scene::library::read_sound_import(&p).unwrap_or_default();
                        app.dialog = Some(crate::dialogs::Dialog::SoundImport { rel: e.rel.clone(), settings });
                        ui.close_menu();
                    }
                    let gltf = e.rel.to_ascii_lowercase().ends_with(".glb") || e.rel.to_ascii_lowercase().ends_with(".gltf");
                    if gltf && ui.button(format!("{}   Re-import Materials", icons::RESET)).on_hover_text("Make this model's textures and .rmat materials again from the file (in the folder next to it). Changes you made to them are lost.").clicked() {
                        reimport = Some(e.rel.clone());
                        ui.close_menu();
                    }
                    let can_open = matches!(e.kind, FileKind::Scene | FileKind::Script | FileKind::Image | FileKind::Material);
                    if ui.add_enabled(can_open, egui::Button::new(format!("{}   Open", icons::OPEN))).on_hover_text("Open this file in the editor.").clicked() {
                        open = Some(e.clone());
                        ui.close_menu();
                    }
                });
            });
        }
    });
    if let Some(t) = toggle {
        if !app.fs_collapsed.remove(&t) {
            app.fs_collapsed.insert(t);
        }
    }
    if let Some(e) = open {
        app.open_file(&e);
    }
    if let Some(rel) = reimport {
        app.reimport_model(&rel);
    }
}
