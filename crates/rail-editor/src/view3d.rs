//! The 3D viewport: the scene rendered by the engine's software rasterizer
//! into a texture, with a grid, selection box and node icons drawn on top.
//!
//! Camera (like Unity / Godot): hold the right button to fly (mouse looks,
//! WASD moves, Q / E down / up, Shift faster, the wheel sets the speed);
//! middle-drag pans; the wheel zooms; Alt + left-drag orbits around the
//! selection; F focuses it. Left-click selects.

use crate::app::EditorApp;
use crate::{icons, theme};
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke};
use rail_math::Vec3;
use rail_scene::{NodeId, NodeKind};
use crate::app::Tool;
use rail_editor_model::gizmo::{gizmo_axes, gizmo_size, hit_handle, ring_points, GizmoDrag, GizmoMode, Handle};
use rail_editor_model::viewport::{camera_preview, emission_wire, fly_speed_step, shape_wire, node_box, node_focus, pick, OrbitCamera, Projector, SceneView, BOX_EDGES, FLY_FAST, FLY_SPEED};

pub fn select_color() -> Color32 {
    theme::select()
}

pub struct View3D {
    pub cam: OrbitCamera,
    view: SceneView,
    texture: Option<egui::TextureHandle>,
    /// What the texture shows: (scene revision, camera, size). Re-render
    /// only when one of them changes.
    shown: Option<(u64, u64, OrbitCamera, [usize; 2], u32)>,
    rgba: Vec<u8>,
    drag: Option<GizmoDrag>,
    /// Small picture of what the selected Camera3D sees.
    preview: CameraPreview,
    /// Flying (right button held on the view): its keys are not shortcuts.
    pub flying: bool,
    /// Fly speed, metres per second (the wheel while flying changes it).
    pub fly_speed: f32,
    /// Seconds left to show the fly speed after it changed.
    speed_note: f32,
    /// Box selection: where the drag started (view pixels).
    box_from: Option<Pos2>,
    /// A Path3D point being dragged: (path, point, undo key).
    path_drag: Option<(NodeId, usize, u64)>,
    /// Draw the view on the GPU with the game's look (Editor Settings).
    pub use_gpu: bool,
    gpu_tried: bool,
    /// Which renderer drew the view last ("GPU: ..." / "Software").
    pub renderer: String,
}

/// Largest 3D view the GPU draws (bigger views are drawn at this size).
const GPU_MAX: [usize; 2] = [2560, 1600];

/// The camera preview in the corner of the 3D viewport.
struct CameraPreview {
    view: SceneView,
    texture: Option<egui::TextureHandle>,
    /// (scene revision, particle step, camera node, size, background) of the texture.
    shown: Option<(u64, u64, NodeId, [usize; 2], u32)>,
    rgba: Vec<u8>,
}

impl Default for View3D {
    fn default() -> Self {
        View3D {
            cam: OrbitCamera::default(),
            view: SceneView::new(),
            texture: None,
            shown: None,
            rgba: Vec::new(),
            drag: None,
            preview: CameraPreview { view: SceneView::new(), texture: None, shown: None, rgba: Vec::new() },
            flying: false,
            fly_speed: FLY_SPEED,
            speed_note: 0.0,
            box_from: None,
            path_drag: None,
            use_gpu: true,
            gpu_tried: false,
            renderer: String::from("Software"),
        }
    }
}

impl View3D {
    /// Point the camera at a node (F / double-click in the tree).
    pub fn focus(&mut self, app_scene: &rail_editor_model::EditScene, n: NodeId) {
        let (c, r) = node_focus(app_scene, n);
        self.cam.focus(c, r);
    }
}

fn to_pos(rect: Rect, p: (f32, f32)) -> Pos2 {
    Pos2::new(rect.min.x + p.0, rect.min.y + p.1)
}

/// Icon shown in the viewport for nodes that have no visible shape.
fn node_marker(kind: &NodeKind) -> Option<&'static str> {
    match kind {
        NodeKind::Camera { .. } => Some(icons::CAMERA),
        NodeKind::Light { .. } | NodeKind::SpotLight { .. } => Some(icons::LIGHT),
        NodeKind::WorldEnvironment { .. } => Some(icons::ENVIRONMENT),
        NodeKind::AudioSource { .. } => Some(icons::AUDIO),
        NodeKind::Animator { .. } | NodeKind::AnimationTree { .. } => Some(icons::ANIMATION),
        NodeKind::BoneAttachment { .. } => Some(icons::LINKED),
        NodeKind::Particles3D { .. } => Some(icons::PARTICLES),
        NodeKind::NavAgent { .. } => Some(icons::AGENT),
        _ => None,
    }
}

pub fn view3d(app: &mut EditorApp, ui: &mut egui::Ui) {
    let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    let ppp = ui.ctx().pixels_per_point();
    let px = [((rect.width() * ppp).round() as usize).max(4), ((rect.height() * ppp).round() as usize).max(4)];

    // ---- camera controls (like Unity / Godot)
    let (shift, alt) = ui.input(|i| (i.modifiers.shift, i.modifiers.alt));
    let d = resp.drag_delta();
    let scroll = if resp.hovered() || app.view3d.flying { ui.input(|i| i.smooth_scroll_delta.y) } else { 0.0 };
    // Right button held on the view: fly.
    let flying = resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.secondary_down());
    app.view3d.flying = flying;
    let dt = ui.input(|i| i.stable_dt).clamp(0.0, 0.1);
    app.view3d.speed_note = (app.view3d.speed_note - dt).max(0.0);
    if flying {
        let md = ui.input(|i| i.pointer.delta());
        app.view3d.cam.look(md.x, md.y);
        let key = |k: egui::Key| ui.input(|i| i.key_down(k)) as i32 as f32;
        let dir = Vec3::new(key(egui::Key::D) - key(egui::Key::A), key(egui::Key::E) - key(egui::Key::Q), key(egui::Key::W) - key(egui::Key::S));
        if dir != Vec3::ZERO {
            let speed = app.view3d.fly_speed * if shift { FLY_FAST } else { 1.0 };
            app.view3d.cam.fly(dir.normalize_or_zero() * speed * dt);
        }
        // The wheel while flying: fly speed, not zoom.
        if scroll != 0.0 {
            app.view3d.fly_speed = fly_speed_step(app.view3d.fly_speed, scroll / 60.0);
            app.view3d.speed_note = 1.5;
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::None);
        // Keep moving while a key is held, even with the mouse still.
        ui.ctx().request_repaint();
    } else {
        if resp.dragged_by(egui::PointerButton::Middle) {
            app.view3d.cam.pan(d.x, d.y, rect.height());
        } else if alt && resp.dragged_by(egui::PointerButton::Primary) {
            // Around the selection (or the point the camera looks at).
            let pivot = app.scene.selected.filter(|s| app.scene.contains(*s) && *s != app.scene.root).map_or(app.view3d.cam.target, |s| node_focus(&app.scene, s).0);
            app.view3d.cam.orbit_around(pivot, d.x, d.y);
        }
        if scroll != 0.0 {
            app.view3d.cam.zoom(scroll / 60.0);
        }
    }
    if app.view3d.speed_note > 0.0 {
        ui.ctx().request_repaint();
    }

    // ---- render (only when something changed)
    let bg = theme::tokens().viewport_bg.to_u32();
    let key = (app.scene.revision, app.scene.particle_tick, app.view3d.cam, px, bg);
    let v = &mut app.view3d;
    // The GPU (started once, when wanted): the game's look in the view.
    #[cfg(feature = "gpu")]
    if v.use_gpu && v.view.gpu.is_none() && !v.gpu_tried {
        v.gpu_tried = true;
        match rail_render_wgpu::start(GPU_MAX[0], GPU_MAX[1]) {
            Ok((g, name)) => {
                v.view.gpu = Some(g);
                v.renderer = format!("GPU: {name}");
            }
            Err(e) => v.renderer = format!("Software (no GPU: {e})"),
        }
        v.shown = None;
    }
    if !v.use_gpu && v.view.gpu.is_some() {
        v.view.gpu = None;
        v.gpu_tried = false;
        v.renderer = "Software".into();
        v.shown = None;
    }
    if v.shown != Some(key) || v.texture.is_none() {
        let cam = v.cam;
        v.view.background = bg;
        // A view bigger than the GPU's largest image is drawn smaller (and scaled up).
        let px = if v.view.gpu.is_some() {
            let k = (GPU_MAX[0] as f32 / px[0] as f32).min(GPU_MAX[1] as f32 / px[1] as f32).min(1.0);
            [((px[0] as f32 * k) as usize).max(4), ((px[1] as f32 * k) as usize).max(4)]
        } else {
            px
        };
        v.view.render(&app.scene, &cam.view(), &cam.proj(px[0] as f32 / px[1] as f32), px[0], px[1]);
        if v.view.gpu.is_none() && v.renderer.starts_with("GPU") {
            v.renderer = "Software (the GPU could not draw the view)".into();
        }
        v.rgba.clear();
        v.rgba.reserve(v.view.pixels.len() * 4);
        for p in &v.view.pixels {
            v.rgba.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]);
        }
        let image = egui::ColorImage::from_rgba_unmultiplied([v.view.width, v.view.height], &v.rgba);
        match &mut v.texture {
            Some(t) => t.set(image, egui::TextureOptions::LINEAR),
            None => v.texture = Some(ui.ctx().load_texture("viewport_3d", image, egui::TextureOptions::LINEAR)),
        }
        v.shown = Some(key);
    }
    let painter = ui.painter_at(rect);
    if let Some(t) = &app.view3d.texture {
        painter.image(t.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
    }

    // ---- overlays
    let pr = Projector::new(&app.view3d.cam, rect.width(), rect.height());
    draw_grid(&painter, rect, &pr, &app.view3d.cam);

    let mut markers: Vec<(NodeId, Pos2)> = Vec::new();
    for n in app.scene.subtree(app.scene.root) {
        let Some(kind) = app.scene.kind_of(n) else { continue };
        let Some(icon) = node_marker(&kind) else { continue };
        let p = app.scene.global(n).transform_point(Vec3::ZERO);
        if let Some(sp) = pr.point(p) {
            let pos = to_pos(rect, sp);
            let selected = app.scene.is_selected(n);
            painter.circle_filled(pos, 12.0, theme::overlay_bg());
            painter.circle_stroke(pos, 12.0, Stroke::new(if selected { 2.0_f32 } else { 1.0_f32 }, if selected { select_color() } else { Color32::from_gray(150) }));
            painter.text(pos, egui::Align2::CENTER_CENTER, icon, egui::FontId::proportional(13.0), Color32::WHITE);
            markers.push((n, pos));
        }
        // An OmniLight3D's reach: three circles, brighter when selected.
        if let NodeKind::Light { range, .. } = kind {
            if range > 0.0 {
                let c = app.scene.global(n).transform_point(Vec3::ZERO);
                let col = if app.scene.is_selected(n) { theme::warning() } else { theme::warning().gamma_multiply(0.35) };
                for axis in 0..3 {
                    let mut prev: Option<Vec3> = None;
                    for i in 0..=48 {
                        let a = i as f32 / 48.0 * std::f32::consts::TAU;
                        let (s, co) = (a.sin() * range, a.cos() * range);
                        let p = c + match axis {
                            0 => Vec3::new(co, s, 0.0),
                            1 => Vec3::new(co, 0.0, s),
                            _ => Vec3::new(0.0, co, s),
                        };
                        if let Some(q) = prev {
                            if let Some((sa, sb)) = pr.segment(q, p) {
                                painter.line_segment([to_pos(rect, sa), to_pos(rect, sb)], Stroke::new(1.0_f32, col));
                            }
                        }
                        prev = Some(p);
                    }
                }
            }
        }
        // A MultiMeshInstance3D: the box its copies are scattered in.
        if let NodeKind::MultiMesh { extent, .. } = kind {
            let g = app.scene.global(n);
            let col = if app.scene.is_selected(n) { theme::accent() } else { theme::accent().gamma_multiply(0.35) };
            let e = extent;
            let c = |x: f32, y: f32, z: f32| g.transform_point(Vec3::new(x * e.x, y * e.y, z * e.z));
            let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
            for ys in [-1.0, 1.0] {
                for i in 0..4 {
                    let (a, b) = (corners[i], corners[(i + 1) % 4]);
                    if let Some((sa, sb)) = pr.segment(c(a.0, ys, a.1), c(b.0, ys, b.1)) {
                        painter.line_segment([to_pos(rect, sa), to_pos(rect, sb)], Stroke::new(1.0_f32, col));
                    }
                }
                if e.y == 0.0 {
                    break;
                }
            }
        }
        // A Path3D: its smooth line and points (numbered when selected).
        if let NodeKind::Path3D { closed } = kind {
            let g = app.scene.global(n);
            let sel = app.scene.is_selected(n);
            let col = if sel { theme::accent() } else { theme::accent().gamma_multiply(0.5) };
            let pts = rail_scene::path::parse_points(app.scene.tree.text(n));
            let baked = rail_scene::BakedPath::new(&pts, closed);
            for w in baked.points.windows(2) {
                if let Some((sa, sb)) = pr.segment(g.transform_point(w[0]), g.transform_point(w[1])) {
                    painter.line_segment([to_pos(rect, sa), to_pos(rect, sb)], Stroke::new(if sel { 2.0_f32 } else { 1.5 }, col));
                }
            }
            for (i, p) in pts.iter().enumerate() {
                let w = g.transform_point(*p);
                if let Some((sa, _)) = pr.segment(w, w) {
                    let c = to_pos(rect, sa);
                    painter.circle_filled(c, if sel { 4.0 } else { 3.0 }, col);
                    if sel {
                        painter.text(c + egui::vec2(6.0, -6.0), egui::Align2::LEFT_BOTTOM, i.to_string(), egui::FontId::proportional(11.0), col);
                    }
                }
            }
        }
        // A SpotLight3D's cone: four edges and the rim at its range.
        if let NodeKind::SpotLight { range, angle, .. } = kind {
            let g = app.scene.global(n);
            let col = if app.scene.is_selected(n) { theme::warning() } else { theme::warning().gamma_multiply(0.35) };
            let a = angle.clamp(1.0, 89.0).to_radians();
            let (r, d) = (range * a.sin(), range * a.cos());
            let apex = g.transform_point(Vec3::ZERO);
            let line = |p: Vec3, q: Vec3| {
                if let Some((sa, sb)) = pr.segment(p, q) {
                    painter.line_segment([to_pos(rect, sa), to_pos(rect, sb)], Stroke::new(1.0_f32, col));
                }
            };
            let rim = |t: f32| g.transform_point(Vec3::new(t.cos() * r, t.sin() * r, -d));
            for i in 0..4 {
                line(apex, rim(i as f32 * std::f32::consts::FRAC_PI_2));
            }
            for i in 0..32 {
                let t0 = i as f32 / 32.0 * std::f32::consts::TAU;
                let t1 = (i + 1) as f32 / 32.0 * std::f32::consts::TAU;
                line(rim(t0), rim(t1));
            }
        }
        // Direction a light shines / a camera looks.
        if matches!(kind, NodeKind::Camera { .. }) || matches!(kind, NodeKind::Light { range, .. } if range <= 0.0) {
            let g = app.scene.global(n);
            let a = g.transform_point(Vec3::ZERO);
            let b = g.transform_point(Vec3::new(0.0, 0.0, -1.5));
            if let Some((sa, sb)) = pr.segment(a, b) {
                painter.line_segment([to_pos(rect, sa), to_pos(rect, sb)], Stroke::new(1.5_f32, theme::warning()));
            }
        }
    }

    // Collision shapes and area boxes are always shown, like in Godot.
    for n in app.scene.subtree(app.scene.root) {
        if !app.scene.tree.get(n).is_some_and(|x| x.visible_in_tree()) {
            continue;
        }
        let (segs, col) = match app.scene.kind_of(n) {
            Some(NodeKind::CollisionShape { shape, flat: false, disabled }) => (shape_wire(&shape, false), if disabled { Color32::from_gray(120) } else { shape_color() }),
            Some(NodeKind::Area { half, .. }) => (shape_wire(&rail_scene::Shape::Box { half }, false), area_color()),
            // A Particles3D node's emission shape, when it is selected.
            Some(NodeKind::Particles3D { params }) if app.scene.is_selected(n) => (emission_wire(&params), particles_color()),
            // A NavigationRegion3D's box (it ignores the node's turn and scale).
            Some(NodeKind::NavRegion { nav }) => {
                let c = app.scene.global(n).transform_point(rail_math::Vec3::ZERO);
                let segs: Vec<_> = shape_wire(&rail_scene::Shape::Box { half: nav.size * 0.5 }, false).into_iter().map(|(a, b)| (a + c, b + c)).collect();
                for (a, b) in segs {
                    if let Some((sa, sb)) = pr.segment(a, b) {
                        painter.line_segment([to_pos(rect, sa), to_pos(rect, sb)], Stroke::new(1.0_f32, nav_color().gamma_multiply(0.6)));
                    }
                }
                continue;
            }
            _ => continue,
        };
        let g = app.scene.global(n);
        for (a, b) in segs {
            if let Some((sa, sb)) = pr.segment(g.transform_point(a), g.transform_point(b)) {
                painter.line_segment([to_pos(rect, sa), to_pos(rect, sb)], Stroke::new(1.5_f32, col));
            }
        }
    }

    // The selected NavigationRegion3D's walkable floor (as the game bakes it).
    if let Some(sel) = app.scene.selected {
        if matches!(app.scene.kind_of(sel), Some(NodeKind::NavRegion { .. })) {
            if let Some((_, outline)) = app.scene.nav_preview(sel) {
                for &(a, b) in outline {
                    if let Some((sa, sb)) = pr.segment(a, b) {
                        painter.line_segment([to_pos(rect, sa), to_pos(rect, sb)], Stroke::new(1.5_f32, nav_color()));
                    }
                }
            }
        }
    }

    // Joints: a line from body A through the joint to body B (or a cross
    // at the joint when it holds A to the world).
    for n in app.scene.subtree(app.scene.root) {
        let Some(NodeKind::Joint { other, flat: false, .. }) = app.scene.kind_of(n) else { continue };
        let at = app.scene.global(n).transform_point(Vec3::ZERO);
        let mut pts = Vec::new();
        if let Some(a) = app.scene.parent_of(n) {
            pts.push(app.scene.global(a).transform_point(Vec3::ZERO));
        }
        pts.push(at);
        if let Some(b) = app.scene.tree.get_node(n, other.as_str()).filter(|_| !other.as_str().is_empty()) {
            pts.push(app.scene.global(b).transform_point(Vec3::ZERO));
        } else {
            for d in [Vec3::X, Vec3::Y, Vec3::Z] {
                if let Some((sa, sb)) = pr.segment(at - d * 0.15, at + d * 0.15) {
                    painter.line_segment([to_pos(rect, sa), to_pos(rect, sb)], Stroke::new(2.0_f32, joint_color()));
                }
            }
        }
        for w in pts.windows(2) {
            if let Some((sa, sb)) = pr.segment(w[0], w[1]) {
                painter.line_segment([to_pos(rect, sa), to_pos(rect, sb)], Stroke::new(2.0_f32, joint_color()));
            }
        }
    }

    // Selection: orange box around shapes; a small axis cross for the rest.
    if let Some(sel) = app.scene.selected.filter(|s| app.scene.contains(*s) && *s != app.scene.root) {
        if let Some(corners) = node_box(&app.scene, sel) {
            for (i, j) in BOX_EDGES {
                if let Some((a, b)) = pr.segment(corners[i], corners[j]) {
                    painter.line_segment([to_pos(rect, a), to_pos(rect, b)], Stroke::new(2.0_f32, select_color()));
                }
            }
        }
        let g = app.scene.global(sel);
        let o = g.transform_point(Vec3::ZERO);
        for (axis, col) in [(Vec3::X, theme::axis(0)), (Vec3::Y, theme::axis(1)), (Vec3::Z, theme::axis(2))] {
            if let Some((a, b)) = pr.segment(o, g.transform_point(axis * 0.6)) {
                painter.line_segment([to_pos(rect, a), to_pos(rect, b)], Stroke::new(2.0_f32, col));
            }
        }
    }

    // ---- gizmo: hover, drag, draw
    let mode = match app.tool {
        Tool::Select | Tool::Move => GizmoMode::Move,
        Tool::Rotate => GizmoMode::Rotate,
        Tool::Scale => GizmoMode::Scale,
    };
    let selected = app.scene.selected.filter(|s| app.scene.contains(*s) && *s != app.scene.root);
    let local = |p: Pos2| (p.x - rect.min.x, p.y - rect.min.y);
    let snapping = app.snap != ui.input(|i| i.modifiers.command);
    let mut hover: Option<Handle> = None;
    // ---- Path3D points: drag one (Shift: up and down), Ctrl+click adds
    //      one, Ctrl+Shift+click on one removes it.
    let path_sel = selected.filter(|s| matches!(app.scene.kind_of(*s), Some(NodeKind::Path3D { .. })));
    let mut path_busy = false;
    if let Some(path) = path_sel {
        let cmd = ui.input(|i| i.modifiers.command);
        let point_hover = resp.hover_pos().and_then(|mp| app.scene.path_point_at(path, &pr, local(mp)));
        if let Some(i) = point_hover {
            path_busy = true;
            if let Some(w) = app.scene.path_points_world(path).get(i) {
                if let Some((sp, _)) = pr.segment(*w, *w) {
                    painter.circle_stroke(to_pos(rect, sp), 7.0, Stroke::new(2.0_f32, theme::accent()));
                }
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if resp.drag_started_by(egui::PointerButton::Primary) && !alt && !cmd {
            let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(rect.center());
            if let Some(i) = app.scene.path_point_at(path, &pr, local(origin)) {
                app.scene.label_next("Move Path Point");
                app.view3d.path_drag = Some((path, i, app.scene.fresh_key()));
            }
        }
        if let Some((p, i, key)) = app.view3d.path_drag {
            path_busy = true;
            if resp.dragged_by(egui::PointerButton::Primary) {
                if let (Some(mp), Some(from)) = (resp.interact_pointer_pos(), app.scene.path_points_world(p).get(i).copied()) {
                    let (u, v) = local(mp);
                    let (o, d) = app.view3d.cam.ray(u, v, rect.width(), rect.height());
                    if let Some(to) = rail_editor_model::path_edit::drag_point(o, d, from, shift, snapping) {
                        app.scene.move_path_point(p, i, to, key);
                    }
                }
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            } else {
                app.view3d.path_drag = None;
                app.scene.end_change();
            }
        }
        if resp.clicked() && cmd && !alt {
            if let Some(mp) = resp.interact_pointer_pos() {
                path_busy = true;
                let key = app.scene.fresh_key();
                if let Some(i) = point_hover.filter(|_| shift) {
                    app.scene.label_next("Remove Path Point");
                    app.scene.remove_path_point(path, i, key);
                } else {
                    // On the ground at the height of the path's last point.
                    let pts = app.scene.path_points_world(path);
                    let y = pts.last().map_or(app.scene.global(path).transform_point(Vec3::ZERO).y, |p| p.y);
                    let (u, v) = local(mp);
                    let (o, d) = app.view3d.cam.ray(u, v, rect.width(), rect.height());
                    if let Some(mut w) = rail_editor_model::path_edit::ray_plane(o, d, Vec3::new(0.0, y, 0.0), Vec3::Y) {
                        if snapping {
                            w = Vec3::new((w.x * 10.0).round() / 10.0, w.y, (w.z * 10.0).round() / 10.0);
                        }
                        app.scene.label_next("Add Path Point");
                        app.scene.add_path_point(path, w, key);
                    }
                }
                app.scene.end_change();
            }
        }
    }
    if let Some(sel) = selected.filter(|_| !path_busy) {
        if app.view3d.drag.is_none() {
            if let Some(mp) = resp.hover_pos() {
                hover = hit_handle(&app.scene, sel, mode, &app.view3d.cam, &pr, local(mp));
            }
        }
        if resp.drag_started_by(egui::PointerButton::Primary) && !alt {
            let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(rect.center());
            if let Some(h) = hit_handle(&app.scene, sel, mode, &app.view3d.cam, &pr, local(origin)).filter(|_| !ui.input(|i| i.modifiers.shift)) {
                let (u, v) = local(origin);
                let (o, d) = app.view3d.cam.ray(u, v, rect.width(), rect.height());
                app.view3d.drag = GizmoDrag::start(&mut app.scene, sel, mode, h, &app.view3d.cam, o, d);
            }
        }
    }
    // ---- box selection: a left drag that did not grab the gizmo
    if resp.drag_started_by(egui::PointerButton::Primary) && !alt && app.view3d.drag.is_none() && app.view3d.path_drag.is_none() && !path_busy {
        app.view3d.box_from = ui.input(|i| i.pointer.press_origin());
    }
    if let Some(from) = app.view3d.box_from {
        let now = resp.interact_pointer_pos().or(resp.hover_pos()).unwrap_or(from);
        if resp.dragged_by(egui::PointerButton::Primary) {
            let r = Rect::from_two_pos(from, now);
            painter.rect_filled(r, 0.0, select_color().gamma_multiply(0.12));
            painter.rect_stroke(r, 0.0, Stroke::new(1.0_f32, select_color()), egui::StrokeKind::Middle);
        } else {
            let add = ui.input(|i| i.modifiers.shift || i.modifiers.command);
            let found: Vec<NodeId> = rail_editor_model::viewport::nodes_in_box(&app.scene, &pr, local(from), local(now)).into_iter().filter(|n| !app.locked.contains(n)).collect();
            if from.distance(now) > 4.0 {
                app.scene.select_set(&found, add);
            }
            app.view3d.box_from = None;
        }
    }
    if let Some(drag) = app.view3d.drag {
        if resp.dragged_by(egui::PointerButton::Primary) {
            if let Some(mp) = resp.interact_pointer_pos() {
                let (u, v) = local(mp);
                let (o, d) = app.view3d.cam.ray(u, v, rect.width(), rect.height());
                drag.update(&mut app.scene, o, d, snapping);
                hover = Some(drag.handle);
            }
        } else {
            app.view3d.drag = None;
            app.scene.end_change();
        }
    }
    if let Some(sel) = selected {
        draw_gizmo(&painter, rect, &pr, app, sel, mode, hover);
        if let Some(drag) = app.view3d.drag {
            let t = app.scene.local(sel);
            let label = match drag.mode {
                GizmoMode::Move => format!("Position  {:.2}, {:.2}, {:.2} m", t.pos.x, t.pos.y, t.pos.z),
                GizmoMode::Rotate => {
                    let d = rail_editor_model::euler::to_degrees(rail_editor_model::euler::to_euler(t.rot));
                    format!("Rotation  {:.0}°, {:.0}°, {:.0}°", d.x, d.y, d.z)
                }
                GizmoMode::Scale => format!("Scale  {:.2}, {:.2}, {:.2}", t.scale.x, t.scale.y, t.scale.z),
            };
            let label = if snapping { format!("{label}   (snapping)") } else { label };
            if let Some(mp) = resp.interact_pointer_pos() {
                let pos = mp + egui::vec2(16.0, 16.0);
                let galley = painter.layout_no_wrap(label, egui::FontId::proportional(13.0), Color32::WHITE);
                let bg = Rect::from_min_size(pos, galley.size()).expand(4.0);
                painter.rect_filled(bg, 3.0, theme::overlay_bg());
                painter.galley(pos, galley, Color32::WHITE);
            }
        }
    }
    if hover.is_some() {
        ui.ctx().set_cursor_icon(if app.view3d.drag.is_some() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
    }

    // ---- selection by click
    if resp.clicked() && hover.is_none() && !alt && !path_busy {
        if let Some(pos) = resp.interact_pointer_pos() {
            let marker = markers.iter().filter(|(_, p)| p.distance(pos) <= 14.0).min_by(|a, b| a.1.distance(pos).total_cmp(&b.1.distance(pos))).map(|m| m.0);
            let hit = marker.or_else(|| {
                let (o, d) = app.view3d.cam.ray(pos.x - rect.min.x, pos.y - rect.min.y, rect.width(), rect.height());
                pick(&app.scene, o, d).map(|h| h.0)
            });
            // A node of an instanced scene selects the instance.
            let hit = hit.map(|h| app.scene.pick_target(h)).filter(|h| !app.locked.contains(h));
            if ui.input(|i| i.modifiers.command) {
                if let Some(h) = hit {
                    app.scene.toggle_select(h);
                }
            } else {
                app.scene.select_only(hit);
            }
        }
    }
    if resp.double_clicked() {
        if let Some(sel) = app.scene.selected {
            let scene = &app.scene;
            app.view3d.focus(scene, sel);
        }
    }

    // ---- camera preview (selected Camera3D), bottom-right corner
    if let Some(sel) = app.scene.selected.filter(|s| app.scene.contains(*s)) {
        draw_camera_preview(app, ui, &painter, rect, sel);
    }

    // ---- model and scene files dropped from the FileSystem panel: on the ground under the mouse
    if let Some(path) = resp.dnd_hover_payload::<String>() {
        let (text, col) = if crate::scene_dock::is_model_file(&path) {
            ("Drop to add the model here", theme::accent())
        } else if crate::scene_dock::is_scene_file(&path) {
            ("Drop to add an instance of the scene here", theme::accent())
        } else {
            ("Only 3D models (.glb, .gltf, .obj) and scenes (.rscn) can be dropped here", theme::text_dim())
        };
        painter.rect_stroke(rect.shrink(1.0), 2.0, Stroke::new(2.0_f32, col), egui::StrokeKind::Inside);
        painter.text(rect.center_top() + egui::vec2(0.0, 24.0), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(14.0), col);
    }
    if let Some(path) = resp.dnd_release_payload::<String>() {
        let (model, scene) = (crate::scene_dock::is_model_file(&path), crate::scene_dock::is_scene_file(&path));
        if model || scene {
            let pos = ui.input(|i| i.pointer.hover_pos()).unwrap_or(rect.center());
            let world = app.view3d.cam.drop_point(pos.x - rect.min.x, pos.y - rect.min.y, rect.width(), rect.height());
            let parent = app.scene.root;
            let local = app.scene.to_local(parent, world);
            if model {
                app.add_model_file(&path, parent, local);
            } else {
                app.add_scene_instance(&path, parent, local);
            }
        }
    }

    // ---- help text
    let help = if app.view3d.flying {
        "Flying  ·  WASD: move  ·  Q / E: down / up  ·  Shift: faster  ·  Wheel: speed"
    } else {
        "Click: select  ·  Hold right: fly (WASD, Q/E)  ·  Middle-drag: pan  ·  Wheel: zoom  ·  Alt+drag: orbit  ·  F: focus  ·  Ctrl: snap"
    };
    painter.text(rect.left_bottom() + egui::vec2(8.0, -8.0), egui::Align2::LEFT_BOTTOM, help, egui::FontId::proportional(12.0), Color32::from_rgba_unmultiplied(230, 230, 235, 150));
    if app.view3d.speed_note > 0.0 {
        let text = format!("Fly speed  {:.1} m/s", app.view3d.fly_speed);
        let galley = painter.layout_no_wrap(text, egui::FontId::proportional(14.0), Color32::WHITE);
        let pos = rect.center_top() + egui::vec2(-galley.size().x * 0.5, 40.0);
        painter.rect_filled(Rect::from_min_size(pos, galley.size()).expand(5.0), 4.0, theme::overlay_bg());
        painter.galley(pos, galley, Color32::WHITE);
    }
    if app.scene.node_count() <= 1 {
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, "Empty scene. Click ➕ in the Scene panel (or press Ctrl+A) to add a node.", egui::FontId::proportional(15.0), theme::text_dim());
    }
}

/// What the selected camera sees, in a 16:9 box in the viewport's corner.
fn draw_camera_preview(app: &mut EditorApp, ui: &egui::Ui, painter: &egui::Painter, rect: Rect, cam_node: NodeId) {
    let w = (rect.width() * 0.28).clamp(160.0, 420.0);
    let h = w * 9.0 / 16.0;
    if rect.width() < w + 40.0 || rect.height() < h + 60.0 {
        return;
    }
    let ppp = ui.ctx().pixels_per_point();
    let px = [((w * ppp).round() as usize).max(4), ((h * ppp).round() as usize).max(4)];
    let Some((view, proj)) = camera_preview(&app.scene, cam_node, px[0] as f32 / px[1] as f32) else { return };
    let bg = theme::tokens().viewport_bg.to_u32();
    let key = (app.scene.revision, app.scene.particle_tick, cam_node, px, bg);
    let p = &mut app.view3d.preview;
    if p.shown != Some(key) || p.texture.is_none() {
        p.view.background = bg;
        p.view.render(&app.scene, &view, &proj, px[0], px[1]);
        p.rgba.clear();
        p.rgba.reserve(p.view.pixels.len() * 4);
        for c in &p.view.pixels {
            p.rgba.extend_from_slice(&[(c >> 16) as u8, (c >> 8) as u8, *c as u8, 255]);
        }
        let image = egui::ColorImage::from_rgba_unmultiplied([p.view.width, p.view.height], &p.rgba);
        match &mut p.texture {
            Some(t) => t.set(image, egui::TextureOptions::LINEAR),
            None => p.texture = Some(ui.ctx().load_texture("camera_preview", image, egui::TextureOptions::LINEAR)),
        }
        p.shown = Some(key);
    }
    let r = Rect::from_min_size(rect.right_bottom() - egui::vec2(w + 12.0, h + 30.0), egui::vec2(w, h));
    painter.rect_filled(r.expand(3.0), 3.0, theme::overlay_bg());
    if let Some(t) = &p.texture {
        painter.image(t.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
    }
    painter.rect_stroke(r, 0.0, Stroke::new(1.0_f32, select_color()), egui::StrokeKind::Outside);
    let label = format!("{}  {} preview", icons::CAMERA, app.scene.name_of(cam_node));
    painter.text(r.left_top() + egui::vec2(6.0, 4.0), egui::Align2::LEFT_TOP, label, egui::FontId::proportional(12.0), Color32::WHITE);
}

/// Wireframe color of collision shapes (Godot's light blue).
pub fn shape_color() -> Color32 {
    Color32::from_rgb(90, 190, 255)
}

/// Color of joint lines.
pub fn joint_color() -> Color32 {
    Color32::from_rgb(240, 170, 60)
}

/// Wireframe color of areas.
pub fn area_color() -> Color32 {
    Color32::from_rgb(110, 220, 150)
}

/// Color of navigation (regions and their walkable floor).
pub fn nav_color() -> Color32 {
    Color32::from_rgb(80, 230, 120)
}

/// Color of a selected Particles3D node's emission shape.
pub fn particles_color() -> Color32 {
    Color32::from_rgb(255, 190, 90)
}

fn draw_grid(painter: &egui::Painter, rect: Rect, pr: &Projector, cam: &OrbitCamera) {
    // Grid spacing grows when zoomed out so lines never get too dense.
    let step = if cam.distance > 60.0 { 10.0 } else if cam.distance > 25.0 { 2.0 } else { 1.0 };
    let half = 20.0 * step;
    let cx = (cam.target.x / step).round() * step;
    let cz = (cam.target.z / step).round() * step;
    let minor = Stroke::new(1.0_f32, theme::grid(false));
    let major = Stroke::new(1.0_f32, theme::grid(true));
    let mut i = -half;
    while i <= half {
        let (x, z) = (cx + i, cz + i);
        let stroke_x = if (x / (step * 5.0)).fract().abs() < 1e-4 { major } else { minor };
        let stroke_z = if (z / (step * 5.0)).fract().abs() < 1e-4 { major } else { minor };
        if x.abs() > 1e-4 {
            if let Some((a, b)) = pr.segment(Vec3::new(x, 0.0, cz - half), Vec3::new(x, 0.0, cz + half)) {
                painter.line_segment([to_pos(rect, a), to_pos(rect, b)], stroke_x);
            }
        }
        if z.abs() > 1e-4 {
            if let Some((a, b)) = pr.segment(Vec3::new(cx - half, 0.0, z), Vec3::new(cx + half, 0.0, z)) {
                painter.line_segment([to_pos(rect, a), to_pos(rect, b)], stroke_z);
            }
        }
        i += step;
    }
    // The X axis (red) and Z axis (blue) through the origin.
    let far = half + cx.abs().max(cz.abs());
    if let Some((a, b)) = pr.segment(Vec3::new(-far, 0.0, 0.0), Vec3::new(far, 0.0, 0.0)) {
        painter.line_segment([to_pos(rect, a), to_pos(rect, b)], Stroke::new(1.5_f32, theme::axis(0)));
    }
    if let Some((a, b)) = pr.segment(Vec3::new(0.0, 0.0, -far), Vec3::new(0.0, 0.0, far)) {
        painter.line_segment([to_pos(rect, a), to_pos(rect, b)], Stroke::new(1.5_f32, theme::axis(2)));
    }
}

fn axis_colors() -> [Color32; 3] {
    [theme::axis(0), theme::axis(1), theme::axis(2)]
}
fn hot() -> Color32 {
    theme::select()
}

fn draw_gizmo(painter: &egui::Painter, rect: Rect, pr: &Projector, app: &EditorApp, sel: NodeId, mode: GizmoMode, hover: Option<Handle>) {
    let origin = app.scene.global(sel).transform_point(Vec3::ZERO);
    let size = gizmo_size(&app.view3d.cam, origin, pr.h);
    let axes = gizmo_axes(&app.scene, sel, mode);
    let Some(o) = pr.point(origin) else { return };
    let o = to_pos(rect, o);
    match mode {
        GizmoMode::Move | GizmoMode::Scale => {
            for (i, a) in axes.iter().enumerate() {
                let col = if hover == Some(Handle::Axis(i)) { hot() } else { axis_colors()[i] };
                let Some((s, e)) = pr.segment(origin + *a * (size * 0.15), origin + *a * size) else { continue };
                let (s, e) = (to_pos(rect, s), to_pos(rect, e));
                painter.line_segment([s, e], Stroke::new(3.0_f32, col));
                if mode == GizmoMode::Move {
                    // Arrow head.
                    let dir = (e - s).normalized();
                    let side = egui::vec2(-dir.y, dir.x);
                    let tip = e + dir * 12.0;
                    painter.add(egui::Shape::convex_polygon(vec![tip, e + side * 6.0, e - side * 6.0], col, Stroke::NONE));
                } else {
                    painter.rect_filled(Rect::from_center_size(e, egui::vec2(10.0, 10.0)), 1.0, col);
                }
            }
            let col = if hover == Some(Handle::Center) { hot() } else { Color32::from_gray(235) };
            painter.circle_stroke(o, 7.0, Stroke::new(2.0_f32, col));
        }
        GizmoMode::Rotate => {
            for (i, a) in axes.iter().enumerate() {
                let col = if hover == Some(Handle::Ring(i)) { hot() } else { axis_colors()[i] };
                let pts = ring_points(origin, *a, size * 0.9, 64);
                for w in pts.windows(2) {
                    if let Some((s, e)) = pr.segment(w[0], w[1]) {
                        painter.line_segment([to_pos(rect, s), to_pos(rect, e)], Stroke::new(2.5_f32, col));
                    }
                }
            }
            painter.circle_filled(o, 3.0, Color32::from_gray(235));
        }
    }
}

#[cfg(all(test, feature = "gpu"))]
mod gpu_view_tests {
    use rail_editor_model::nodes::{NewNode, Primitive};
    use rail_editor_model::scene::{EditScene, SceneTemplate};
    use rail_editor_model::viewport::{OrbitCamera, SceneView};

    /// The 3D view drawn on the GPU looks like the software one (classic
    /// look) and like the game's (modern look). Skipped without a GPU.
    #[test]
    fn the_gpu_view_draws_the_scene() {
        let Ok((g, _)) = rail_render_wgpu::start(320, 240) else {
            eprintln!("no GPU: skipped");
            return;
        };
        let mut s = EditScene::new_lit(SceneTemplate::ThreeD, std::env::temp_dir());
        let root = s.root;
        s.add_node(root, NewNode::MeshInstance3D(Primitive::Box)).unwrap();
        // The classic look first: both renderers draw the same.
        let env = s.subtree(root).into_iter().find(|n| matches!(s.kind_of(*n), Some(rail_scene::NodeKind::WorldEnvironment { .. }))).unwrap();
        if let Some(rail_scene::NodeKind::WorldEnvironment { sky, energy, .. }) = s.kind_of(env) {
            s.set_kind(env, rail_scene::NodeKind::WorldEnvironment { sky, energy, look: rail_render::Look::CLASSIC }, 1);
        }
        let cam = OrbitCamera::default();
        let (w, h) = (320usize, 240usize);
        let mut soft = SceneView::new();
        soft.render(&s, &cam.view(), &cam.proj(w as f32 / h as f32), w, h);
        let mut gpu = SceneView::new();
        gpu.gpu = Some(g);
        gpu.render(&s, &cam.view(), &cam.proj(w as f32 / h as f32), w, h);
        assert!(gpu.gpu.is_some(), "the GPU drew it");
        let diff: f64 = soft.pixels.iter().zip(&gpu.pixels).map(|(a, b)| [0, 8, 16].iter().map(|sh| ((a >> sh) & 0xff).abs_diff((b >> sh) & 0xff) as f64).sum::<f64>() / 3.0).sum::<f64>() / (w * h) as f64;
        assert!(diff < 8.0, "mean difference {diff:.2}");
    }
}
