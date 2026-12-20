//! Animation tab (bottom dock): the timeline of an Animator's `.ranim`
//! clips. Pick a clip, add tracks for nodes under the Animator's parent,
//! double-click to add keys, drag keys to move them, switch to curves to
//! drag values, add events, play and scrub. The scene shows the clip at
//! the playhead (a preview: saving the scene keeps the real values).
//! The logic lives in `rail_editor_model::timeline`.

use crate::app::EditorApp;
use crate::{icons, theme};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke};
use rail_editor_model::timeline::{self, AnimEdit};
use rail_render::{Clip, Interp, TrackProp};
use rail_scene::{NodeId, NodeKind};

const LABEL_W: f32 = 230.0;
const ROW_H: f32 = 22.0;
const RULER_H: f32 = 20.0;

/// What a click hits: a key (track, key, value index) or an event.
type Hit = (Option<(usize, usize, usize)>, Option<usize>);

enum Drag {
    /// Moving the selected keys/event; seconds applied so far.
    Keys { applied: f32 },
    Playhead,
    /// Curves view: dragging one value of a key up and down.
    Value { track: usize, key: usize, comp: usize },
}

pub struct TimelineState {
    pub edit: Option<AnimEdit>,
    /// The Animator the timeline belongs to.
    pub animator: Option<NodeId>,
    /// Pixels per second, and the time at the left edge.
    zoom: f32,
    scroll: f32,
    curves: bool,
    /// Track whose curves are shown.
    curve_track: Option<usize>,
    drag: Option<Drag>,
    new_target: String,
    new_prop: TrackProp,
    event_method: String,
    /// What the scene shows (time, clip), to preview only on changes.
    shown: Option<(u32, Clip)>,
}

impl Default for TimelineState {
    fn default() -> Self {
        TimelineState {
            edit: None,
            animator: None,
            zoom: 160.0,
            scroll: 0.0,
            curves: false,
            curve_track: None,
            drag: None,
            new_target: ".".into(),
            new_prop: TrackProp::Position,
            event_method: "on_event".into(),
            shown: None,
        }
    }
}

/// The timeline is not on screen: show the scene's real values again.
pub fn idle(app: &mut EditorApp) {
    if app.timeline.shown.take().is_some() {
        app.scene.end_preview();
    }
    if let Some(e) = &mut app.timeline.edit {
        e.playing = false;
    }
}

fn is_animator(app: &EditorApp, id: NodeId) -> bool {
    matches!(app.scene.kind_of(id), Some(NodeKind::Animator { .. }))
}

/// Open a clip in the timeline (unless the open one has unsaved changes).
fn open_clip(app: &mut EditorApp, rel: &str) {
    if app.timeline.edit.as_ref().is_some_and(|e| e.dirty()) {
        app.log("WARNING: save or revert the open animation first.");
        return;
    }
    idle(app);
    match AnimEdit::open(&app.scene.base, rel) {
        Ok(e) => {
            app.timeline.scroll = 0.0;
            app.timeline.curve_track = None;
            app.timeline.edit = Some(e);
        }
        Err(e) => app.log(format!("Could not open the animation: {e}")),
    }
}

fn diamond(p: &egui::Painter, c: Pos2, r: f32, fill: Color32, stroke: Stroke) {
    p.add(egui::Shape::convex_polygon(vec![c + egui::vec2(0.0, -r), c + egui::vec2(r, 0.0), c + egui::vec2(0.0, r), c + egui::vec2(-r, 0.0)], fill, stroke));
}

/// Seconds between ruler ticks for a zoom (pixels per second).
fn tick_step(zoom: f32) -> f32 {
    [0.01, 0.02, 0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0].into_iter().find(|s| s * zoom >= 60.0).unwrap_or(60.0)
}

pub fn timeline_panel(app: &mut EditorApp, ui: &mut egui::Ui) {
    // An AnimationTree selected: its graph instead.
    if crate::graph_editor::wants(app) {
        idle(app);
        crate::graph_editor::graph_panel(app, ui);
        return;
    }
    crate::graph_editor::idle(app);
    // Which Animator: the selected one, else the last one.
    if let Some(sel) = app.scene.selected.filter(|s| is_animator(app, *s)) {
        if app.timeline.animator != Some(sel) {
            idle(app);
            app.timeline.animator = Some(sel);
            if app.timeline.edit.as_ref().is_some_and(|e| !app.scene.anim_paths_of(sel).contains(&e.rel)) && !app.timeline.edit.as_ref().is_some_and(|e| e.dirty()) {
                app.timeline.edit = None;
            }
        }
    }
    let Some(anim) = app.timeline.animator.filter(|a| app.scene.contains(*a) && is_animator(app, *a)) else {
        app.timeline.animator = None;
        idle(app);
        crate::panels::hint(ui, "Select an Animator to edit its animations on a timeline, or an AnimationTree to edit its graph. (Add one with + in the Scene panel.)");
        return;
    };
    let root = app.scene.parent_of(anim).unwrap_or(anim);
    let files: Vec<String> = app.scene.anim_paths_of(anim).into_iter().filter(|p| p.to_ascii_lowercase().ends_with(".ranim")).collect();
    if app.timeline.edit.is_none() {
        if let Some(first) = files.first().cloned() {
            open_clip(app, &first);
        }
    }

    // ---- toolbar
    let mut new_clip = false;
    let mut choose: Option<String> = None;
    let (mut save, mut revert) = (false, false);
    ui.horizontal(|ui| {
        let cur = app.timeline.edit.as_ref().map(|e| e.rel.clone()).unwrap_or_default();
        let dirty = app.timeline.edit.as_ref().is_some_and(|e| e.dirty());
        egui::ComboBox::from_id_salt("timeline_clip")
            .width(190.0)
            .selected_text(if cur.is_empty() { "(no animation)".to_string() } else { format!("{cur}{}", if dirty { " (*)" } else { "" }) })
            .show_ui(ui, |ui| {
                for f in &files {
                    if ui.selectable_label(*f == cur, f.as_str()).clicked() {
                        choose = Some(f.clone());
                    }
                }
            })
            .response
            .on_hover_text("The animation being edited. Clips inside .glb models can't be edited here.");
        if ui.button(icons::ADD).on_hover_text("New animation: makes a .ranim file and adds it to this Animator.").clicked() {
            new_clip = true;
        }
        let Some(e) = &mut app.timeline.edit else { return };
        ui.separator();
        let play = if e.playing { icons::PAUSE } else { icons::PLAY };
        if ui.button(play).on_hover_text("Play / pause the preview.").clicked() {
            if !e.playing && !e.clip.looping && e.time >= e.clip.length {
                e.time = 0.0;
            }
            e.playing = !e.playing;
        }
        if ui.button(icons::STOP).on_hover_text("Stop and go back to the start.").clicked() {
            e.playing = false;
            e.time = 0.0;
        }
        ui.add(egui::DragValue::new(&mut e.time).speed(0.01).range(0.0..=e.clip.length).fixed_decimals(2).suffix(" s")).on_hover_text("Playhead time.");
        ui.label(RichText::new("Length").color(theme::text_dim()));
        let mut len = e.clip.length;
        let r = ui.add(egui::DragValue::new(&mut len).speed(0.01).range(0.01..=600.0).fixed_decimals(2).suffix(" s"));
        if r.drag_started() || r.gained_focus() {
            e.checkpoint();
        }
        if r.changed() {
            e.set_length(len);
        }
        let mut looping = e.clip.looping;
        if ui.checkbox(&mut looping, "Loop").on_hover_text("Start over at the end.").changed() {
            e.checkpoint();
            e.clip.looping = looping;
        }
        let snap_name = |s: f32| if s == 0.0 { "Off".to_string() } else if (s - 1.0 / 30.0).abs() < 1e-6 { "1/30 s".to_string() } else { format!("{s} s") };
        egui::ComboBox::from_id_salt("timeline_snap").width(70.0).selected_text(snap_name(e.snap)).show_ui(ui, |ui| {
            for s in [0.0, 0.01, 1.0 / 30.0, 0.05, 0.1, 0.25, 0.5, 1.0] {
                ui.selectable_value(&mut e.snap, s, snap_name(s));
            }
        });
        ui.toggle_value(&mut app.timeline.curves, "Curves").on_hover_text("Show the values of the selected track as curves; drag keys up and down.");
        ui.separator();
        if ui.add_enabled(dirty, egui::Button::new(icons::SAVE)).on_hover_text("Save the animation file.").clicked() {
            save = true;
        }
        if ui.add_enabled(dirty, egui::Button::new(icons::RESET)).on_hover_text("Revert to the file.").clicked() {
            revert = true;
        }
        if ui.button(icons::UNDO).on_hover_text("Undo (timeline only).").clicked() {
            e.undo();
        }
        if ui.button(icons::REDO).on_hover_text("Redo (timeline only).").clicked() {
            e.redo();
        }
    });
    if let Some(f) = choose {
        open_clip(app, &f);
    }
    if new_clip {
        let name = app.scene.name_of(root).to_string();
        match app.scene.create_animation(&name) {
            Ok(path) => {
                let mut v = app.scene.anim_paths_of(anim);
                v.push(path.clone());
                app.scene.label_next("Add Animation");
                let key = app.scene.fresh_key();
                if let Err(e) = app.scene.set_anim_paths(anim, v, key) {
                    app.log(format!("Could not add the animation: {e}"));
                }
                app.scene.end_change();
                app.files_dirty = true;
                open_clip(app, &path);
            }
            Err(e) => app.log(format!("Could not create the animation: {e}")),
        }
    }
    if save {
        if let Some(e) = &mut app.timeline.edit {
            match e.save(&app.scene.base) {
                Ok(()) => {
                    // The Animator plays the new version.
                    let path = app.scene.base.join(&e.rel).to_string_lossy().into_owned();
                    let _ = app.scene.lib.reload_file(&mut app.scene.meshes, &path);
                    app.output.push(format!("Saved {}.", e.rel));
                }
                Err(err) => app.output.push(format!("ERROR: could not save: {err}")),
            }
        }
    }
    if revert {
        if let Some(e) = &mut app.timeline.edit {
            e.revert();
        }
    }
    let Some(mut e) = app.timeline.edit.take() else {
        crate::panels::hint(ui, "This Animator has no .ranim animation yet. Press + to make one.");
        return;
    };

    // ---- add track / event
    ui.horizontal(|ui| {
        let mut nodes: Vec<(String, NodeId)> = vec![(".".to_string(), root)];
        for id in app.scene.subtree(root) {
            if id != root && id != anim {
                if let Some(p) = timeline::target_path(&app.scene, root, id) {
                    nodes.push((p, id));
                }
            }
        }
        let st = &mut app.timeline;
        egui::ComboBox::from_id_salt("timeline_target").width(150.0).selected_text(st.new_target.clone()).show_ui(ui, |ui| {
            for (p, _) in &nodes {
                ui.selectable_value(&mut st.new_target, p.clone(), p.as_str());
            }
        });
        let kind = nodes.iter().find(|n| n.0 == st.new_target).and_then(|n| app.scene.kind_of(n.1));
        let props = kind.map(|k| timeline::props_for(&k)).unwrap_or_default();
        if !props.contains(&st.new_prop) {
            st.new_prop = TrackProp::Position;
        }
        egui::ComboBox::from_id_salt("timeline_prop").width(90.0).selected_text(st.new_prop.name()).show_ui(ui, |ui| {
            for p in &props {
                ui.selectable_value(&mut st.new_prop, *p, p.name());
            }
        });
        if ui.button(format!("{}  Track", icons::ADD)).on_hover_text("Add a track for this node and property, with a key of its current value at the playhead.").clicked() {
            let tr = e.add_track(&st.new_target, st.new_prop);
            if let Some(v) = nodes.iter().find(|n| n.0 == st.new_target).and_then(|n| timeline::current_value(&app.scene, n.1, st.new_prop)) {
                if e.clip.tracks[tr].times.is_empty() {
                    let t = e.snap_time(e.time);
                    e.insert_key(tr, t, v);
                }
            }
            st.curve_track = Some(tr);
        }
        ui.separator();
        ui.add(egui::TextEdit::singleline(&mut st.event_method).desired_width(110.0)).on_hover_text("Function name for new events.");
        if ui.button(format!("{}  Event", icons::ADD)).on_hover_text("Add an event at the playhead: calls this function in the script of the Animator's parent.").clicked() {
            let t = e.snap_time(e.time);
            let m = st.event_method.trim().to_string();
            if !m.is_empty() {
                e.add_event(t, ".", &m);
            }
        }
        ui.label(RichText::new("Double-click a row to add a key · drag keys · Delete removes").color(theme::text_dim()).small());
    });

    // ---- timeline area
    let avail = ui.available_size();
    let selected_editor_h = if e.selected.len() == 1 || e.selected_event.is_some() { 30.0 } else { 0.0 };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(avail.x, (avail.y - selected_editor_h).max(80.0)), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, theme::field());
    let labels = Rect::from_min_max(rect.min, Pos2::new(rect.min.x + LABEL_W, rect.max.y));
    let area = Rect::from_min_max(Pos2::new(labels.max.x, rect.min.y), rect.max);
    let st = &mut app.timeline;
    let x_of = |t: f32, st: &TimelineState| area.min.x + (t - st.scroll) * st.zoom;
    let t_of = |x: f32, st: &TimelineState| st.scroll + (x - area.min.x) / st.zoom;
    let rows = e.clip.tracks.len();
    let row_y = |r: usize| rect.min.y + RULER_H + ROW_H * r as f32;

    // Ruler.
    let step = tick_step(st.zoom);
    let mut t = (st.scroll / step).floor() * step;
    while x_of(t, st) < area.max.x {
        let x = x_of(t, st);
        if x >= area.min.x {
            painter.line_segment([Pos2::new(x, rect.min.y + RULER_H - 6.0), Pos2::new(x, rect.max.y)], Stroke::new(1.0_f32, theme::grid(false)));
            painter.text(Pos2::new(x + 2.0, rect.min.y + 2.0), Align2::LEFT_TOP, format!("{t:.2}"), FontId::proportional(10.0), theme::text_dim());
        }
        t += step;
    }
    // End of the clip.
    let xe = x_of(e.clip.length, st);
    if xe < area.max.x {
        painter.rect_filled(Rect::from_min_max(Pos2::new(xe.max(area.min.x), rect.min.y + RULER_H), area.max), 0.0, Color32::from_black_alpha(60));
    }

    // Labels: Events, then tracks.
    painter.text(Pos2::new(labels.min.x + 6.0, row_y(0) + ROW_H / 2.0), Align2::LEFT_CENTER, "Events", FontId::proportional(12.0), theme::text_dim());
    let mut label_click: Option<usize> = None;
    let mut remove_track: Option<usize> = None;
    let mut toggle_interp: Option<usize> = None;
    for (i, tr) in e.clip.tracks.iter().enumerate() {
        let y = row_y(i + 1);
        if y > rect.max.y {
            break;
        }
        let r = Rect::from_min_size(Pos2::new(labels.min.x, y), egui::vec2(LABEL_W, ROW_H));
        if st.curve_track == Some(i) {
            painter.rect_filled(r, 0.0, theme::ca(theme::tokens().accent, 40));
        }
        painter.text(Pos2::new(r.min.x + 6.0, r.center().y), Align2::LEFT_CENTER, format!("{} · {}", tr.target, tr.prop.name()), FontId::proportional(12.0), theme::text());
        let resp = ui.interact(Rect::from_min_size(r.min, egui::vec2(LABEL_W - 70.0, ROW_H)), ui.id().with(("tl_label", i)), Sense::click());
        if resp.on_hover_text("Click to show this track's curves.").clicked() {
            label_click = Some(i);
        }
        let ib = Rect::from_min_size(Pos2::new(r.max.x - 66.0, r.min.y + 2.0), egui::vec2(44.0, ROW_H - 4.0));
        let ir = ui.put(ib, egui::Button::new(RichText::new(if tr.interp == Interp::Step { "Step" } else { "Linear" }).small()));
        if ir.on_hover_text("Linear: smooth between keys. Step: jumps at each key.").clicked() {
            toggle_interp = Some(i);
        }
        let db = Rect::from_min_size(Pos2::new(r.max.x - 20.0, r.min.y + 2.0), egui::vec2(18.0, ROW_H - 4.0));
        if ui.put(db, egui::Button::new(RichText::new(icons::DELETE).small())).on_hover_text("Remove this track.").clicked() {
            remove_track = Some(i);
        }
    }
    if let Some(i) = label_click {
        st.curve_track = Some(i);
    }
    if let Some(i) = toggle_interp {
        let next = if e.clip.tracks[i].interp == Interp::Step { Interp::Linear } else { Interp::Step };
        e.set_interp(i, next);
    }
    if let Some(i) = remove_track {
        e.remove_track(i);
        st.curve_track = None;
    }

    // Interaction on the time area.
    let resp = ui.interact(area, ui.id().with("tl_area"), Sense::click_and_drag());
    if resp.hovered() {
        let d = ui.input(|i| i.smooth_scroll_delta);
        if d.y != 0.0 {
            st.zoom = (st.zoom * (1.0 + d.y * 0.002)).clamp(10.0, 2000.0);
        }
        if d.x != 0.0 {
            st.scroll = (st.scroll - d.x / st.zoom).max(0.0);
        }
        if ui.input(|i| i.key_pressed(egui::Key::Delete)) {
            e.delete_selected();
        }
    }
    let shift = ui.input(|i| i.modifiers.shift);
    let curve_mode = st.curves && st.curve_track.is_some_and(|c| c < rows);
    let graph = Rect::from_min_max(Pos2::new(area.min.x, rect.min.y + RULER_H), area.max);
    let (lo, hi) = st.curve_track.map(|c| e.curve_range(c)).unwrap_or((0.0, 1.0));
    let y_of = |v: f32| graph.max.y - (v - lo) / (hi - lo) * graph.height();
    let v_of = |y: f32| lo + (graph.max.y - y) / graph.height() * (hi - lo);

    // What is under a point: a key (track, key, comp in curve mode) or an event.
    let hit = |p: Pos2, e: &AnimEdit, st: &TimelineState| -> Option<Hit> {
        if curve_mode {
            let c = st.curve_track?;
            let tr = &e.clip.tracks[c];
            for (k, (&t, &v)) in tr.times.iter().zip(&tr.values).enumerate() {
                let d = timeline::display(tr.prop, v);
                for comp in 0..timeline::components(tr.prop).len() {
                    if (Pos2::new(x_of(t, st), y_of(d[comp])) - p).length() < 7.0 {
                        return Some((Some((c, k, comp)), None));
                    }
                }
            }
            return None;
        }
        if (p.y - (row_y(0) + ROW_H / 2.0)).abs() < ROW_H / 2.0 {
            return e.clip.events.iter().position(|ev| (x_of(ev.time, st) - p.x).abs() < 6.0).map(|i| (None, Some(i)));
        }
        for (i, tr) in e.clip.tracks.iter().enumerate() {
            let cy = row_y(i + 1) + ROW_H / 2.0;
            if (p.y - cy).abs() < ROW_H / 2.0 {
                return tr.times.iter().position(|&t| (x_of(t, st) - p.x).abs() < 6.0).map(|k| (Some((i, k, 0)), None));
            }
        }
        None
    };

    if resp.drag_started() {
        let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(area.center());
        if origin.y < rect.min.y + RULER_H {
            st.drag = Some(Drag::Playhead);
        } else if let Some((key, ev)) = hit(origin, &e, st) {
            if let Some((i, k, comp)) = key {
                if !e.selected.contains(&(i, k)) {
                    if !shift {
                        e.clear_selection();
                    }
                    e.selected.push((i, k));
                }
                e.checkpoint();
                st.drag = Some(if curve_mode { Drag::Value { track: i, key: k, comp } } else { Drag::Keys { applied: 0.0 } });
            } else if let Some(evi) = ev {
                e.clear_selection();
                e.selected_event = Some(evi);
                e.checkpoint();
                st.drag = Some(Drag::Keys { applied: 0.0 });
            }
        }
    }
    if let (Some(p), true) = (resp.interact_pointer_pos(), resp.dragged()) {
        let at = t_of(p.x, st);
        let zoom = st.zoom;
        match &mut st.drag {
            Some(Drag::Playhead) => {
                e.time = at.clamp(0.0, e.clip.length);
                e.playing = false;
            }
            Some(Drag::Keys { applied }) => {
                let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(p);
                let raw = (p.x - origin.x) / zoom;
                // Snap the total move, then apply what is new.
                let want = if e.snap > 0.0 { (raw / e.snap).round() * e.snap } else { raw };
                let d = want - *applied;
                if d != 0.0 {
                    e.move_selected(d);
                    *applied = want;
                }
            }
            Some(Drag::Value { track, key, comp }) => {
                if let Some(v) = e.clip.tracks.get(*track).and_then(|t| t.values.get(*key)).copied() {
                    let prop = e.clip.tracks[*track].prop;
                    let mut d = timeline::display(prop, v);
                    d[*comp] = v_of(p.y);
                    e.set_value(*track, *key, timeline::from_display(prop, d));
                }
            }
            None => {}
        }
    }
    if resp.drag_stopped() {
        st.drag = None;
    }
    if resp.clicked() {
        if let Some(p) = resp.interact_pointer_pos() {
            if p.y < rect.min.y + RULER_H {
                e.time = t_of(p.x, st).clamp(0.0, e.clip.length);
                e.playing = false;
            } else {
                match hit(p, &e, st) {
                    Some((Some((i, k, _)), _)) => {
                        if !shift {
                            e.clear_selection();
                        }
                        if !e.selected.contains(&(i, k)) {
                            e.selected.push((i, k));
                        }
                        e.time = e.clip.tracks[i].times[k];
                        st.curve_track = Some(i);
                    }
                    Some((None, Some(ev))) => {
                        e.clear_selection();
                        e.selected_event = Some(ev);
                        e.time = e.clip.events[ev].time;
                    }
                    _ => e.clear_selection(),
                }
            }
        }
    }
    if resp.double_clicked() && !curve_mode {
        if let Some(p) = resp.interact_pointer_pos() {
            let t = e.snap_time(t_of(p.x, st));
            if (p.y - (row_y(0) + ROW_H / 2.0)).abs() < ROW_H / 2.0 {
                let m = st.event_method.trim().to_string();
                if !m.is_empty() {
                    e.add_event(t, ".", &m);
                }
            } else if let Some(i) = (0..rows).find(|&i| (p.y - (row_y(i + 1) + ROW_H / 2.0)).abs() < ROW_H / 2.0) {
                // The value there now (or the node's current value on an empty track).
                let tr = &e.clip.tracks[i];
                let v = tr.sample(t).or_else(|| timeline::resolve(&app.scene, root, &tr.target).and_then(|n| timeline::current_value(&app.scene, n, tr.prop)));
                if let Some(v) = v {
                    e.insert_key(i, t, v);
                    e.time = t;
                }
            }
        }
    }

    // Draw rows or curves.
    if curve_mode {
        let c = st.curve_track.unwrap_or(0);
        let tr = &e.clip.tracks[c];
        // Zero line.
        if lo < 0.0 && hi > 0.0 {
            painter.line_segment([Pos2::new(graph.min.x, y_of(0.0)), Pos2::new(graph.max.x, y_of(0.0))], Stroke::new(1.0_f32, theme::grid(true)));
        }
        painter.text(Pos2::new(graph.min.x + 4.0, graph.min.y + 2.0), Align2::LEFT_TOP, format!("{hi:.2}"), FontId::proportional(10.0), theme::text_dim());
        painter.text(Pos2::new(graph.min.x + 4.0, graph.max.y - 2.0), Align2::LEFT_BOTTOM, format!("{lo:.2}"), FontId::proportional(10.0), theme::text_dim());
        let names = timeline::components(tr.prop);
        for comp in 0..names.len() {
            let col = if names.len() == 1 { theme::accent() } else { theme::axis(comp) };
            let pts: Vec<Pos2> = e.curve(c, comp, 160).into_iter().map(|(t, v)| Pos2::new(x_of(t, st), y_of(v))).collect();
            painter.add(egui::Shape::line(pts, Stroke::new(1.5_f32, col)));
            for (k, (&t, &v)) in tr.times.iter().zip(&tr.values).enumerate() {
                let d = timeline::display(tr.prop, v);
                let sel = e.selected.contains(&(c, k));
                painter.circle_filled(Pos2::new(x_of(t, st), y_of(d[comp])), if sel { 5.0 } else { 4.0 }, if sel { Color32::WHITE } else { col });
            }
            painter.text(Pos2::new(graph.max.x - 6.0, graph.min.y + 4.0 + 12.0 * comp as f32), Align2::RIGHT_TOP, names[comp], FontId::proportional(11.0), col);
        }
    } else {
        // Events.
        for (i, ev) in e.clip.events.iter().enumerate() {
            let c = Pos2::new(x_of(ev.time, st), row_y(0) + ROW_H / 2.0);
            if area.contains(c) {
                let sel = e.selected_event == Some(i);
                painter.rect_filled(Rect::from_center_size(c, egui::vec2(6.0, 14.0)), 1.0, if sel { Color32::WHITE } else { theme::warning() });
            }
        }
        // Keys.
        for (i, tr) in e.clip.tracks.iter().enumerate() {
            let cy = row_y(i + 1) + ROW_H / 2.0;
            if cy > rect.max.y {
                break;
            }
            painter.line_segment([Pos2::new(area.min.x, row_y(i + 1)), Pos2::new(area.max.x, row_y(i + 1))], Stroke::new(1.0_f32, theme::grid(false)));
            for (k, &t) in tr.times.iter().enumerate() {
                let c = Pos2::new(x_of(t, st), cy);
                if !area.contains(c) {
                    continue;
                }
                let sel = e.selected.contains(&(i, k));
                diamond(&painter, c, if sel { 6.0 } else { 5.0 }, if sel { Color32::WHITE } else { theme::accent() }, Stroke::new(1.0_f32, Color32::from_black_alpha(160)));
            }
        }
        if rows == 0 {
            painter.text(Pos2::new(area.min.x + 10.0, row_y(1) + 4.0), Align2::LEFT_TOP, "No tracks yet: pick a node and a property above and press + Track.", FontId::proportional(12.0), theme::text_dim());
        }
    }
    // Playhead.
    let px = x_of(e.time, st);
    if px >= area.min.x && px <= area.max.x {
        painter.line_segment([Pos2::new(px, rect.min.y), Pos2::new(px, rect.max.y)], Stroke::new(1.5_f32, theme::error()));
    }

    // ---- selected key / event
    if e.selected.len() == 1 {
        let (i, k) = e.selected[0];
        if let (Some(tr), true) = (e.clip.tracks.get(i), e.clip.tracks.get(i).is_some_and(|t| k < t.times.len())) {
            let prop = tr.prop;
            let mut time = tr.times[k];
            let mut d = timeline::display(prop, tr.values[k]);
            let names = timeline::components(prop);
            let mut changed_v = false;
            let mut changed_t = false;
            let mut begin = false;
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{} · {}", tr.target, prop.name())).color(theme::text_dim()));
                ui.label("Time");
                let r = ui.add(egui::DragValue::new(&mut time).speed(0.01).range(0.0..=600.0).fixed_decimals(3).suffix(" s"));
                begin |= r.drag_started() || r.gained_focus();
                changed_t |= r.changed();
                if prop == TrackProp::Visible {
                    let mut on = d[0] > 0.5;
                    if ui.checkbox(&mut on, "Visible").changed() {
                        begin = true;
                        d[0] = if on { 1.0 } else { 0.0 };
                        changed_v = true;
                    }
                } else {
                    for (c, name) in names.iter().enumerate() {
                        ui.label(*name);
                        let r = ui.add(egui::DragValue::new(&mut d[c]).speed(if prop == TrackProp::Rotation { 0.5 } else { 0.01 }).fixed_decimals(3));
                        begin |= r.drag_started() || r.gained_focus();
                        changed_v |= r.changed();
                    }
                }
            });
            if begin {
                e.checkpoint();
            }
            if changed_v {
                e.set_value(i, k, timeline::from_display(prop, d));
            }
            if changed_t {
                let old = e.clip.tracks[i].times[k];
                e.move_selected(time - old);
            }
        }
    } else if let Some(ev) = e.selected_event.filter(|v| *v < e.clip.events.len()) {
        let mut method = e.clip.events[ev].method.clone();
        let mut target = e.clip.events[ev].target.clone();
        let mut time = e.clip.events[ev].time;
        let (mut begin, mut changed, mut moved) = (false, false, false);
        ui.horizontal(|ui| {
            ui.label("Event at");
            let r = ui.add(egui::DragValue::new(&mut time).speed(0.01).range(0.0..=600.0).fixed_decimals(3).suffix(" s"));
            begin |= r.drag_started() || r.gained_focus();
            moved |= r.changed();
            ui.label("calls");
            let r = ui.add(egui::TextEdit::singleline(&mut method).desired_width(140.0));
            begin |= r.gained_focus();
            changed |= r.changed();
            ui.label("on");
            let r = ui.add(egui::TextEdit::singleline(&mut target).desired_width(100.0)).on_hover_text("Node path from the Animator's parent (. = the parent).");
            begin |= r.gained_focus();
            changed |= r.changed();
        });
        if begin {
            e.checkpoint();
        }
        if changed {
            e.set_event(ev, &target, &method);
        }
        if moved {
            e.selected.clear();
            let old = e.clip.events[ev].time;
            e.move_selected(time - old);
        }
    }

    // ---- play and preview
    if e.playing {
        e.step(ui.input(|i| i.stable_dt).min(0.1));
        ui.ctx().request_repaint();
    }
    let changed = app.timeline.shown.as_ref().is_none_or(|(t, c)| *t != e.time.to_bits() || *c != e.clip);
    if changed {
        e.preview(&mut app.scene, root);
        app.timeline.shown = Some((e.time.to_bits(), e.clip.clone()));
    }
    app.timeline.edit = Some(e);
}
