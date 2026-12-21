//! Project → Export…: export presets (Windows / Linux, single file or
//! folder, output folder, file name), the game's name and icon, and the
//! Export button. The work is done by `rail_editor_model::export`.

use crate::app::EditorApp;
use crate::{icons, theme};
use eframe::egui::{self, RichText};
use rail_editor_model::export::{self, Layout, Platform, Preset};
use rail_editor_model::native;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::mpsc::{channel, Receiver};

pub struct ExportState {
    pub presets: Vec<Preset>,
    pub current: usize,
    /// Game name (project name: window title) and icon (PNG in the project).
    pub game_name: String,
    pub icon: String,
    /// Result of the last export: Ok(message, folder to open) or Err(message).
    pub result: Option<Result<(String, PathBuf), String>>,
    /// The project's Rust code building for the export (cargo --release),
    /// and the preset to export with when it is done.
    build: Option<(Child, Receiver<String>, Preset)>,
    /// Last lines of that build, shown in the dialog.
    build_lines: Vec<String>,
}

impl ExportState {
    pub fn new(app: &EditorApp) -> Option<ExportState> {
        let info = app.project.as_ref()?;
        Some(ExportState {
            presets: export::load_presets(&info.dir, &info.name),
            current: 0,
            game_name: info.name.clone(),
            icon: export::project_field(&info.dir, "icon").unwrap_or_default(),
            result: None,
            build: None,
            build_lines: Vec::new(),
        })
    }
}

/// The runner a preset will use: its own setting, else the first that exists.
fn find_runner(p: &Preset) -> Option<PathBuf> {
    if !p.runner.trim().is_empty() {
        return Some(PathBuf::from(p.runner.trim()));
    }
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    export::runner_candidates(&dir, p.platform).into_iter().find(|c| c.is_file())
}

pub fn open_folder(dir: &Path) {
    let program = if cfg!(windows) { "explorer" } else { "xdg-open" };
    let _ = std::process::Command::new(program).arg(dir).spawn();
}

/// Draw the dialog. Returns false when it should close.
pub fn show(app: &mut EditorApp, ctx: &egui::Context, st: &mut ExportState) -> bool {
    let Some(project_dir) = app.project.as_ref().map(|p| p.dir.clone()) else { return false };
    let mut keep = true;
    let mut do_export = false;
    egui::Window::new(format!("{}  Export Project", icons::EXPORT)).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).default_width(620.0).show(ctx, |ui| {
        ui.horizontal_top(|ui| {
            // ---- preset list
            ui.vertical(|ui| {
                ui.set_width(170.0);
                ui.label(RichText::new("Presets").family(theme::bold()));
                for (i, p) in st.presets.iter().enumerate() {
                    if ui.selectable_label(st.current == i, format!("{}  ({})", p.name, p.platform.label())).clicked() {
                        st.current = i;
                    }
                }
                ui.add_space(6.0);
                for pl in Platform::ALL {
                    if ui.button(format!("{}  Add {}", icons::ADD, pl.label())).on_hover_text(format!("A new preset that exports for {}.", pl.label())).clicked() {
                        st.presets.push(Preset::new(pl, &st.game_name));
                        st.current = st.presets.len() - 1;
                    }
                }
                if st.presets.len() > 1 && ui.button(format!("{}  Remove", icons::DELETE)).on_hover_text("Remove the selected preset.").clicked() {
                    st.presets.remove(st.current);
                    st.current = st.current.min(st.presets.len() - 1);
                }
            });
            ui.separator();
            // ---- selected preset
            ui.vertical(|ui| {
                let Some(p) = st.presets.get_mut(st.current) else { return };
                egui::Grid::new("export_preset").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                    ui.label("Preset name");
                    ui.add(egui::TextEdit::singleline(&mut p.name).desired_width(260.0));
                    ui.end_row();
                    ui.label("Platform").on_hover_text("The system the game runs on.");
                    egui::ComboBox::from_id_salt("export_platform").selected_text(p.platform.label()).show_ui(ui, |ui| {
                        for pl in Platform::ALL {
                            ui.selectable_value(&mut p.platform, pl, pl.label());
                        }
                    });
                    ui.end_row();
                    ui.label("Export as").on_hover_text("Single file: one program with the game inside. Folder: the program next to the game's files, plus a .zip.");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut p.layout, Layout::SingleFile, "Single file");
                        ui.radio_value(&mut p.layout, Layout::Folder, "Folder");
                    });
                    ui.end_row();
                    ui.label("Output folder").on_hover_text("Where the game is written. Relative paths are inside the project (the export folder is never packed into the game).");
                    ui.add(egui::TextEdit::singleline(&mut p.output).desired_width(260.0));
                    ui.end_row();
                    ui.label("File name").on_hover_text("Name of the game's program (without .exe).");
                    ui.add(egui::TextEdit::singleline(&mut p.file_name).desired_width(260.0));
                    ui.end_row();
                    ui.label("Runner").on_hover_text("The engine's game program the export starts from. Leave empty to use the one built next to the editor.");
                    ui.add(egui::TextEdit::singleline(&mut p.runner).hint_text("(automatic)").desired_width(260.0));
                    ui.end_row();
                });
                let native = native::has_native(&project_dir) && p.runner.trim().is_empty();
                match find_runner(p) {
                    _ if native && p.platform == Platform::host() => {
                        ui.label(RichText::new("Runner: the project's Rust code (native/), built with cargo --release when you export.").color(theme::text_dim()));
                    }
                    _ if native => {
                        ui.label(RichText::new(format!("⚠  This project has Rust code (native/): export it for {} on a {} computer (or set a Runner built there).", p.platform.label(), p.platform.label())).color(theme::warning()));
                    }
                    Some(r) if r.is_file() => {
                        let debug = r.components().any(|c| c.as_os_str() == "debug");
                        ui.label(RichText::new(format!("Runner: {}", r.display())).color(theme::text_dim()));
                        if debug {
                            ui.label(RichText::new(format!("⚠  This is a debug build (slower, opens a console). For a release runner: {}", export::runner_hint(p.platform))).color(theme::warning()));
                        }
                    }
                    Some(r) => {
                        ui.label(RichText::new(format!("⚠  Runner not found: {}", r.display())).color(theme::warning()));
                    }
                    None => {
                        ui.label(RichText::new(format!("⚠  No runner for {} yet — {}.", p.platform.label(), export::runner_hint(p.platform))).color(theme::warning()));
                    }
                }
                ui.add_space(8.0);
                ui.label(RichText::new("Game").family(theme::bold()));
                egui::Grid::new("export_game").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                    ui.label("Name").on_hover_text("The game's name: the window title (the project's name).");
                    ui.add(egui::TextEdit::singleline(&mut st.game_name).desired_width(260.0));
                    ui.end_row();
                    ui.label("Icon").on_hover_text("A PNG file in the project (for example icon.png), shown as the window and taskbar icon.");
                    ui.add(egui::TextEdit::singleline(&mut st.icon).hint_text("icon.png").desired_width(260.0));
                    ui.end_row();
                });
                if !st.icon.trim().is_empty() && !project_dir.join(st.icon.trim()).is_file() {
                    ui.label(RichText::new("⚠  That icon file is not in the project folder.").color(theme::warning()));
                }
            });
        });
        ui.separator();
        if st.build.is_some() {
            ui.label(RichText::new(format!("{}  Building the Rust code (native/) with cargo --release…", icons::SETTINGS)).color(theme::accent()));
            for l in &st.build_lines {
                ui.label(RichText::new(l).color(theme::text_dim()).small());
            }
        }
        match &st.result {
            Some(Ok((msg, dir))) => {
                ui.label(RichText::new(msg).color(theme::success()));
                if ui.button(format!("{}  Open Folder", icons::OPEN)).clicked() {
                    open_folder(dir);
                }
            }
            Some(Err(e)) => {
                ui.label(RichText::new(e).color(theme::warning()));
            }
            None => {}
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(st.build.is_none(), egui::Button::new(format!("{}  Export", icons::EXPORT)).min_size(egui::vec2(100.0, 28.0))).on_hover_text("Save, then build the game with the selected preset.").clicked() {
                do_export = true;
            }
            if ui.button("Close").clicked() {
                keep = false;
            }
        });
    });
    if do_export {
        st.result = None;
        match prepare(app, st, &project_dir) {
            Err(e) => st.result = Some(Err(e)),
            Ok(p) if native::has_native(&project_dir) && p.runner.trim().is_empty() => {
                if p.platform != Platform::host() {
                    st.result = Some(Err(format!("this project has Rust code (native/): export for {} on a {} computer", p.platform.label(), p.platform.label())));
                } else {
                    let (tx, rx) = channel();
                    match crate::play::spawn_cargo(&project_dir, true, &tx) {
                        Ok(child) => {
                            app.log("Export: building the project's Rust code (native/) with cargo --release…");
                            st.build_lines.clear();
                            st.build = Some((child, rx, p));
                        }
                        Err(e) => st.result = Some(Err(e)),
                    }
                }
            }
            Ok(p) => st.result = Some(finish(app, &p, &project_dir, None)),
        }
    }
    // The Rust code building: its lines, then the export when it is done.
    if let Some((child, rx, _)) = &mut st.build {
        let lines: Vec<String> = rx.try_iter().collect();
        let done = child.try_wait();
        for l in lines {
            app.log(format!("cargo: {l}"));
            st.build_lines.push(l);
        }
        let n = st.build_lines.len();
        if n > 6 {
            st.build_lines.drain(..n - 6);
        }
        match done {
            Ok(None) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
            Ok(Some(status)) => {
                let (_, rx, p) = st.build.take().expect("building");
                for l in rx.try_iter() {
                    app.log(format!("cargo: {l}"));
                }
                st.result = Some(if status.success() {
                    match native::native_exe(&project_dir, true, std::env::consts::EXE_SUFFIX) {
                        Some(exe) => finish(app, &p, &project_dir, Some(exe)),
                        None => Err("native/Cargo.toml has no [package] name".into()),
                    }
                } else {
                    Err("the project's Rust code (native/) did not build; the errors are in Output".into())
                });
            }
            Err(e) => {
                st.build = None;
                st.result = Some(Err(format!("cargo: {e}")));
            }
        }
    }
    if !keep {
        // Closing the dialog cancels a build.
        if let Some((mut child, ..)) = st.build.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    keep
}

/// Save everything, write the settings and presets; the preset to use.
fn prepare(app: &mut EditorApp, st: &mut ExportState, dir: &Path) -> Result<Preset, String> {
    // Everything on disk first: open scripts, the scene, settings, presets.
    app.save_all_scripts();
    if app.scene.dirty && app.scene.path.is_some() {
        app.scene.save()?;
    }
    if let Some(info) = app.project.as_mut() {
        if !st.game_name.trim().is_empty() && info.name != st.game_name.trim() {
            info.name = st.game_name.trim().to_string();
            info.save()?;
        }
    }
    export::set_project_field(dir, "icon", st.icon.trim())?;
    export::save_presets(dir, &st.presets)?;
    st.presets.get(st.current).cloned().ok_or_else(|| "choose a preset".to_string())
}

/// Export with `p`, from `runner` (None: the preset's or the engine's).
fn finish(app: &mut EditorApp, p: &Preset, dir: &Path, runner: Option<PathBuf>) -> Result<(String, PathBuf), String> {
    let runner = match runner {
        Some(r) => r,
        None => find_runner(p).filter(|r| r.is_file()).ok_or_else(|| format!("no game runner for {}: {}", p.platform.label(), export::runner_hint(p.platform)))?,
    };
    let e = export::export(dir, p, &runner)?;
    app.files_dirty = true;
    let mut msg = format!("Exported {} files: {} ({:.1} MB)", e.files, e.program.display(), e.bytes as f64 / 1_048_576.0);
    if let Some(z) = &e.zip {
        msg.push_str(&format!("\nand {}", z.display()));
    }
    for w in &e.warnings {
        msg.push_str(&format!("\nNote: {w}"));
    }
    app.log(msg.clone());
    let folder = e.program.parent().map(Path::to_path_buf).unwrap_or_else(|| dir.to_path_buf());
    Ok((msg, folder))
}
