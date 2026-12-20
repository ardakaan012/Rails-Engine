//! Rail Editor: a Godot-style editor for the Rail engine, built with eframe/egui.
//!
//! The editor is a separate program. Games and the engine runtime never
//! depend on this crate.
#![forbid(unsafe_code)]
// No console window behind the editor in release builds on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod audio_tab;
mod dialogs;
mod export_dialog;
mod filesystem;
mod game_view;
mod graph_editor;
mod icons;
mod color_picker;
mod curves;
mod debugger;
mod inspector;
mod font_import;
mod material_editor;
mod props;
mod panels;
mod play;
mod project_manager;
mod scene_dock;
mod script_editor;
mod settings;
mod texture_dialog;
mod theme_editor;
mod timeline;
mod theme;
mod tools;
mod view2d;
mod view3d;

fn main() -> eframe::Result {
    // `rail-editor [scene file]`: open a scene (its folder is the project);
    // without one, start with a new 3D scene in the current folder.
    let scene_arg = std::env::args().skip(1).find(|a| !a.starts_with('-'));
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Rail Editor")
            .with_inner_size([1400.0, 860.0])
            .with_min_inner_size([900.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native("Rail Editor", options, Box::new(move |cc| Ok(Box::new(app::EditorApp::new(cc, scene_arg)))))
}
