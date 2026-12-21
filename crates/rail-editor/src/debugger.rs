//! The script debugger in the editor: breakpoints (click a line number in
//! the Script workspace), the Debugger tab (continue, step over / into /
//! out, call stack, variables) and the jump to the line where a script
//! stopped. It works for the game in the Game tab (in the editor's own
//! process) and, over a local connection, for a game in its own window
//! and for exported games started with `--debug 127.0.0.1:PORT`.

use crate::app::{BottomTab, EditorApp, Workspace};
use crate::{icons, theme};
use eframe::egui::{self, RichText};
use rail_script::v2::debug::{self, Paused, Step};
use rail_script::v2::debug_link::{EditorLink, DEFAULT_PORT};

#[derive(Default)]
pub struct DebugUi {
    /// Breakpoints: (script file, line).
    pub breakpoints: Vec<(String, u32)>,
    synced: Vec<(String, u32)>,
    /// The pause already shown (file, line, call depth).
    seen: Option<(String, u32, usize)>,
    /// Where to go back to after Continue (the Game tab).
    return_to: Option<Workspace>,
    /// Games in their own window / exported games connect here.
    pub link: Option<EditorLink>,
    link_error: Option<String>,
    link_started: bool,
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

impl DebugUi {
    /// Where a script is stopped: in the Game tab, else in a connected game.
    pub fn paused(&self) -> Option<Paused> {
        debug::paused().or_else(|| self.link.as_ref().and_then(|l| l.paused.clone()))
    }

    /// The address games connect to (None: not listening).
    pub fn address(&self) -> Option<String> {
        self.link.as_ref().map(EditorLink::address)
    }

    /// Start listening (once).
    pub fn start_link(&mut self) {
        if self.link_started {
            return;
        }
        self.link_started = true;
        match EditorLink::listen(DEFAULT_PORT) {
            Ok(mut l) => {
                l.set_breakpoints(&self.breakpoints);
                self.link = Some(l);
            }
            Err(e) => self.link_error = Some(e.to_string()),
        }
    }
}

/// Before the game's frame: hand the breakpoints to the scripts (here and
/// in a connected game), and read what a connected game sent.
pub fn sync(app: &mut EditorApp) {
    app.dbg.start_link();
    if app.dbg.breakpoints != app.dbg.synced {
        app.dbg.synced = app.dbg.breakpoints.clone();
        debug::set_breakpoints(app.dbg.synced.clone());
        let list = app.dbg.synced.clone();
        if let Some(l) = &mut app.dbg.link {
            l.set_breakpoints(&list);
        }
    }
    let mut events = Vec::new();
    if let Some(l) = &mut app.dbg.link {
        let had = l.game.is_some();
        events = l.poll();
        let has = l.game.is_some();
        if had && !has {
            app.log("The debugged game disconnected.".to_string());
        }
    }
    for e in events {
        if let rail_script::v2::debug_link::Event::Hello(name) = e {
            app.log(format!("Script debugger: {} connected.", if name.is_empty() { "a game" } else { &name }));
        }
    }
}

/// After the game's frame: a new stop opens the script at its line.
pub fn after_step(app: &mut EditorApp) {
    let Some(p) = app.dbg.paused() else {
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
    if debug::is_paused() {
        debug::request(step);
    } else if let Some(l) = app.dbg.link.as_mut().filter(|l| l.paused.is_some()) {
        l.step(step);
    } else {
        return;
    }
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
    if app.dbg.paused().is_none() {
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
pub fn paused_line(dbg: &DebugUi, file: &str) -> Option<u32> {
    dbg.paused().filter(|p| p.file == file).map(|p| p.line)
}

/// The Debugger tab.
pub fn panel(app: &mut EditorApp, ui: &mut egui::Ui) {
    let paused = app.dbg.paused();
    let remote = app.dbg.link.as_ref().and_then(|l| l.game.clone());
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
            None if app.embedded.is_some() || remote.is_some() => {
                ui.label(RichText::new("Running. Click a line number in a script to stop there.").color(theme::text_dim()));
            }
            None => {
                ui.label(RichText::new("Press Play to debug. Click a line number in a script to set a breakpoint.").color(theme::text_dim()));
            }
        }
    });
    ui.horizontal(|ui| {
        match (&remote, app.dbg.address(), &app.dbg.link_error) {
            (Some(name), _, _) => {
                let name = if name.is_empty() { "a game" } else { name.as_str() };
                ui.label(RichText::new(format!("● Connected: {name}")).small().color(theme::success()));
            }
            (None, Some(addr), _) => {
                ui.label(RichText::new(format!("A game in its own window connects by itself. To debug an exported game, start it with:  --debug {addr}")).small().color(theme::text_dim()));
                if ui.small_button("Copy").on_hover_text("Copy the command-line option.").clicked() {
                    ui.ctx().copy_text(format!("--debug {addr}"));
                }
            }
            (None, None, Some(e)) => {
                ui.label(RichText::new(format!("Games in their own window cannot be debugged: {e}")).small().color(theme::warning()));
            }
            _ => {}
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
