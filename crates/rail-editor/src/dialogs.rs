//! Small dialogs: Save Scene As, Open Scene, "save changes?", Attach Script.

use crate::app::EditorApp;
use crate::{icons, theme};
use eframe::egui::{self, RichText};
use rail_scene::NodeId;
use rail_editor_model::files::{folders, safe_file_name, scenes};
use rail_editor_model::scripts::{self, ScriptTemplate};
use rail_editor_model::SceneTemplate;
use std::path::PathBuf;

/// What to do once a scene was saved or the user decided about changes.
#[derive(Clone, Debug, PartialEq)]
pub enum Then {
    Nothing,
    Play,
    NewScene(SceneTemplate),
    OpenScene(PathBuf),
    Quit,
    ProjectList,
}

pub enum Dialog {
    /// `branch`: Save Branch as Scene for that node instead of the scene.
    SaveAs { name: String, folder: String, folders: Vec<String>, then: Then, branch: Option<NodeId> },
    /// `instance`: Instance Scene under that node instead of opening it.
    OpenScene { search: String, list: Vec<String>, chosen: Option<String>, instance: Option<NodeId> },
    Unsaved { then: Then },
    AttachScript { node: NodeId, path: String, template: ScriptTemplate },
    ProjectSettings { info: rail_editor_model::project::ProjectInfo, scenes: Vec<String> },
    Export(crate::export_dialog::ExportState),
    Texture(crate::texture_dialog::TextureState),
    /// A model's import settings (`<model>.import`): (project-relative path, settings).
    ModelImport { rel: String, settings: rail_assets::model_import::ModelImport },
    SoundImport { rel: String, settings: rail_audio::SoundImport },
}

impl Dialog {
    pub fn save_as(app: &EditorApp, then: Then) -> Dialog {
        let existing = app.scene.rel_path();
        let (folder, name) = match existing {
            Some(r) => match r.rsplit_once('/') {
                Some((d, n)) => (d.to_string(), n.to_string()),
                None => (String::new(), r),
            },
            None => {
                let base = if app.scene.base.join("main.rscn").exists() { rail_editor_model::files::snake(&app.scene.name) } else { "main".to_string() };
                (String::new(), format!("{base}.rscn"))
            }
        };
        Dialog::SaveAs { name, folder, folders: folders(&app.scene.base), then, branch: None }
    }

    /// Scene > Save Branch as Scene: the node and its children to a file.
    pub fn save_branch(app: &EditorApp, node: NodeId) -> Dialog {
        let name = format!("{}.rscn", rail_editor_model::files::snake(app.scene.name_of(node)));
        // Next to the scene's own file.
        let folder = app.scene.rel_path().and_then(|r| r.rsplit_once('/').map(|(d, _)| d.to_string())).unwrap_or_default();
        Dialog::SaveAs { name, folder, folders: folders(&app.scene.base), then: Then::Nothing, branch: Some(node) }
    }

    pub fn open_scene(app: &EditorApp) -> Dialog {
        Dialog::OpenScene { search: String::new(), list: scenes(&app.scene.base), chosen: None, instance: None }
    }

    /// Scene > Instance Scene: pick a scene file to add under `parent`.
    pub fn instance_scene(app: &EditorApp, parent: NodeId) -> Dialog {
        let me = app.scene.rel_path();
        let list = scenes(&app.scene.base).into_iter().filter(|f| Some(f) != me.as_ref()).collect();
        Dialog::OpenScene { search: String::new(), list, chosen: None, instance: Some(parent) }
    }

    pub fn attach_script(app: &EditorApp, node: NodeId) -> Dialog {
        let name = app.scene.name_of(node).to_string();
        let is_2d = app.scene.kind_of(node).is_some_and(|k| rail_editor_model::nodes::is_2d(&k));
        Dialog::AttachScript { node, path: scripts::default_path(&name), template: if is_2d { ScriptTemplate::Controller2D } else { ScriptTemplate::Rotate } }
    }
}

fn window(title: String) -> egui::Window<'static> {
    egui::Window::new(title).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).default_width(440.0)
}

pub fn show(app: &mut EditorApp, ctx: &egui::Context) {
    let Some(mut dlg) = app.dialog.take() else { return };
    let mut keep = true;
    let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    match &mut dlg {
        Dialog::Export(st) => {
            if !crate::export_dialog::show(app, ctx, st) {
                keep = false;
            }
        }
        Dialog::Texture(st) => {
            if !crate::texture_dialog::show(app, ctx, st) || esc {
                keep = false;
            }
        }
        Dialog::ModelImport { rel, settings } => {
            use rail_assets::model_import::UpAxis;
            let mut apply = false;
            window(format!("{}  Import Settings: {rel}", icons::SETTINGS)).show(ctx, |ui| {
                ui.label(egui::RichText::new("How the model is read. The file itself is not changed; the settings go next to it (.import).").color(theme::text_dim()));
                ui.add_space(6.0);
                egui::Grid::new("model_import").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("Scale").on_hover_text("Multiplies the whole model. Made in centimeters: 0.01. Too small: 100.");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut settings.scale).speed(0.001).range(0.0001..=10000.0).max_decimals(4));
                        for (label, v) in [("cm → m", 0.01), ("1", 1.0), ("× 100", 100.0)] {
                            if ui.small_button(label).clicked() {
                                settings.scale = v;
                            }
                        }
                    });
                    ui.end_row();
                    ui.label("Up axis").on_hover_text("Z: the model was made with Z up (3ds Max, some exporters) and lies on its back; it is turned so its up is Rail's +Y.");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut settings.up, UpAxis::Y, "Y (glTF, Blender export)");
                        ui.radio_value(&mut settings.up, UpAxis::Z, "Z");
                    });
                    ui.end_row();
                });
                ui.add_space(6.0);
                ui.label(egui::RichText::new("Skinned models are turned above their skeleton: bones, animations and attachments fit.").small().color(theme::text_dim()));
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("Reset").on_hover_text("Scale 1, Y up (removes the .import file).").clicked() {
                        *settings = Default::default();
                    }
                    if ui.button("Apply").clicked() {
                        apply = true;
                    }
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                });
            });
            if apply {
                let abs = app.scene.base.join(&*rel).to_string_lossy().into_owned();
                match settings.write(&abs) {
                    Ok(()) => {
                        app.log(format!("Import settings of {rel} saved; scenes using it show it now."));
                        let msgs = app.scene.reload_model_file(&abs);
                        for m in msgs {
                            app.log(m);
                        }
                        app.refresh_files();
                        keep = false;
                    }
                    Err(e) => app.log(format!("ERROR: {e}")),
                }
            }
            if esc {
                keep = false;
            }
        }
        Dialog::SoundImport { rel, settings } => {
            let mut apply = false;
            window(format!("{}  Import Settings: {rel}", icons::SETTINGS)).show(ctx, |ui| {
                ui.label(egui::RichText::new("How the sound is read. The file itself is not changed; the settings go next to it (.import).").color(theme::text_dim()));
                ui.add_space(6.0);
                egui::Grid::new("sound_import").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("Volume").on_hover_text("Louder or quieter, in decibels (+6 dB: about twice as loud; -6 dB: half).");
                    ui.add(egui::DragValue::new(&mut settings.gain_db).speed(0.1).range(-60.0..=24.0).suffix(" dB").max_decimals(1));
                    ui.end_row();
                    ui.label("Normalize").on_hover_text("Make it as loud as it can be first (its loudest moment at full volume); Volume is applied after.");
                    ui.checkbox(&mut settings.normalize, "");
                    ui.end_row();
                    ui.label("Trim Silence").on_hover_text("Cut the silence at the start and the end (sounds start at once).");
                    ui.checkbox(&mut settings.trim, "");
                    ui.end_row();
                    ui.label("Mono").on_hover_text("Mix the channels into one: half the memory. 3D sounds are placed by the engine anyway.");
                    ui.checkbox(&mut settings.mono, "");
                    ui.end_row();
                    ui.label("Max Rate").on_hover_text("Highest sample rate kept; higher is converted down (less memory, a little less treble). Off: as it is.");
                    ui.horizontal(|ui| {
                        for (label, v) in [("Off", 0u32), ("44100", 44_100), ("22050", 22_050), ("11025", 11_025)] {
                            ui.selectable_value(&mut settings.max_rate, v, label);
                        }
                    });
                    ui.end_row();
                });
                ui.add_space(6.0);
                ui.label(egui::RichText::new("An Ogg file with settings is read whole when the scene loads instead of streamed.").small().color(theme::text_dim()));
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("Reset").on_hover_text("As the file is (removes the .import file).").clicked() {
                        *settings = Default::default();
                    }
                    if ui.button("Apply").clicked() {
                        apply = true;
                    }
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                });
            });
            if apply {
                let p = app.scene.base.join(rail_scene::library::sound_import_path(rel));
                match rail_scene::library::write_sound_import(&p, settings) {
                    Ok(()) => {
                        app.log(format!("Import settings of {rel} saved; the game and previews use them now."));
                        app.refresh_files();
                        keep = false;
                    }
                    Err(e) => app.log(format!("ERROR: {e}")),
                }
            }
            if esc {
                keep = false;
            }
        }
        Dialog::SaveAs { name, folder, folders, then, branch } => {
            let mut save = false;
            let title = if branch.is_some() { "Save Branch as Scene" } else { "Save Scene As" };
            window(format!("{}  {title}", icons::SAVE)).show(ctx, |ui| {
                if let Some(b) = *branch {
                    ui.label(RichText::new(format!("“{}” and its children go to a scene file of their own; an instance of it takes their place here.", app.scene.name_of(b))).color(theme::text_dim()));
                    ui.add_space(4.0);
                }
                egui::Grid::new("save_as").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                    ui.label("Folder").on_hover_text("Where in the project the scene file goes.");
                    egui::ComboBox::from_id_salt("save_folder").selected_text(if folder.is_empty() { "(project folder)".to_string() } else { folder.clone() }).show_ui(ui, |ui| {
                        for f in folders.iter() {
                            ui.selectable_value(folder, f.clone(), if f.is_empty() { "(project folder)".to_string() } else { f.clone() });
                        }
                    });
                    ui.end_row();
                    ui.label("File name").on_hover_text("Scene files end with .rscn");
                    let r = ui.add(egui::TextEdit::singleline(name).desired_width(260.0));
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        save = true;
                    }
                    ui.end_row();
                });
                let mut file = safe_file_name(name);
                if !file.to_lowercase().ends_with(".rscn") {
                    file.push_str(".rscn");
                }
                let rel = if folder.is_empty() { file.clone() } else { format!("{folder}/{file}") };
                let exists = app.scene.base.join(&rel).exists() && app.scene.rel_path().as_deref() != Some(rel.as_str());
                ui.label(RichText::new(format!("Saves to: {rel}")).color(theme::text_dim()));
                if exists {
                    let more = if branch.is_some() { " Its instances in other scenes change too." } else { "" };
                    ui.label(RichText::new(format!("A file with this name exists and will be replaced.{more}")).color(theme::warning()));
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(format!("{}  Save", icons::SAVE)).min_size(egui::vec2(90.0, 28.0))).on_hover_text("Save the scene (Enter).").clicked() {
                        save = true;
                    }
                    if ui.button("Cancel").on_hover_text("Close without saving (Esc).").clicked() {
                        keep = false;
                    }
                });
                if save {
                    *name = rel;
                }
            });
            if let (true, Some(b)) = (save, *branch) {
                let rel = name.clone();
                if app.save_branch(b, &rel) {
                    app.dialog = None;
                    return;
                }
                // Keep the dialog (the error is in Output); show the name again.
                *name = rel.rsplit('/').next().unwrap_or(&rel).to_string();
            } else if save {
                let rel = name.clone();
                let path = app.scene.base.join(&rel);
                match app.scene.save_as(&path) {
                    Ok(()) => {
                        app.log(format!("Saved {rel}."));
                        app.files_dirty = true;
                        let then = then.clone();
                        app.dialog = None;
                        app.run_then(then);
                        return;
                    }
                    Err(e) => app.log(format!("Could not save: {e}")),
                }
            }
        }
        Dialog::OpenScene { search, list, chosen, instance } => {
            let mut open = None;
            let (title, verb) = if instance.is_some() { ("Instance Scene", "Add") } else { ("Open Scene", "Open") };
            window(format!("{}  {title}", icons::OPEN)).show(ctx, |ui| {
                if instance.is_some() {
                    ui.label(RichText::new("Adds the scene as one node, linked to its file: change it there and every instance follows.").color(theme::text_dim()));
                    ui.add_space(4.0);
                }
                ui.add(egui::TextEdit::singleline(search).hint_text(format!("{}  Search scenes", icons::SEARCH)).desired_width(f32::INFINITY));
                let s = search.to_lowercase();
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    if list.is_empty() {
                        ui.label(RichText::new("This project has no scene files yet.").color(theme::text_dim()));
                    }
                    for f in list.iter().filter(|f| f.to_lowercase().contains(&s)) {
                        let r = ui.selectable_label(chosen.as_deref() == Some(f.as_str()), format!("{}  {f}", icons::SCENE));
                        if r.clicked() {
                            *chosen = Some(f.clone());
                        }
                        if r.double_clicked() {
                            open = Some(f.clone());
                        }
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(chosen.is_some(), egui::Button::new(format!("{}  {verb}", icons::OPEN)).min_size(egui::vec2(90.0, 28.0))).on_hover_text(format!("{verb} the chosen scene.")).clicked() {
                        open = chosen.clone();
                    }
                    if ui.button("Cancel").on_hover_text("Close (Esc).").clicked() {
                        keep = false;
                    }
                });
            });
            if let Some(f) = open {
                app.dialog = None;
                if let Some(parent) = *instance {
                    app.add_scene_instance(&f, parent, rail_math::Vec3::ZERO);
                    return;
                }
                let p = app.scene.base.join(f);
                app.request(Then::OpenScene(p));
                return;
            }
        }
        Dialog::Unsaved { then } => {
            let mut choice = 0;
            let what = match then {
                Then::Quit => "closing the editor",
                Then::NewScene(_) => "starting a new scene",
                Then::OpenScene(_) => "opening another scene",
                Then::ProjectList => "going back to the project list",
                _ => "continuing",
            };
            window(format!("{}  Unsaved Changes", icons::INFO)).show(ctx, |ui| {
                ui.label(format!("“{}” has unsaved changes. Save them before {what}?", app.scene.title().trim_end_matches(" *")));
                if app.scripts.iter().any(|s| s.dirty()) {
                    ui.label(RichText::new("Some open scripts have unsaved changes too; Save saves them as well.").color(theme::text_dim()));
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(format!("{}  Save", icons::SAVE)).min_size(egui::vec2(90.0, 28.0))).clicked() {
                        choice = 1;
                    }
                    if ui.button("Don't Save").on_hover_text("Throw the changes away.").clicked() {
                        choice = 2;
                    }
                    if ui.button("Cancel").on_hover_text("Go back to editing.").clicked() {
                        keep = false;
                    }
                });
            });
            let then = then.clone();
            match choice {
                1 => {
                    app.dialog = None;
                    app.save_all_scripts();
                    if app.scene.path.is_some() {
                        match app.scene.save() {
                            Ok(_) => app.run_then(then),
                            Err(e) => app.log(format!("Could not save: {e}")),
                        }
                    } else {
                        app.dialog = Some(Dialog::save_as(app, then));
                    }
                    return;
                }
                2 => {
                    app.dialog = None;
                    app.scene.dirty = false;
                    for s in &mut app.scripts {
                        s.text = s.saved.clone();
                    }
                    app.run_then(then);
                    return;
                }
                _ => {}
            }
        }
        Dialog::AttachScript { node, path, template } => {
            let mut create = false;
            let node_name = app.scene.name_of(*node).to_string();
            window(format!("{}  Attach Script", icons::SCRIPT_BADGE)).show(ctx, |ui| {
                ui.label(format!("A script makes “{node_name}” do things while the game runs."));
                ui.add_space(4.0);
                ui.label(RichText::new("Start from").family(theme::bold()));
                for t in ScriptTemplate::ALL {
                    ui.radio_value(template, t, t.label()).on_hover_text(t.description());
                    if *template == t {
                        ui.label(RichText::new(format!("      {}", t.description())).color(theme::text_dim()));
                    }
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("File").on_hover_text("Where the script file goes, inside the project.");
                    ui.add(egui::TextEdit::singleline(path).desired_width(280.0));
                });
                let exists = app.scene.base.join(path.as_str()).exists();
                if exists {
                    ui.label(RichText::new("This file already exists: it will be attached as it is.").color(theme::warning()));
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(format!("{}  Create and Attach", icons::ADD)).min_size(egui::vec2(150.0, 28.0))).on_hover_text("Create the script file, attach it and open it in the Script workspace.").clicked() {
                        create = true;
                    }
                    if ui.button("Cancel").on_hover_text("Close without attaching (Esc).").clicked() {
                        keep = false;
                    }
                });
            });
            if create {
                let mut rel = path.trim().replace('\\', "/");
                if !rel.ends_with(".rail") && !rel.ends_with(".rail") {
                    rel.push_str(".rail");
                }
                match scripts::create(&app.scene.base, &rel, *template, &node_name) {
                    Ok(made) => {
                        app.scene.set_script(*node, Some(&rel));
                        app.log(if made { format!("Created {rel} and attached it to “{node_name}”.") } else { format!("Attached {rel} to “{node_name}”.") });
                        app.files_dirty = true;
                        app.dialog = None;
                        app.open_script(&rel);
                        return;
                    }
                    Err(e) => app.log(format!("Could not create the script: {e}")),
                }
            }
        }
        Dialog::ProjectSettings { info, scenes } => {
            let mut save = false;
            window(format!("{}  Project Settings", icons::SETTINGS)).show(ctx, |ui| {
                egui::Grid::new("proj_settings").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("Name").on_hover_text("The project's name.");
                    ui.add(egui::TextEdit::singleline(&mut info.name).desired_width(260.0));
                    ui.end_row();
                    ui.label("Main scene").on_hover_text("The scene the game starts with.");
                    egui::ComboBox::from_id_salt("main_scene").selected_text(info.main_scene.clone()).show_ui(ui, |ui| {
                        for sc in scenes.iter() {
                            ui.selectable_value(&mut info.main_scene, sc.clone(), sc);
                        }
                    });
                    ui.end_row();
                    ui.label("Window size").on_hover_text("Size of the game window, in pixels.");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut info.window.0).range(320..=7680).suffix(" px"));
                        ui.label("×");
                        ui.add(egui::DragValue::new(&mut info.window.1).range(200..=4320).suffix(" px"));
                    });
                    ui.end_row();
                    ui.label("Renderer").on_hover_text("What draws the game's 3D. The editor's viewport always uses the software renderer.");
                    let current = rail_editor_model::project::RENDERERS.iter().find(|r| r.0 == info.renderer).map_or("Auto", |r| r.1);
                    egui::ComboBox::from_id_salt("renderer").selected_text(current).show_ui(ui, |ui| {
                        for (value, label, help) in rail_editor_model::project::RENDERERS {
                            ui.selectable_value(&mut info.renderer, value.to_string(), label).on_hover_text(help);
                        }
                    });
                    ui.end_row();
                    ui.label("VSync").on_hover_text("When the game is drawn on the GPU: wait for the screen's refresh. No tearing and no frames the screen cannot show (a cooler, quieter GPU). Off: as many frames as the computer makes.");
                    ui.checkbox(&mut info.vsync, "Wait for the screen's refresh").on_hover_text("Also: rail-run --vsync on|off");
                    ui.end_row();
                    ui.label("Esc").on_hover_text("Off (default): Esc is the game's own (Input Map action \"pause\", e.g. a pause menu); the game ends when its window is closed or a script calls Game.quit(). On: Esc ends the game at once.");
                    ui.checkbox(&mut info.esc_quits, "Esc ends the game");
                    ui.end_row();
                    ui.label("Light shadows").on_hover_text("Software renderer only (the GPU always draws them): omni and spot lights with Shadow on cast shadows. The nearest 2 lights; each costs frame time, so it is off by default.");
                    ui.checkbox(&mut info.light_shadows, "Omni/spot shadows in software");
                    ui.end_row();
                    ui.label("Language").on_hover_text("The language the game starts in: a column of the files in translations/ (key,en,tr,...). Empty: the first one. Scripts: Game.set_locale(\"tr\"), tr(\"KEY\").");
                    let langs = rail_script::i18n::Translations::load(&info.dir).0.langs;
                    let shown = if info.locale.is_empty() { "(first)".to_string() } else { info.locale.clone() };
                    egui::ComboBox::from_id_salt("locale").selected_text(shown).show_ui(ui, |ui| {
                        ui.selectable_value(&mut info.locale, String::new(), "(first)");
                        for l in langs {
                            ui.selectable_value(&mut info.locale, l.clone(), l);
                        }
                    });
                    ui.end_row();
                    ui.label("Save folder").on_hover_text("Name of the folder where the game's saves go (user:// in scripts). Empty: the project's name. Change it only before release: saves made earlier stay in the old folder.");
                    let hint = rail_script::storage::folder_name(&info.name);
                    ui.add(egui::TextEdit::singleline(&mut info.user_dir).hint_text(hint).desired_width(260.0));
                    ui.end_row();
                    ui.label("");
                    match info.user_folder() {
                        Some(f) => {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(f.display().to_string()).color(theme::text_dim()).small()).on_hover_text("user:// in scripts. The editor's Play and the exported game both use this folder.");
                                if ui.small_button(format!("{}  Open", icons::OPEN)).on_hover_text("Show the folder (it is made when the game first saves).").clicked() {
                                    let _ = std::fs::create_dir_all(&f);
                                    crate::export_dialog::open_folder(&f);
                                }
                            });
                        }
                        None => {
                            ui.label(RichText::new("No folder for application data was found on this computer: saving will not work.").color(theme::warning()));
                        }
                    }
                    ui.end_row();
                });
                ui.add_space(8.0);
                ui.label(RichText::new("Input Map").family(theme::bold())).on_hover_text("Actions your scripts check with Input.is_action_pressed(\"name\"), and the keys that trigger them (up to two each).");
                let keys: Vec<String> = rail_input::Key::ALL.iter().map(|k| k.name()).collect();
                let mut remove = None;
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    egui::Grid::new("input_map").num_columns(4).spacing([8.0, 4.0]).show(ui, |ui| {
                        for (i, (action, bound)) in info.input.iter_mut().enumerate() {
                            ui.add(egui::TextEdit::singleline(action).desired_width(130.0)).on_hover_text("Action name, used in scripts.");
                            for slot in 0..2 {
                                let current = bound.get(slot).cloned().unwrap_or_default();
                                egui::ComboBox::from_id_salt(("key", i, slot)).width(90.0).selected_text(if current.is_empty() { "(none)".to_string() } else { current.clone() }).show_ui(ui, |ui| {
                                    if ui.selectable_label(current.is_empty(), "(none)").clicked() && slot < bound.len() {
                                        bound.remove(slot);
                                    }
                                    for k in &keys {
                                        if ui.selectable_label(*k == current, k).clicked() {
                                            if slot < bound.len() {
                                                bound[slot] = k.clone();
                                            } else {
                                                bound.push(k.clone());
                                            }
                                        }
                                    }
                                });
                            }
                            if ui.button(icons::DELETE).on_hover_text("Remove this action.").clicked() {
                                remove = Some(i);
                            }
                            ui.end_row();
                        }
                    });
                });
                if let Some(i) = remove {
                    info.input.remove(i);
                }
                if ui.button(format!("{}  Add Action", icons::ADD)).on_hover_text("Add an input action.").clicked() {
                    info.input.push((format!("action_{}", info.input.len() + 1), Vec::new()));
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(format!("{}  Save", icons::SAVE)).min_size(egui::vec2(90.0, 28.0))).clicked() {
                        save = true;
                    }
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                });
            });
            if save {
                match info.save() {
                    Ok(()) => {
                        app.log("Saved the project settings.");
                        app.project = Some(info.clone());
                        app.files_dirty = true;
                        keep = false;
                    }
                    Err(e) => app.log(format!("Could not save the project settings: {e}")),
                }
            }
        }
    }
    if esc {
        keep = false;
    }
    if keep {
        app.dialog = Some(dlg);
    }
}
