//! The Audio tab (bottom dock): the project's buses (`default_bus_layout.rbus`)
//! as mixer strips — volume, level meter, mute / solo / bypass, where the
//! bus sends to, and its effects. While the game runs in the Game tab,
//! changes are heard at once. Also sound previews (Inspector and
//! FileSystem).

use crate::app::EditorApp;
use crate::{icons, theme};
use eframe::egui::{self, Color32, RichText, Sense};
use rail_audio::{Effect, PlayParams};
use rail_editor_model::audio::BusDoc;

/// Audio state of the editor.
#[derive(Default)]
pub struct AudioState {
    /// The project folder the layout belongs to, and the layout.
    doc: Option<(std::path::PathBuf, BusDoc)>,
    /// The last layout revision given to the mixers.
    applied: u64,
    /// Meter levels (decaying peaks) per bus.
    meters: Vec<(f32, f32)>,
    /// Sound previews and their output device (started on first use).
    pub preview: rail_editor_model::audio::SoundPreview,
    out: Option<rail_audio_device::AudioOutput>,
    out_tried: bool,
}

fn lock(m: &std::sync::Mutex<rail_audio::Mixer>) -> std::sync::MutexGuard<'_, rail_audio::Mixer> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The layout document of the open project (loaded when needed).
fn doc(app: &mut EditorApp) -> &mut BusDoc {
    let base = app.scene.base.clone();
    if app.audio.doc.as_ref().is_none_or(|(b, _)| *b != base) {
        let d = BusDoc::load(&base);
        // The game already uses the file: only edits are pushed to it (so
        // volumes that scripts changed are left alone).
        app.audio.applied = d.revision;
        app.audio.doc = Some((base.clone(), d));
    }
    &mut app.audio.doc.as_mut().expect("loaded").1
}

/// Play a project sound file in the editor (stops the one playing).
pub fn preview(app: &mut EditorApp, rel: &str, p: PlayParams) {
    if !app.audio.out_tried {
        app.audio.out_tried = true;
        match rail_audio_device::AudioOutput::start(app.audio.preview.mixer.clone()) {
            Ok(o) => app.audio.out = Some(o),
            Err(e) => app.log(format!("WARNING: no sound: {e}")),
        }
    }
    let layout = doc(app).layout.clone();
    app.audio.preview.set_layout(&layout);
    let base = app.scene.base.clone();
    if let Err(e) = app.audio.preview.play(&base, rel, &p) {
        app.log(format!("Could not play {rel}: {e}"));
    }
}

pub fn stop_preview(app: &mut EditorApp) {
    app.audio.preview.stop();
}

/// Play `rel` or, if it is the one playing, stop it.
pub fn toggle_preview(app: &mut EditorApp, rel: &str) {
    if app.audio.preview.is_playing() && app.audio.preview.playing.as_deref() == Some(rel) {
        stop_preview(app);
    } else {
        preview(app, rel, PlayParams::default());
    }
}

/// Settings of one effect; true if one changed.
fn effect_ui(ui: &mut egui::Ui, e: &mut Effect) -> bool {
    let mut changed = false;
    let mut slider = |ui: &mut egui::Ui, label: &str, tip: &str, v: &mut f32, lo: f32, hi: f32, log: bool| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).small()).on_hover_text(tip);
            changed |= ui.add(egui::Slider::new(v, lo..=hi).logarithmic(log).max_decimals(2)).changed();
        });
    };
    match e {
        Effect::LowPass { cutoff, resonance } | Effect::HighPass { cutoff, resonance } => {
            slider(ui, "Cutoff Hz", "Where the filter starts cutting.", cutoff, 20.0, 20000.0, true);
            slider(ui, "Resonance", "Boost at the cutoff (0.71: none).", resonance, 0.1, 10.0, true);
        }
        Effect::Reverb { room_size, damping, wet, dry, width } => {
            slider(ui, "Room", "Room size: how long the echo lasts.", room_size, 0.0, 1.0, false);
            slider(ui, "Damping", "How fast high sounds die away in the echo.", damping, 0.0, 1.0, false);
            slider(ui, "Wet", "Level of the echo.", wet, 0.0, 1.0, false);
            slider(ui, "Dry", "Level of the sound itself.", dry, 0.0, 1.0, false);
            slider(ui, "Width", "Stereo width of the echo.", width, 0.0, 1.0, false);
        }
    }
    changed
}

/// A level meter (left and right bars) for peaks 0..1, on the slider's dB scale.
fn meter(ui: &mut egui::Ui, peaks: (f32, f32), height: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, height), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 2.0, Color32::from_gray(25));
    let frac = |v: f32| ((rail_audio::mixer::gain_to_db(v) + 80.0) / 86.0).clamp(0.0, 1.0);
    for (k, v) in [peaks.0, peaks.1].into_iter().enumerate() {
        let f = frac(v);
        if f <= 0.0 {
            continue;
        }
        let x0 = rect.left() + 1.0 + k as f32 * 6.5;
        let bar = egui::Rect::from_min_max(egui::pos2(x0, rect.bottom() - f * rect.height()), egui::pos2(x0 + 5.5, rect.bottom()));
        let col = if v >= 0.99 {
            theme::error()
        } else if v > 0.5 {
            theme::warning()
        } else {
            theme::success()
        };
        p.rect_filled(bar, 1.0, col);
    }
}

enum Act {
    Rename(usize, String),
    Remove(usize),
    Move(usize, isize),
    AddFx(usize, &'static str),
    RemoveFx(usize, usize),
}

pub fn audio_panel(app: &mut EditorApp, ui: &mut egui::Ui) {
    if app.project.is_none() {
        ui.label(RichText::new("Open a project to edit its audio buses.").color(theme::text_dim()));
        return;
    }
    doc(app);
    let game_mixer = app.embedded.as_ref().map(|g| g.mixer());
    // Level meters: the running game's mixer, else the preview's.
    let peaks = match &game_mixer {
        Some(m) => lock(m).bus_peaks(),
        None => app.audio.preview.bus_peaks(),
    };
    app.audio.meters.resize(peaks.len(), (0.0, 0.0));
    let mut moving = false;
    for (m, p) in app.audio.meters.iter_mut().zip(&peaks) {
        m.0 = p.0.max(m.0 * 0.85);
        m.1 = p.1.max(m.1 * 0.85);
        moving |= m.0 > 1e-3 || m.1 > 1e-3;
    }
    if moving || game_mixer.is_some() || app.audio.preview.is_playing() {
        ui.ctx().request_repaint();
    }
    let meters = app.audio.meters.clone();
    let preview_on = app.audio.preview.playing.clone();
    let base = app.scene.base.clone();
    let mut save = false;
    let mut log: Option<String> = None;
    let d = doc(app);
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{}  {}{}", icons::AUDIO, rail_scene::audio_bus::DEFAULT_BUS_LAYOUT, if d.dirty() { " (*)" } else { "" })).strong())
            .on_hover_text("The project's audio buses. The game reads this file; AudioSources choose a bus by name.");
        if ui.button(format!("{}  Add Bus", icons::ADD)).on_hover_text("A new bus that sends to Master.").clicked() {
            d.add_bus();
        }
        save = ui.add_enabled(d.dirty(), egui::Button::new("Save")).on_hover_text("Write default_bus_layout.rbus (the game uses it from the next Play).").clicked();
        if ui.add_enabled(d.dirty(), egui::Button::new("Revert")).clicked() {
            d.revert();
        }
        if ui.button("Reset").on_hover_text("Back to Master, Music and SFX (Save to keep it).").clicked() {
            d.reset();
        }
        if let Some(p) = &preview_on {
            ui.separator();
            ui.label(RichText::new(format!("Playing {p}")).color(theme::text_dim()));
        }
        if game_mixer.is_some() {
            ui.separator();
            ui.label(RichText::new("The game in the Game tab hears changes at once.").color(theme::text_dim()));
        }
    });
    if let Some(p) = &d.problem {
        ui.label(RichText::new(format!("{p} — showing the default buses.")).color(theme::warning()));
    }
    ui.separator();
    let mut acts: Vec<Act> = Vec::new();
    let mut changed = false;
    let n = d.layout.buses.len();
    let targets: Vec<Vec<String>> = (0..n).map(|i| d.send_targets(i)).collect();
    egui::ScrollArea::horizontal().show(ui, |ui| {
        ui.horizontal_top(|ui| {
            for i in 0..n {
                let b = &mut d.layout.buses[i];
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(150.0);
                    ui.vertical(|ui| {
                        if i == 0 {
                            ui.label(RichText::new(&b.name).strong()).on_hover_text("Master: every bus ends here; its volume is the game's overall volume.");
                        } else {
                            let mut name = b.name.clone();
                            if ui.add(egui::TextEdit::singleline(&mut name).desired_width(140.0)).on_hover_text("The bus's name (AudioSources and scripts use it).").changed() {
                                acts.push(Act::Rename(i, name));
                            }
                        }
                        ui.horizontal(|ui| {
                            let mut db = b.volume_db;
                            let r = ui.add(egui::Slider::new(&mut db, -80.0..=6.0).vertical().max_decimals(1).suffix(" dB")).on_hover_text("Volume: 0 dB = as is, -6 = half, -80 = silent. Double-click to reset.");
                            if r.changed() {
                                b.volume_db = db;
                                changed = true;
                            }
                            if r.double_clicked() {
                                b.volume_db = 0.0;
                                changed = true;
                            }
                            meter(ui, meters.get(i).copied().unwrap_or((0.0, 0.0)), r.rect.height().max(100.0));
                        });
                        ui.horizontal(|ui| {
                            changed |= ui.toggle_value(&mut b.mute, "M").on_hover_text("Mute this bus (and what sends to it).").changed();
                            changed |= ui.toggle_value(&mut b.solo, "S").on_hover_text("Solo: only soloed buses are heard.").changed();
                            changed |= ui.toggle_value(&mut b.bypass, "B").on_hover_text("Bypass: skip this bus's effects.").changed();
                        });
                        if i > 0 {
                            ui.horizontal(|ui| {
                                ui.label("Send");
                                egui::ComboBox::from_id_salt(("bus_send", i)).width(90.0).selected_text(b.send.clone()).show_ui(ui, |ui| {
                                    for t in &targets[i] {
                                        if ui.selectable_label(b.send == *t, t.as_str()).clicked() {
                                            b.send = t.clone();
                                            changed = true;
                                        }
                                    }
                                });
                            });
                        }
                        ui.separator();
                        for j in 0..b.effects.len() {
                            let e = &mut b.effects[j];
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(e.name()).strong());
                                if ui.small_button("✕").on_hover_text("Remove this effect.").clicked() {
                                    acts.push(Act::RemoveFx(i, j));
                                }
                            });
                            changed |= effect_ui(ui, e);
                        }
                        egui::ComboBox::from_id_salt(("bus_fx", i)).width(120.0).selected_text("Add effect…").show_ui(ui, |ui| {
                            for name in Effect::NAMES {
                                if ui.selectable_label(false, name).clicked() {
                                    acts.push(Act::AddFx(i, name));
                                }
                            }
                        });
                        if i > 0 {
                            ui.horizontal(|ui| {
                                if ui.add_enabled(i > 1, egui::Button::new("◀").small()).on_hover_text("Move left.").clicked() {
                                    acts.push(Act::Move(i, -1));
                                }
                                if ui.add_enabled(i + 1 < n, egui::Button::new("▶").small()).on_hover_text("Move right.").clicked() {
                                    acts.push(Act::Move(i, 1));
                                }
                                if ui.small_button(icons::DELETE).on_hover_text("Remove this bus (what sent to it goes to Master).").clicked() {
                                    acts.push(Act::Remove(i));
                                }
                            });
                        }
                    });
                });
            }
        });
    });
    if changed {
        d.changed();
    }
    for a in acts {
        match a {
            Act::Rename(i, name) => {
                // Invalid names (empty, taken) are simply not taken.
                let _ = d.rename(i, &name);
            }
            Act::Remove(i) => d.remove_bus(i),
            Act::Move(i, dir) => d.move_bus(i, dir),
            Act::AddFx(i, name) => d.add_effect(i, name),
            Act::RemoveFx(i, j) => d.remove_effect(i, j),
        }
    }
    if save {
        log = Some(match d.save(&base) {
            Ok(()) => format!("Saved {}.", rail_scene::audio_bus::DEFAULT_BUS_LAYOUT),
            Err(e) => format!("ERROR: could not save the buses: {e}"),
        });
    }
    // Edits reach the mixers (the running game's too) at once.
    let (rev, layout) = (d.revision, d.layout.clone());
    if rev != app.audio.applied {
        app.audio.applied = rev;
        app.audio.preview.set_layout(&layout);
        if let Some(m) = &game_mixer {
            lock(m).set_layout(layout);
        }
    }
    if let Some(l) = log {
        app.files_dirty = true;
        app.log(l);
    }
}
