//! The script debugger in the editor: breakpoints (click a line number in
//! the Script workspace), the Debugger tab (continue, step over / into /
//! out, call stack, variables) and the jump to the line where a script
//! stopped. It works for the game in the Game tab, which runs in the
//! editor's own process; a game in its own window is not debugged.

use crate::app::{BottomTab, EditorApp, Workspace};
use crate::{icons, theme};
use eframe::egui::{self, RichText};
use rail_script::v2::debug::{self, Step};

#[derive(Default)]
pub struct DebugUi {
    /// Breakpoints: (script file, line).
    pub breakpoints: Vec<(String, u32)>,
    synced: Vec<(String, u32)>,
    /// The pause already shown (file, line, call depth).
    seen: Option<(String, u32, usize)>,
    /// Where to go back to after Continue (the Game tab).
    return_to: Option<Workspace>,
}

impl DebugUi {
    pub fn toggle(&mut self, file: &str, line: u32) {
        match self.breakpoints.iter().position(|(f, l)| f == file && *l == line) {
            Some(i) => {
                self.breakpoints.remove(i);
            }
            None => self.breakpoints.push((file.to_string(), line)),
        }
    }
}

/// Before the game's frame: hand the breakpoints to the scripts.
pub fn sync(app: &mut EditorApp) {
    if app.dbg.breakpoints != app.dbg.synced {
        app.dbg.synced = app.dbg.breakpoints.clone();
        debug::set_breakpoints(app.dbg.synced.clone());
    }
}

/// After the game's frame: a new stop opens the script at its line.
pub fn after_step(app: &mut EditorApp) {
    let Some(p) = debug::paused() else {
        app.dbg.seen = None;
        return;
    };
    let key = (p.file.clone(), p.line, p.stack.len());
    if app.dbg.seen.as_ref() == Some(&key) {
        return;
    }
    app.dbg.seen = Some(key);
    if app.workspace != Workspace::Script && app.dbg.return_to.is_none() {
        app.dbg.return_to = Some(app.workspace);
    }
    app.open_script(&p.file);
    if let Some(s) = app.scripts.iter_mut().find(|s| s.rel == p.file) {
        s.jump = Some((p.line as usize, 1));
    }
    app.workspace = Workspace::Script;
    app.bottom_tab = BottomTab::Debugger;
    if p.at_breakpoint {
        app.log(format!("Stopped at a breakpoint: {}, line {}.", p.file, p.line));
    }
}

/// Go on from a stop.
pub fn go(app: &mut EditorApp, step: Step) {
    if !debug::is_paused() {
        return;
    }
    debug::request(step);
    if step == Step::Continue {
        if let Some(w) = app.dbg.return_to.take() {
            app.workspace = w;
        }
    }
}

/// The game stopped: forget the pause.
pub fn reset(app: &mut EditorApp) {
    debug::reset();
    app.dbg.seen = None;
    app.dbg.return_to = None;
}

/// F5 continue (while stopped), F10 step over, F11 step into, Shift+F11
/// step out. Returns true when F5 was used for Continue.
pub fn shortcuts(app: &mut EditorApp, ctx: &egui::Context) -> bool {
    use egui::{Key, Modifiers};
    if !debug::is_paused() {
        return false;
    }
    let pressed = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
    let mut used_f5 = false;
    if pressed(Modifiers::NONE, Key::F5) {
        go(app, Step::Continue);
        used_f5 = true;
    }
    if pressed(Modifiers::NONE, Key::F10) {
        go(app, Step::Over);
    }
    if pressed(Modifiers::SHIFT, Key::F11) {
        go(app, Step::Out);
    }
    if pressed(Modifiers::NONE, Key::F11) {
        go(app, Step::Into);
    }
    used_f5
}

/// The line a script is stopped on in `file` (for the code editor).
pub fn paused_line(file: &str) -> Option<u32> {
    debug::paused().filter(|p| p.file == file).map(|p| p.line)
}

/// The Debugger tab.
pub fn panel(app: &mut EditorApp, ui: &mut egui::Ui) {
    let paused = debug::paused();
    ui.horizontal(|ui| {
        let on = paused.is_some();
        for (label, tip, step) in [
            (format!("{} Continue", icons::PLAY), "Run on until the next breakpoint (F5).", Step::Continue),
            ("Step Over".to_string(), "Run this line; stop at the next one here (F10).", Step::Over),
            ("Step Into".to_string(), "Go into the function this line calls (F11).", Step::Into),
            ("Step Out".to_string(), "Run until this function returns (Shift+F11).", Step::Out),
        ] {
            if ui.add_enabled(on, egui::Button::new(label)).on_hover_text(tip).clicked() {
                go(app, step);
            }
        }
        ui.separator();
        match &paused {
            Some(p) => {
                ui.label(RichText::new(format!("Stopped: {}, line {}", p.file, p.line)).color(theme::warning()));
            }
            None if app.embedded.is_some() => {
                ui.label(RichText::new("Running. Click a line number in a script to stop there.").color(theme::text_dim()));
            }
            None => {
                ui.label(RichText::new("Play in the Game tab to debug. Click a line number in a script to set a breakpoint.").color(theme::text_dim()));
            }
        }
    });
    ui.separator();
    let mut open: Option<(String, u32)> = None;
    ui.columns(3, |cols| {
        cols[0].label(RichText::new("Call Stack").family(theme::bold()));
        egui::ScrollArea::vertical().id_salt("dbg_stack").max_height(220.0).show(&mut cols[0], |ui| match &paused {
            Some(p) => {
                for (f, file, line) in p.stack.iter().rev() {
                    if ui.selectable_label(false, format!("{f}()  —  {file}:{line}")).clicked() {
                        open = Some((file.clone(), *line));
                    }
                }
            }
            None => {
                ui.label(RichText::new("—").color(theme::text_dim()));
            }
        });
        cols[1].label(RichText::new("Variables").family(theme::bold()));
        egui::ScrollArea::vertical().id_salt("dbg_vars").max_height(220.0).show(&mut cols[1], |ui| {
            let Some(p) = &paused else {
                ui.label(RichText::new("—").color(theme::text_dim()));
                return;
            };
            egui::Grid::new("dbg_vars_grid").num_columns(2).striped(true).show(ui, |ui| {
                if !p.locals.is_empty() {
                    ui.label(RichText::new("In this function").small().color(theme::text_dim()));
                    ui.end_row();
                }
                for (n, v) in &p.locals {
                    ui.label(RichText::new(n).monospace());
                    ui.label(RichText::new(v).monospace());
                    ui.end_row();
                }
                if !p.members.is_empty() {
                    ui.label(RichText::new("The script's variables").small().color(theme::text_dim()));
                    ui.end_row();
                }
                for (n, v) in &p.members {
                    ui.label(RichText::new(n).monospace());
                    ui.label(RichText::new(v).monospace());
                    ui.end_row();
                }
            });
        });
        cols[2].horizontal(|ui| {
            ui.label(RichText::new("Breakpoints").family(theme::bold()));
            if !app.dbg.breakpoints.is_empty() && ui.small_button("Clear All").clicked() {
                app.dbg.breakpoints.clear();
            }
        });
        let mut remove = None;
        egui::ScrollArea::vertical().id_salt("dbg_bps").max_height(220.0).show(&mut cols[2], |ui| {
            if app.dbg.breakpoints.is_empty() {
                ui.label(RichText::new("None. Click a line number in the Script workspace.").small().color(theme::text_dim()));
            }
            for (i, (f, l)) in app.dbg.breakpoints.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("●").color(theme::error()));
                    if ui.selectable_label(false, format!("{f}:{l}")).clicked() {
                        open = Some((f.clone(), *l));
                    }
                    if ui.small_button("✕").clicked() {
                        remove = Some(i);
                    }
                });
            }
        });
        if let Some(i) = remove {
            app.dbg.breakpoints.remove(i);
        }
    });
    if let Some((file, line)) = open {
        app.open_script(&file);
        if let Some(s) = app.scripts.iter_mut().find(|s| s.rel == file) {
            s.jump = Some((line as usize, 1));
        }
        app.workspace = Workspace::Script;
    }
    if !app.errors.is_empty() {
        ui.separator();
        egui::ScrollArea::vertical().id_salt("dbg_errors").auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
            for e in &app.errors {
                ui.label(RichText::new(format!("✖  {e}")).color(theme::error()));
            }
        });
    }
}
