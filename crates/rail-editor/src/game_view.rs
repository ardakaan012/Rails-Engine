//! Play inside the Game tab: the game runs in the editor's own process
//! (`rail_runtime::PlaySession`), one frame per editor frame, and its image
//! is shown in the Game workspace. Click the image to give the game the
//! keyboard and mouse; click anywhere else to give them back to the editor.

use crate::app::EditorApp;
use crate::theme;
use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense};
use rail_input::{Key, RawInput};
use rail_runtime::PlaySession;
use std::path::Path;
use std::time::Instant;

/// The GPU renderer this build has (None: built without the `gpu` feature).
#[cfg(feature = "gpu")]
const GPU: Option<rail_runtime::GpuStarter> = Some(rail_render_wgpu::start);
#[cfg(not(feature = "gpu"))]
const GPU: Option<rail_runtime::GpuStarter> = None;

/// egui keys the game can read, and the engine key each one is.
const KEYS: [(egui::Key, Key); 53] = [
    (egui::Key::W, Key::W),
    (egui::Key::A, Key::A),
    (egui::Key::S, Key::S),
    (egui::Key::D, Key::D),
    (egui::Key::Q, Key::Q),
    (egui::Key::E, Key::E),
    (egui::Key::R, Key::R),
    (egui::Key::F, Key::F),
    (egui::Key::G, Key::G),
    (egui::Key::C, Key::C),
    (egui::Key::V, Key::V),
    (egui::Key::X, Key::X),
    (egui::Key::Y, Key::Y),
    (egui::Key::Z, Key::Z),
    (egui::Key::N, Key::N),
    (egui::Key::Space, Key::Space),
    (egui::Key::Tab, Key::Tab),
    (egui::Key::Escape, Key::Escape),
    (egui::Key::Enter, Key::Enter),
    (egui::Key::Backspace, Key::Backspace),
    (egui::Key::Delete, Key::Delete),
    (egui::Key::Home, Key::Home),
    (egui::Key::End, Key::End),
    (egui::Key::ArrowUp, Key::Up),
    (egui::Key::ArrowDown, Key::Down),
    (egui::Key::ArrowLeft, Key::Left),
    (egui::Key::ArrowRight, Key::Right),
    (egui::Key::Num1, Key::Num1),
    (egui::Key::Num2, Key::Num2),
    (egui::Key::Num3, Key::Num3),
    (egui::Key::Num4, Key::Num4),
    (egui::Key::B, Key::B),
    (egui::Key::H, Key::H),
    (egui::Key::I, Key::I),
    (egui::Key::J, Key::J),
    (egui::Key::K, Key::K),
    (egui::Key::L, Key::L),
    (egui::Key::M, Key::M),
    (egui::Key::O, Key::O),
    (egui::Key::P, Key::P),
    (egui::Key::U, Key::U),
    (egui::Key::Num5, Key::Num5),
    (egui::Key::Num6, Key::Num6),
    (egui::Key::Num7, Key::Num7),
    (egui::Key::Num8, Key::Num8),
    (egui::Key::Num9, Key::Num9),
    (egui::Key::Num0, Key::Num0),
    (egui::Key::F1, Key::F1),
    (egui::Key::F2, Key::F2),
    (egui::Key::F3, Key::F3),
    (egui::Key::F4, Key::F4),
    (egui::Key::F5, Key::F5),
    (egui::Key::F12, Key::F12),
];

pub struct EmbeddedGame {
    session: PlaySession,
    texture: Option<egui::TextureHandle>,
    rgba: Vec<u8>,
    last: Instant,
    raw: RawInput,
    /// Where the game image was drawn last frame (for the mouse position).
    rect: Option<Rect>,
    /// The game gets the keyboard and mouse.
    pub focused: bool,
    /// A new frame was drawn since the texture was last updated.
    fresh: bool,
    /// Sound out of the speakers while the game runs (None: no device).
    _audio: Option<rail_audio_device::AudioOutput>,
    /// Which renderer the game uses, for Output (`Renderer: ...`).
    pub renderer_line: String,
    /// Gamepads (read while the game has the focus).
    pads: rail_platform::Gamepads,
    /// Short name of the renderer for the corner of the Game tab.
    renderer_short: &'static str,
}

impl EmbeddedGame {
    pub fn start(scene: &Path, base: &Path, stats: bool, collisions: bool) -> Result<EmbeddedGame, String> {
        let mut session = PlaySession::start_auto(scene, base)?;
        session.host.stats = stats;
        session.host.collisions = collisions;
        let renderer_line = rail_runtime::pick_renderer(&mut session.eng, session.renderer, GPU);
        let renderer_short = if session.eng.renderer_name().is_some() { "GPU" } else { "Software" };
        let audio = match rail_audio_device::AudioOutput::start(session.host.runner.audio.mixer.clone()) {
            Ok(a) => Some(a),
            Err(e) => {
                eprintln!("WARNING: no sound: {e}");
                None
            }
        };
        Ok(EmbeddedGame { session, texture: None, rgba: Vec::new(), last: Instant::now(), raw: RawInput::default(), rect: None, focused: true, fresh: true, _audio: audio, renderer_line, renderer_short, pads: rail_platform::Gamepads::new() })
    }

    /// The game's mixer (the Audio tab's meters and live bus changes).
    pub fn mixer(&self) -> std::sync::Arc<std::sync::Mutex<rail_audio::Mixer>> {
        self.session.host.runner.audio.mixer.clone()
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.session.set_paused(paused);
    }

    /// Run one game frame with this editor frame's input. Output lines
    /// (prints, errors, STATS) go to `out`.
    pub fn step(&mut self, ctx: &egui::Context, out: &mut Vec<String>) {
        let now = Instant::now();
        let dt = (now - self.last).as_secs_f32();
        self.last = now;
        match (self.focused, self.rect) {
            (true, Some(rect)) => {
                read_input(ctx, rect, &mut self.raw, self.session.host.runner.mouse_captured);
                self.pads.poll(&mut self.raw);
            }
            _ => {
                let (x, y) = (self.raw.mouse_x, self.raw.mouse_y);
                self.raw = RawInput::default();
                self.raw.mouse_x = x;
                self.raw.mouse_y = y;
            }
        }
        self.session.frame(&self.raw, dt, out);
        self.fresh = true;
    }

    /// The game asked to quit (Game.quit()) this frame. Window changes
    /// (Display.*) do not apply to the editor's Game tab.
    pub fn take_quit(&mut self) -> bool {
        let reqs = std::mem::take(&mut self.session.host.runner.app_requests);
        reqs.contains(&rail_runtime::AppRequest::Quit)
    }

    /// The game's scripts captured the mouse (Input.set_mouse_mode("captured")).
    pub fn mouse_captured(&self) -> bool {
        self.session.host.runner.mouse_captured
    }

    /// Scripts get their exit() call; their last output goes to `out`.
    pub fn stop(self, out: &mut Vec<String>) {
        self.session.stop(out);
    }
}

/// Keyboard, mouse buttons, mouse position (0..1 over `rect`), motion and
/// wheel from egui into the engine's raw input. `captured`: the game locked
/// the cursor (mouse look), so motion comes from the mouse itself.
fn read_input(ctx: &egui::Context, rect: Rect, raw: &mut RawInput, captured: bool) {
    ctx.input(|i| {
        raw.clear_keys();
        raw.clear_text();
        for (ek, k) in KEYS {
            if i.key_down(ek) {
                raw.set(k, true);
            }
        }
        raw.set(Key::Shift, i.modifiers.shift);
        raw.set(Key::Ctrl, i.modifiers.ctrl);
        raw.set(Key::Alt, i.modifiers.alt);
        raw.set(Key::MouseLeft, i.pointer.primary_down());
        raw.set(Key::MouseRight, i.pointer.secondary_down());
        if let Some(p) = i.pointer.latest_pos() {
            raw.mouse_x = ((p.x - rect.min.x) / rect.width().max(1.0)).clamp(0.0, 1.0);
            raw.mouse_y = ((p.y - rect.min.y) / rect.height().max(1.0)).clamp(0.0, 1.0);
        }
        // Motion in reference pixels: 640 across the image, like the game window.
        let mut d = i.pointer.delta();
        if captured {
            // The hidden cursor stops at the window's edge; the mouse's own
            // motion does not.
            // Raw motion comes in screen pixels; the image rect is in points.
            // Turn it into points so a turn feels the same as in the game's
            // own window (and on any display scale).
            let moved: egui::Vec2 = i.events.iter().filter_map(|e| if let egui::Event::MouseMoved(m) = e { Some(*m) } else { None }).fold(egui::Vec2::ZERO, |a, b| a + b);
            d = moved / i.pixels_per_point().max(0.1);
        }
        let k = 640.0 / rect.width().max(1.0);
        raw.mouse_dx = d.x * k;
        raw.mouse_dy = d.y * k;
        raw.wheel = i.raw_scroll_delta.y / 50.0;
        for e in &i.events {
            if let egui::Event::Text(t) = e {
                for c in t.chars() {
                    raw.push_text(c);
                }
            }
        }
    });
}

/// The Game workspace while a game runs in the tab: the image, fitted to
/// the panel with black bars, and a short status line on top.
pub fn game_workspace(app: &mut EditorApp, ui: &mut egui::Ui) {
    let paused = app.play == crate::app::PlayState::Paused;
    let Some(g) = &mut app.embedded else { return };
    ui.horizontal(|ui| {
        let state = if paused { "Paused (F7 continues)" } else { "Playing" };
        ui.label(egui::RichText::new(state).color(if paused { theme::warning() } else { theme::success() }));
        ui.separator();
        let focus = if g.focused { "The game has the keyboard and mouse. Click outside the game to use the editor." } else { "Click the game to give it the keyboard and mouse." };
        ui.label(egui::RichText::new(focus).color(theme::text_dim()));
    });
    let (area, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click());
    // Focus: click on the game to play, click anywhere else to edit.
    if resp.clicked() {
        g.focused = true;
    } else if ui.input(|i| i.pointer.any_pressed()) && !resp.hovered() {
        g.focused = false;
    }
    if g.focused {
        // Hold egui's keyboard focus so Space / Tab / arrows / Escape reach
        // the game instead of moving focus or pressing editor buttons.
        ui.memory_mut(|m| {
            m.request_focus(resp.id);
            m.set_focus_lock_filter(resp.id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true });
        });
    }

    let (px, w, h) = g.session.image();
    if g.fresh || g.texture.is_none() {
        g.rgba.clear();
        g.rgba.reserve(px.len() * 4);
        for p in px {
            g.rgba.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]);
        }
        let image = egui::ColorImage::from_rgba_unmultiplied([w, h], &g.rgba);
        match &mut g.texture {
            Some(t) => t.set(image, egui::TextureOptions::LINEAR),
            None => g.texture = Some(ui.ctx().load_texture("game_tab", image, egui::TextureOptions::LINEAR)),
        }
        g.fresh = false;
    }
    let s = (area.width() / w as f32).min(area.height() / h as f32);
    let rect = Rect::from_center_size(area.center(), egui::vec2(w as f32 * s, h as f32 * s));
    g.rect = Some(rect);
    let painter = ui.painter_at(area);
    painter.rect_filled(area, 0.0, Color32::BLACK);
    if let Some(t) = &g.texture {
        painter.image(t.id(), rect, Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)), Color32::WHITE);
    }
    if !g.focused {
        let msg = "Click to play";
        let galley = painter.layout_no_wrap(msg.to_string(), FontId::proportional(14.0), Color32::WHITE);
        let pos = rect.center_top() + egui::vec2(-galley.size().x / 2.0, 10.0);
        painter.rect_filled(Rect::from_min_size(pos, galley.size()).expand(6.0), 4.0, theme::overlay_bg());
        painter.galley(pos, galley, Color32::WHITE);
    }
    painter.text(area.right_bottom() + egui::vec2(-8.0, -6.0), Align2::RIGHT_BOTTOM, format!("{w} × {h} · {}", g.renderer_short), FontId::proportional(11.0), Color32::from_gray(140));
}

#[cfg(test)]
mod input_tests {
    use super::*;

    fn frame(ctx: &egui::Context, events: Vec<egui::Event>, ppp: f32, captured: bool) -> RawInput {
        let mut input = egui::RawInput { events, ..Default::default() };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);
        let mut raw = RawInput::default();
        let rect = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(320.0, 180.0));
        let _ = ctx.run(input, |ctx| read_input(ctx, rect, &mut raw, captured));
        raw
    }

    #[test]
    fn captured_mouse_look_reads_the_mouse_itself_on_any_display_scale() {
        let ctx = egui::Context::default();
        // A 320-point-wide image: motion is in 640-wide reference pixels (x2).
        let raw = frame(&ctx, vec![egui::Event::MouseMoved(egui::vec2(30.0, -6.0))], 1.0, true);
        assert_eq!((raw.mouse_dx, raw.mouse_dy), (60.0, -12.0));
        // At 150% the same hand movement gives 1.5x the screen pixels: the
        // game still sees the same turn.
        let raw = frame(&ctx, vec![egui::Event::MouseMoved(egui::vec2(45.0, -9.0))], 1.5, true);
        assert!((raw.mouse_dx - 60.0).abs() < 1e-3 && (raw.mouse_dy + 12.0).abs() < 1e-3, "{} {}", raw.mouse_dx, raw.mouse_dy);
        // No motion this frame: no turn (the hidden cursor's position does not count).
        let raw = frame(&ctx, vec![egui::Event::PointerMoved(egui::pos2(100.0, 100.0))], 1.0, true);
        assert_eq!((raw.mouse_dx, raw.mouse_dy), (0.0, 0.0));
        // Not captured: the cursor's own movement.
        let ctx = egui::Context::default();
        frame(&ctx, vec![egui::Event::PointerMoved(egui::pos2(100.0, 100.0))], 1.0, false);
        let raw = frame(&ctx, vec![egui::Event::PointerMoved(egui::pos2(110.0, 100.0))], 1.0, false);
        assert_eq!(raw.mouse_dx, 20.0);
    }
}
