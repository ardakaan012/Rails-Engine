//! Animation tab, when an AnimationTree is selected: its tree file as a
//! graph. State machines show states as boxes and transitions as arrows;
//! the side panel edits the selection (a state's clip or blend space, a
//! transition's condition and fade) or the tree's files. Play runs the tree
//! on the scene with the parameters set here (a preview, like the
//! timeline's). The logic lives in `rail_editor_model::anim_graph`.

use crate::app::EditorApp;
use crate::{icons, theme};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use rail_editor_model::anim_graph::{self, GraphEdit, GraphPreview, Sel};
use rail_render::{BlendNode, Transition};
use rail_scene::{NodeId, NodeKind};

const BOX: Vec2 = Vec2::new(150.0, 44.0);

enum GDrag {
    State { i: usize, grab: Vec2 },
    Pan,
}

#[derive(Default)]
pub struct GraphEditorState {
    pub edit: Option<GraphEdit>,
    /// The AnimationTree node shown.
    pub node: Option<NodeId>,
    pan: Vec2,
    drag: Option<GDrag>,
    /// "Connect": the next clicked state gets a transition from this one
    /// (Some(None) = from any state).
    connect_from: Option<Option<usize>>,
    preview: Option<GraphPreview>,
    playing: bool,
    /// Parameter values for the preview.
    params: Vec<(String, f32)>,
    current: Option<String>,
    rename: (usize, String),
    /// A side-panel edit is in progress (one undo step for it).
    editing: bool,
    error: Option<String>,
}

/// The graph is not on screen: stop the preview.
pub fn idle(app: &mut EditorApp) {
    let g = &mut app.graph_editor;
    if g.preview.take().is_some() || g.playing {
        g.playing = false;
        app.scene.end_preview();
    }
}

fn is_tree(app: &EditorApp, id: NodeId) -> bool {
    matches!(app.scene.kind_of(id), Some(NodeKind::AnimationTree { .. }))
}

/// The selected node is an AnimationTree (the Animation tab shows this editor).
pub fn wants(app: &EditorApp) -> bool {
    app.scene.selected.is_some_and(|s| is_tree(app, s))
}

fn arrow(p: &egui::Painter, a: Pos2, b: Pos2, stroke: Stroke) {
    p.line_segment([a, b], stroke);
    let d = (b - a).normalized();
    let n = Vec2::new(-d.y, d.x);
    p.add(egui::Shape::convex_polygon(vec![b, b - d * 10.0 + n * 5.0, b - d * 10.0 - n * 5.0], stroke.color, Stroke::NONE));
}

/// Where the segment from the centre of `r` toward `to` leaves `r`.
fn edge(r: Rect, to: Pos2) -> Pos2 {
    let c = r.center();
    let d = to - c;
    if d.length() < 1e-3 {
        return c;
    }
    let sx = if d.x.abs() > 1e-3 { (r.width() / 2.0) / d.x.abs() } else { f32::MAX };
    let sy = if d.y.abs() > 1e-3 { (r.height() / 2.0) / d.y.abs() } else { f32::MAX };
    c + d * sx.min(sy).min(1.0)
}

fn dist_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
    (a + ab * t - p).length()
}

/// A clip name picker; returns true when changed.
fn clip_combo(ui: &mut egui::Ui, id: impl std::hash::Hash, name: &mut String, clips: &[String]) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt(id).width(130.0).selected_text(name.clone()).show_ui(ui, |ui| {
        for c in clips {
            if ui.selectable_label(*name == *c, c.as_str()).clicked() {
                *name = c.clone();
                changed = true;
            }
        }
    });
    changed
}

/// Edit a child that should be a clip; other children are shown as text.
fn child_clip(ui: &mut egui::Ui, id: impl std::hash::Hash, node: &mut BlendNode, clips: &[String]) -> bool {
    match node {
        BlendNode::Clip { name, .. } => clip_combo(ui, id, name, clips),
        other => {
            ui.label(RichText::new(format!("({}, edit in the file)", anim_graph::kind_name(other))).color(theme::text_dim()));
            false
        }
    }
}

fn param_edit(ui: &mut egui::Ui, label: &str, p: &mut String) -> bool {
    ui.label(label);
    ui.add(egui::TextEdit::singleline(p).desired_width(120.0)).changed()
}

/// Edit a state's content. Returns true when changed.
fn node_editor(ui: &mut egui::Ui, node: &mut BlendNode, clips: &[String]) -> bool {
    let mut ch = false;
    match node {
        BlendNode::Clip { name, speed } => {
            ui.horizontal(|ui| {
                ui.label("Clip");
                ch |= clip_combo(ui, "ge_clip", name, clips);
                ui.label("Speed");
                ch |= ui.add(egui::DragValue::new(speed).speed(0.01).range(0.0..=10.0)).changed();
            });
        }
        BlendNode::Blend2 { param, a, b } => {
            ui.horizontal(|ui| ch |= param_edit(ui, "Parameter", param));
            ui.horizontal(|ui| {
                ui.label("0 →");
                ch |= child_clip(ui, "ge_b2a", a, clips);
            });
            ui.horizontal(|ui| {
                ui.label("1 →");
                ch |= child_clip(ui, "ge_b2b", b, clips);
            });
        }
        BlendNode::Add { param, base, add } => {
            ui.horizontal(|ui| ch |= param_edit(ui, "Amount", param));
            ui.horizontal(|ui| {
                ui.label("Base");
                ch |= child_clip(ui, "ge_addb", base, clips);
            });
            ui.horizontal(|ui| {
                ui.label("Add");
                ch |= child_clip(ui, "ge_adda", add, clips);
            });
        }
        BlendNode::TimeScale { param, input } => {
            ui.horizontal(|ui| ch |= param_edit(ui, "Rate", param));
            ui.horizontal(|ui| {
                ui.label("Input");
                ch |= child_clip(ui, "ge_ts", input, clips);
            });
        }
        BlendNode::Layer { param, base, layer, bones } => {
            ui.horizontal(|ui| ch |= param_edit(ui, "Amount", param)).response.on_hover_text("0: only the base; 1: the layer fully on its bones.");
            ui.horizontal(|ui| {
                ui.label("Base");
                ch |= child_clip(ui, "ge_lb", base, clips);
            });
            ui.horizontal(|ui| {
                ui.label("Layer");
                ch |= child_clip(ui, "ge_ll", layer, clips);
            });
            ui.label(RichText::new("Bones (the layer covers them and every bone below):").color(theme::text_dim()));
            let count = bones.len();
            let mut remove = None;
            for (k, b) in bones.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ch |= ui.add(egui::TextEdit::singleline(b).desired_width(140.0).hint_text("Spine")).changed();
                    if count > 1 && ui.small_button(icons::DELETE).clicked() {
                        remove = Some(k);
                    }
                });
            }
            if let Some(k) = remove {
                bones.remove(k);
                ch = true;
            }
            if ui.button(format!("{}  Bone", icons::ADD)).clicked() {
                bones.push(String::new());
                ch = true;
            }
        }
        BlendNode::Blend1D { param, points, sync } => {
            ui.horizontal(|ui| {
                ch |= param_edit(ui, "Parameter", param);
                ch |= ui.checkbox(sync, "Sync").on_hover_text("Keep the clips in step (feet land together).").changed();
            });
            let mut remove = None;
            for (k, (x, n)) in points.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ch |= ui.add(egui::DragValue::new(x).speed(0.05)).on_hover_text("Where on the line (parameter value) this clip plays alone.").changed();
                    ch |= child_clip(ui, ("ge_b1", k), n, clips);
                    if ui.small_button(icons::DELETE).clicked() {
                        remove = Some(k);
                    }
                });
            }
            if let Some(k) = remove.filter(|_| points.len() > 1) {
                points.remove(k);
                ch = true;
            }
            if ui.button(format!("{}  Point", icons::ADD)).clicked() {
                let x = points.iter().map(|p| p.0).fold(0.0, f32::max) + 1.0;
                points.push((x, BlendNode::Clip { name: clips.first().cloned().unwrap_or_default(), speed: 1.0 }));
                ch = true;
            }
        }
        BlendNode::Blend2D { x, y, points, sync } => {
            ui.horizontal(|ui| {
                ch |= param_edit(ui, "X", x);
                ch |= param_edit(ui, "Y", y);
            });
            ch |= ui.checkbox(sync, "Sync").changed();
            let mut remove = None;
            for (k, (p, n)) in points.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ch |= ui.add(egui::DragValue::new(&mut p.x).speed(0.05).prefix("x ")).changed();
                    ch |= ui.add(egui::DragValue::new(&mut p.y).speed(0.05).prefix("y ")).changed();
                    ch |= child_clip(ui, ("ge_b2d", k), n, clips);
                    if ui.small_button(icons::DELETE).clicked() {
                        remove = Some(k);
                    }
                });
            }
            if let Some(k) = remove.filter(|_| points.len() > 1) {
                points.remove(k);
                ch = true;
            }
            if ui.button(format!("{}  Point", icons::ADD)).clicked() {
                points.push((rail_math::Vec2::new(0.0, 0.0), BlendNode::Clip { name: clips.first().cloned().unwrap_or_default(), speed: 1.0 }));
                ch = true;
            }
        }
        BlendNode::StateMachine(sm) => {
            ui.label(RichText::new(format!("A state machine with {} states. Double-click the box (or Open) to edit it.", sm.states.len())).color(theme::text_dim()));
        }
    }
    ch
}

pub fn graph_panel(app: &mut EditorApp, ui: &mut egui::Ui) {
    let Some(node) = app.scene.selected.filter(|s| is_tree(app, *s)) else { return };
    if app.graph_editor.node != Some(node) {
        idle(app);
        app.graph_editor.node = Some(node);
    }
    let root = app.scene.parent_of(node).unwrap_or(node);
    let Some(rel) = app.scene.graph_path_of(node) else {
        idle(app);
        crate::panels::hint(ui, "This AnimationTree has no tree file. Set Tree in the Inspector (+ makes a new one).");
        return;
    };
    let g = &mut app.graph_editor;
    if g.edit.as_ref().is_none_or(|e| e.rel != rel) {
        if g.edit.as_ref().is_some_and(|e| e.dirty()) {
            app.output.push("WARNING: the open animation tree has unsaved changes; save or revert it first.".into());
        } else {
            match GraphEdit::open(&app.scene.base, &rel) {
                Ok(e) => {
                    g.edit = Some(e);
                    g.preview = None;
                    g.pan = Vec2::ZERO;
                    g.error = None;
                }
                Err(e) => {
                    g.error = Some(e);
                    g.edit = None;
                }
            }
        }
    }
    let Some(mut e) = app.graph_editor.edit.take() else {
        let msg = app.graph_editor.error.clone().unwrap_or_default();
        crate::panels::hint(ui, &format!("Could not open the tree: {msg}"));
        return;
    };
    // Clips the tree's files have.
    let clips: Vec<String> = match app.scene.lib.anim_library(&e.graph.animations) {
        Ok(h) => app.scene.lib.clips(h).iter().map(|c| c.name.clone()).collect(),
        Err(err) => {
            app.graph_editor.error = Some(err);
            Vec::new()
        }
    };

    // ---- toolbar
    let (mut save, mut revert) = (false, false);
    let mut leave = 0;
    ui.horizontal(|ui| {
        let crumbs = e.breadcrumbs();
        for (k, c) in crumbs.iter().enumerate() {
            if k > 0 {
                ui.label("›");
            }
            if ui.selectable_label(k + 1 == crumbs.len(), c.as_str()).on_hover_text("Go back to this state machine.").clicked() {
                leave = crumbs.len() - 1 - k;
            }
        }
        ui.separator();
        let dirty = e.dirty();
        ui.label(RichText::new(format!("{}{}", e.rel, if dirty { " (*)" } else { "" })).color(theme::text_dim()));
        if ui.add_enabled(dirty, egui::Button::new(icons::SAVE)).on_hover_text("Save the tree file.").clicked() {
            save = true;
        }
        if ui.add_enabled(dirty, egui::Button::new(icons::RESET)).on_hover_text("Revert to the file.").clicked() {
            revert = true;
        }
        if ui.button(icons::UNDO).on_hover_text("Undo (tree only).").clicked() {
            e.undo();
        }
        if ui.button(icons::REDO).on_hover_text("Redo (tree only).").clicked() {
            e.redo();
        }
        ui.separator();
        let g = &mut app.graph_editor;
        let play = if g.playing { icons::PAUSE } else { icons::PLAY };
        if ui.button(play).on_hover_text("Run the tree on the scene with the parameters on the right (a preview).").clicked() {
            g.playing = !g.playing;
        }
        if ui.button(icons::STOP).on_hover_text("Stop the preview and show the scene as it is.").clicked() {
            g.playing = false;
            g.preview = None;
            g.current = None;
            app.scene.end_preview();
        }
        if let Some(c) = &app.graph_editor.current {
            ui.label(RichText::new(format!("State: {c}")).color(theme::success()));
        }
        if let Some(err) = &app.graph_editor.error {
            ui.label(RichText::new(err).color(theme::warning()));
        }
    });
    if leave > 0 {
        e.leave(leave);
    }
    if save {
        match e.save(&app.scene.base) {
            Ok(()) => {
                let path = app.scene.base.join(&e.rel).to_string_lossy().into_owned();
                let _ = app.scene.lib.reload_file(&mut app.scene.meshes, &path);
                app.output.push(format!("Saved {}.", e.rel));
            }
            Err(err) => app.output.push(format!("ERROR: could not save: {err}")),
        }
    }
    if revert {
        e.revert();
    }

    if e.sm().is_none() {
        ui.label(format!("The root of this tree is a {}, not a state machine.", anim_graph::kind_name(&e.graph.root)));
        if ui.button("Make the root a state machine").on_hover_text("Puts the current root into a state called \"start\".").clicked() {
            e.root_to_state_machine();
            e.layout();
        }
        app.graph_editor.edit = Some(e);
        return;
    }
    e.layout();

    // ---- canvas + side panel
    let avail = ui.available_size();
    let side_w = 320.0_f32.min(avail.x * 0.45);
    ui.horizontal_top(|ui| {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(avail.x - side_w - 8.0, avail.y.max(120.0)), Sense::click_and_drag());
        let st = &mut app.graph_editor;
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4.0, theme::viewport_bg());
        let origin = rect.left_top() + egui::vec2(40.0 + BOX.x / 2.0, 70.0 + BOX.y / 2.0) + st.pan;
        let any_box = Rect::from_min_size(rect.left_top() + egui::vec2(8.0, 8.0), egui::vec2(90.0, 26.0));
        let sm = e.sm().cloned().unwrap_or_else(|| rail_render::StateMachine { states: Vec::new(), start: 0, transitions: Vec::new(), positions: Vec::new() });
        let box_of = |i: usize| Rect::from_center_size(origin + egui::vec2(sm.positions.get(i).map(|p| p.x).unwrap_or(0.0), sm.positions.get(i).map(|p| p.y).unwrap_or(0.0)), BOX);
        let current = st.preview.as_ref().and_then(|p| p.state.current(&e.path));
        // Transitions.
        let mut segs: Vec<(Pos2, Pos2)> = Vec::new();
        for (ti, t) in sm.transitions.iter().enumerate() {
            let to = box_of(t.to);
            let from = match t.from {
                Some(f) => box_of(f),
                None => any_box,
            };
            let both = t.from.is_some_and(|f| sm.transitions.iter().any(|o| o.from == Some(t.to) && o.to == f));
            let d = (to.center() - from.center()).normalized();
            let off = if both { Vec2::new(-d.y, d.x) * 7.0 } else { Vec2::ZERO };
            let a = edge(from, to.center()) + off;
            let b = edge(to, from.center()) + off;
            let sel = e.selected == Sel::Transition(ti);
            let col = if sel { Color32::WHITE } else if t.from.is_none() { theme::warning() } else { theme::text_dim() };
            arrow(&painter, a, b, Stroke::new(if sel { 2.5_f32 } else { 1.5_f32 }, col));
            let mid = a + (b - a) * 0.5;
            painter.text(mid + off * 1.5, Align2::CENTER_BOTTOM, anim_graph::transition_label(t), FontId::proportional(10.0), col);
            segs.push((a, b));
        }
        // "Any state" box.
        painter.rect_filled(any_box, 4.0, theme::ca(theme::tokens().warning, 50));
        painter.text(any_box.center(), Align2::CENTER_CENTER, "Any state", FontId::proportional(11.0), theme::warning());
        // States.
        for (i, (name, n)) in sm.states.iter().enumerate() {
            let r = box_of(i);
            let sel = e.selected == Sel::State(i);
            painter.rect_filled(r, 6.0, theme::panel());
            let border = if current == Some(i) { theme::success() } else if sel { theme::accent() } else { theme::border() };
            painter.rect_stroke(r, 6.0, Stroke::new(if sel || current == Some(i) { 2.5_f32 } else { 1.0_f32 }, border), egui::StrokeKind::Inside);
            if i == sm.start {
                painter.rect_filled(Rect::from_min_size(r.min, egui::vec2(5.0, r.height())), 2.0, theme::success());
            }
            painter.text(r.center() - egui::vec2(0.0, 7.0), Align2::CENTER_CENTER, name, FontId::proportional(13.0), theme::text());
            let sub = match n {
                BlendNode::Clip { name, .. } => format!("Clip: {name}"),
                BlendNode::StateMachine(_) => "State machine ›".to_string(),
                other => anim_graph::kind_name(other).to_string(),
            };
            painter.text(r.center() + egui::vec2(0.0, 9.0), Align2::CENTER_CENTER, sub, FontId::proportional(10.0), theme::text_dim());
        }
        if let Some(from) = st.connect_from {
            let name = from.and_then(|f| sm.states.get(f)).map(|s| s.0.clone()).unwrap_or_else(|| "any state".into());
            painter.text(rect.left_bottom() + egui::vec2(8.0, -8.0), Align2::LEFT_BOTTOM, format!("Click the state to go to from '{name}' (Esc cancels)."), FontId::proportional(12.0), theme::warning());
        } else {
            painter.text(rect.left_bottom() + egui::vec2(8.0, -8.0), Align2::LEFT_BOTTOM, "Double-click: new state (or open a state machine) · drag: move · Delete: remove", FontId::proportional(11.0), theme::text_dim());
        }
        // What is at a point.
        let hit_state = |p: Pos2| (0..sm.states.len()).rev().find(|&i| box_of(i).contains(p));
        let hit_transition = |p: Pos2| segs.iter().position(|(a, b)| dist_to_segment(p, *a, *b) < 6.0);
        if resp.drag_started() {
            let o = ui.input(|i| i.pointer.press_origin()).unwrap_or(rect.center());
            st.drag = Some(match hit_state(o) {
                Some(i) => {
                    e.checkpoint();
                    e.selected = Sel::State(i);
                    GDrag::State { i, grab: o - box_of(i).center() }
                }
                None => GDrag::Pan,
            });
        }
        if resp.dragged() {
            match &st.drag {
                Some(GDrag::State { i, grab }) => {
                    if let Some(p) = resp.interact_pointer_pos() {
                        let c = p - *grab - origin;
                        // Snap to a 10 px grid.
                        e.move_state(*i, rail_math::Vec2::new((c.x / 10.0).round() * 10.0, (c.y / 10.0).round() * 10.0));
                    }
                }
                Some(GDrag::Pan) => st.pan += resp.drag_delta(),
                None => {}
            }
        }
        if resp.drag_stopped() {
            st.drag = None;
        }
        if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                match (hit_state(p), st.connect_from) {
                    (Some(i), Some(from)) => {
                        e.add_transition(from, i);
                        st.connect_from = None;
                    }
                    (Some(i), None) => e.selected = Sel::State(i),
                    (None, _) => {
                        st.connect_from = None;
                        e.selected = match hit_transition(p) {
                            Some(t) => Sel::Transition(t),
                            None => Sel::None,
                        };
                    }
                }
            }
        }
        if resp.double_clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                match hit_state(p) {
                    Some(i) => {
                        e.enter(i);
                    }
                    None => {
                        let c = p - origin;
                        e.add_state("state", anim_graph::default_node("Clip", &clips), rail_math::Vec2::new((c.x / 10.0).round() * 10.0, (c.y / 10.0).round() * 10.0));
                    }
                }
            }
        }
        if resp.hovered() {
            if ui.input(|i| i.key_pressed(egui::Key::Delete)) {
                match e.selected {
                    Sel::State(i) => e.remove_state(i),
                    Sel::Transition(t) => e.remove_transition(t),
                    Sel::None => {}
                }
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                st.connect_from = None;
            }
        }

        // ---- side panel
        ui.vertical(|ui| {
            ui.set_width(side_w);
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| side_panel(ui, &mut e, &mut app.graph_editor, &clips, &app.files));
        });
    });
    // Files added/removed in the side panel go through the scene's library next frame.

    // ---- preview
    let st = &mut app.graph_editor;
    if st.playing {
        if st.preview.as_ref().is_none_or(|p| p.stale(&e.graph)) {
            match GraphPreview::new(&mut app.scene, &e.graph) {
                Ok(mut p) => {
                    for (k, v) in &st.params {
                        p.state.set_param(k, *v);
                    }
                    st.preview = Some(p);
                    st.error = None;
                }
                Err(err) => {
                    st.error = Some(err);
                    st.playing = false;
                }
            }
        }
        if let Some(p) = &mut st.preview {
            for (k, v) in &st.params {
                p.state.set_param(k, *v);
            }
            st.current = p.step(ui.input(|i| i.stable_dt).min(0.1), &mut app.scene, root);
            ui.ctx().request_repaint();
        }
    }
    // One undo step per side-panel edit.
    if !ui.input(|i| i.pointer.any_down()) && !ui.ctx().wants_keyboard_input() {
        app.graph_editor.editing = false;
    }
    app.graph_editor.edit = Some(e);
}

fn side_panel(ui: &mut egui::Ui, e: &mut GraphEdit, st: &mut GraphEditorState, clips: &[String], files: &[rail_editor_model::files::FileEntry]) {
    match e.selected {
        Sel::State(i) => {
            let Some(sm) = e.sm() else { return };
            let Some((name, node)) = sm.states.get(i).cloned() else { return };
            let start = sm.start == i;
            let others: Vec<(usize, String)> = sm.states.iter().enumerate().filter(|(j, _)| *j != i).map(|(j, s)| (j, s.0.clone())).collect();
            ui.label(RichText::new("State").family(theme::bold()));
            if st.rename.0 != i || (!ui.ctx().wants_keyboard_input() && st.rename.1 != name) {
                st.rename = (i, name.clone());
            }
            ui.horizontal(|ui| {
                ui.label("Name");
                let r = ui.add(egui::TextEdit::singleline(&mut st.rename.1).desired_width(150.0));
                if r.lost_focus() {
                    let new = st.rename.1.clone();
                    if let Err(err) = e.rename_state(i, &new) {
                        st.error = Some(err);
                        st.rename.1 = name.clone();
                    }
                }
            });
            ui.horizontal(|ui| {
                if ui.add_enabled(!start, egui::Button::new("Start state")).on_hover_text("The state the machine begins in.").clicked() {
                    e.set_start(i);
                }
                if ui.button(format!("{}  Delete", icons::DELETE)).clicked() {
                    e.remove_state(i);
                }
                if matches!(node, BlendNode::StateMachine(_)) && ui.button("Open ›").clicked() {
                    e.enter(i);
                }
            });
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("ge_to").width(130.0).selected_text("Transition to…").show_ui(ui, |ui| {
                    for (j, n) in &others {
                        if ui.selectable_label(false, n.as_str()).clicked() {
                            e.add_transition(Some(i), *j);
                        }
                    }
                });
                if ui.button("Connect…").on_hover_text("Then click the state to go to.").clicked() {
                    st.connect_from = Some(Some(i));
                }
            });
            if let Some(p) = &mut st.preview {
                if ui.button("Go here (preview)").on_hover_text("travel() to this state in the preview.").clicked() {
                    p.state.travel(&name);
                }
            }
            ui.separator();
            let kind = anim_graph::kind_name(&node);
            let mut new_kind = None;
            ui.horizontal(|ui| {
                ui.label("Plays");
                egui::ComboBox::from_id_salt("ge_kind").width(130.0).selected_text(kind).show_ui(ui, |ui| {
                    for k in anim_graph::KINDS {
                        if ui.selectable_label(k == kind, k).clicked() && k != kind {
                            new_kind = Some(k);
                        }
                    }
                });
            });
            if let Some(k) = new_kind {
                e.checkpoint();
                e.set_state_node(i, anim_graph::default_node(k, clips));
            } else {
                let mut n = node.clone();
                if node_editor(ui, &mut n, clips) {
                    begin(e, st);
                    e.set_state_node(i, n);
                }
            }
        }
        Sel::Transition(ti) => {
            let Some(sm) = e.sm() else { return };
            let Some(t) = sm.transitions.get(ti).cloned() else { return };
            let name = |k: Option<usize>| k.and_then(|k| sm.states.get(k)).map(|s| s.0.clone()).unwrap_or_else(|| "any state".into());
            ui.label(RichText::new(format!("Transition: {} → {}", name(t.from), name(Some(t.to)))).family(theme::bold()));
            let mut t2: Transition = t.clone();
            let mut cond = t2.condition.clone().unwrap_or_default();
            let mut ch = false;
            ui.horizontal(|ui| {
                ui.label("Fade");
                ch |= ui.add(egui::DragValue::new(&mut t2.fade).speed(0.01).range(0.0..=10.0).suffix(" s")).on_hover_text("Cross-fade time.").changed();
            });
            ui.horizontal(|ui| {
                ui.label("When");
                ch |= ui.add(egui::TextEdit::singleline(&mut cond).hint_text("parameter").desired_width(130.0)).on_hover_text("Taken while this parameter is on (true / > 0.5). Empty: no condition.").changed();
            });
            ch |= ui.checkbox(&mut t2.at_end, "At end").on_hover_text("Taken when the current state's animation has ended.").changed();
            if t2.condition.is_none() && !t2.at_end && cond.trim().is_empty() {
                ui.label(RichText::new("Without a condition or At end, only travel() takes it.").color(theme::text_dim()));
            }
            if ch {
                t2.condition = Some(cond.trim().to_string()).filter(|c| !c.is_empty());
                begin(e, st);
                e.set_transition(ti, t2);
            }
            if ui.button(format!("{}  Delete", icons::DELETE)).clicked() {
                e.remove_transition(ti);
            }
        }
        Sel::None => {
            ui.label(RichText::new("Tree").family(theme::bold()));
            ui.label(RichText::new("Animation files the clips come from:").color(theme::text_dim()));
            let mut remove = None;
            for (k, f) in e.graph.animations.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(f.as_str());
                    if ui.small_button(icons::DELETE).clicked() {
                        remove = Some(k);
                    }
                });
            }
            if let Some(k) = remove {
                e.checkpoint();
                e.graph.animations.remove(k);
            }
            let candidates: Vec<String> = files
                .iter()
                .filter(|f| {
                    let l = f.rel.to_ascii_lowercase();
                    !f.is_dir() && (l.ends_with(".ranim") || l.ends_with(".glb") || l.ends_with(".gltf")) && !e.graph.animations.contains(&f.rel)
                })
                .map(|f| f.rel.clone())
                .collect();
            egui::ComboBox::from_id_salt("ge_add_file").width(160.0).selected_text("Add file…").show_ui(ui, |ui| {
                for c in &candidates {
                    if ui.selectable_label(false, c.as_str()).clicked() {
                        e.checkpoint();
                        e.graph.animations.push(c.clone());
                    }
                }
            });
            if !clips.is_empty() {
                ui.label(RichText::new(format!("Clips: {}", clips.join(", "))).color(theme::text_dim()));
            }
            if ui.button(format!("{}  State", icons::ADD)).on_hover_text("Add a state (or double-click the graph).").clicked() {
                let n = e.sm().map(|s| s.states.len()).unwrap_or(0) as f32;
                e.add_state("state", anim_graph::default_node("Clip", clips), rail_math::Vec2::new(0.0, 120.0 * (n / 4.0).ceil()));
            }
            if ui.button("Transition from any state…").on_hover_text("Then click the state to go to.").clicked() {
                st.connect_from = Some(None);
            }
        }
    }
    // Parameters for the preview.
    ui.separator();
    ui.label(RichText::new("Preview parameters").family(theme::bold())).on_hover_text("Values used by Play. In the game, scripts set them with set_param().");
    let names = e.params();
    if names.is_empty() {
        ui.label(RichText::new("The tree reads no parameters.").color(theme::text_dim()));
    }
    for n in names {
        let mut v = st.params.iter().find(|p| p.0 == n).map(|p| p.1).unwrap_or(0.0);
        ui.horizontal(|ui| {
            ui.label(n.as_str());
            let mut on = v > 0.5;
            if ui.add(egui::DragValue::new(&mut v).speed(0.02)).changed() {
                set(&mut st.params, &n, v);
            }
            if ui.checkbox(&mut on, "").on_hover_text("On/off (1/0), for conditions.").changed() {
                set(&mut st.params, &n, if on { 1.0 } else { 0.0 });
            }
        });
    }
}

/// One undo step for a side-panel edit (until the mouse and keyboard let go).
fn begin(e: &mut GraphEdit, st: &mut GraphEditorState) {
    if !st.editing {
        e.checkpoint();
        st.editing = true;
    }
}

fn set(params: &mut Vec<(String, f32)>, name: &str, v: f32) {
    match params.iter_mut().find(|p| p.0 == name) {
        Some(p) => p.1 = v,
        None => params.push((name.to_string(), v)),
    }
}
