//! The 2D workspace: a pixel canvas like Godot's. The blue frame is the game
//! window (1280×720); x grows right, y grows down.
//!
//! Mouse: left-click selects, drag a selected node to move it (Snap or Ctrl
//! snaps to an 8-pixel grid), right- or middle-drag pans, the wheel zooms.
//!
//! UI controls are drawn into the game frame as the game draws them (same
//! layout, themes and fonts), on top of the 2D nodes. Drag a control to
//! move it, drag the handles of the selected one to resize it; the green
//! marks are its anchors. Controls inside a container are placed by it.

use crate::app::EditorApp;
use crate::{icons, theme};
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use rail_editor_model::ui_view::{self, UiPreview};
use rail_math::Vec3;
use rail_scene::{NodeId, NodeKind, UiRect, Widget};

pub const GAME_SIZE: Vec2 = Vec2::new(1280.0, 720.0);
const SNAP: f32 = 8.0;

pub struct View2D {
    /// Screen position of the world origin, relative to the view's top-left.
    pub offset: Vec2,
    /// Screen pixels per world pixel.
    pub zoom: f32,
    initialized: bool,
    /// Node being dragged: (node, world position at grab, mouse world position at grab).
    drag: Option<(NodeId, Vec2, Vec2)>,
    /// The scene's UI, drawn, and its texture.
    pub ui: UiPreview,
    ui_tex: Option<egui::TextureHandle>,
    /// Control being dragged: (node, edges, rect at grab, mouse world position at grab).
    ui_drag: Option<(NodeId, u8, UiRect, Vec2)>,
    /// Sprite2D images uploaded to egui: (texture, version, size, egui texture).
    sprite_tex: Vec<(u32, u32, (u32, u32), egui::TextureHandle)>,
    /// Play AnimatedSprite2D animations in the view (Inspector toggle).
    pub anim_preview: bool,
    /// Painting the selected TileMap2D (Inspector): on, the tile (None =
    /// eraser), fill instead of brush.
    pub tile_paint: bool,
    pub tile_brush: Option<u16>,
    pub tile_fill: bool,
    tile_last: Option<(i32, i32)>,
    tile_key: u64,
    /// CPUParticles2D preview, reused each frame.
    particle_sprites: rail_render::SpriteList,
    /// Box selection: where the drag started (screen).
    box_from: Option<Pos2>,
    /// Other selected nodes moved with the dragged one: (node, start).
    drag_others: Vec<(NodeId, Vec2)>,
}

impl Default for View2D {
    fn default() -> Self {
        View2D { offset: Vec2::ZERO, zoom: 0.5, initialized: false, drag: None, ui: UiPreview::default(), ui_tex: None, ui_drag: None, sprite_tex: Vec::new(), anim_preview: false, tile_paint: false, tile_brush: Some(0), tile_fill: false, tile_last: None, tile_key: 0, particle_sprites: rail_render::SpriteList::with_capacity(8192), box_from: None, drag_others: Vec::new() }
    }
}

/// Controls you can't see (plain Control and containers): picked only when
/// nothing else is under the mouse.
fn invisible(app: &EditorApp, n: NodeId) -> bool {
    matches!(app.scene.kind_of(n), Some(NodeKind::Control { widget, .. }) if matches!(widget, Widget::Control | Widget::Center | Widget::Margin { .. }) || widget.is_container())
}

/// A control the view can move and resize.
fn movable(app: &EditorApp, n: NodeId) -> bool {
    !app.locked.contains(&n) && app.scene.ui_rect_of(n).is_some() && !app.scene.placed_by_container(n)
}

/// The eight resize handles of a box (design px) with the edges each moves.
fn handles(b: &rail_ui::scene_ui::UiBox) -> [(Vec2, u8); 8] {
    use ui_view::{BOTTOM, LEFT, RIGHT, TOP};
    let (x0, y0, x1, y1) = (b.x, b.y, b.x + b.w, b.y + b.h);
    let (xm, ym) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
    [
        (Vec2::new(x0, y0), LEFT | TOP),
        (Vec2::new(xm, y0), TOP),
        (Vec2::new(x1, y0), RIGHT | TOP),
        (Vec2::new(x1, ym), RIGHT),
        (Vec2::new(x1, y1), RIGHT | BOTTOM),
        (Vec2::new(xm, y1), BOTTOM),
        (Vec2::new(x0, y1), LEFT | BOTTOM),
        (Vec2::new(x0, ym), LEFT),
    ]
}

fn edge_cursor(edges: u8) -> egui::CursorIcon {
    use ui_view::{BOTTOM, LEFT, RIGHT, TOP};
    match edges {
        e if e == LEFT | TOP || e == RIGHT | BOTTOM => egui::CursorIcon::ResizeNwSe,
        e if e == RIGHT | TOP || e == LEFT | BOTTOM => egui::CursorIcon::ResizeNeSw,
        LEFT | RIGHT => egui::CursorIcon::ResizeHorizontal,
        _ => egui::CursorIcon::ResizeVertical,
    }
}

fn rm(v: rail_math::Vec2) -> Vec2 {
    Vec2::new(v.x, v.y)
}

impl View2D {
    fn to_screen(&self, rect: Rect, w: Vec2) -> Pos2 {
        rect.min + self.offset + w * self.zoom
    }
    fn to_world(&self, rect: Rect, s: Pos2) -> Vec2 {
        (s - rect.min - self.offset) / self.zoom
    }
    /// Fit the game area in the view.
    pub fn frame_all(&mut self, size: Vec2) {
        self.zoom = ((size.x - 40.0) / GAME_SIZE.x).min((size.y - 40.0) / GAME_SIZE.y).clamp(0.05, 8.0);
        self.offset = (size - GAME_SIZE * self.zoom) * 0.5;
    }
}

/// The egui texture of a Sprite2D's image, uploaded once per version.
pub(crate) fn sprite_texture(v: &mut View2D, ctx: &egui::Context, store: &rail_render::TextureStore, texture: u32) -> Option<egui::TextureId> {
    let h = rail_render::TextureHandle(texture);
    let img = store.get(h).filter(|_| texture != u32::MAX)?;
    let (ver, size) = (store.version(h), (img.w, img.h));
    if let Some(e) = v.sprite_tex.iter().find(|e| e.0 == texture && e.1 == ver && e.2 == size) {
        return Some(e.3.id());
    }
    let rgba: Vec<u8> = img.px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]).collect();
    let ci = egui::ColorImage::from_rgba_unmultiplied([img.w as usize, img.h as usize], &rgba);
    let opts = if store.sampler(h).linear { egui::TextureOptions::LINEAR } else { egui::TextureOptions::NEAREST };
    let t = ctx.load_texture(format!("sprite_{texture}"), ci, opts);
    let id = t.id();
    v.sprite_tex.retain(|e| e.0 != texture);
    v.sprite_tex.push((texture, ver, size, t));
    Some(id)
}

/// The cells on a straight line between two cells (both included).
fn cell_line(a: (i32, i32), b: (i32, i32)) -> Vec<(i32, i32)> {
    let (dx, dy) = ((b.0 - a.0).abs(), -(b.1 - a.1).abs());
    let (sx, sy) = (if a.0 < b.0 { 1 } else { -1 }, if a.1 < b.1 { 1 } else { -1 });
    let (mut x, mut y, mut err) = (a.0, a.1, dx + dy);
    let mut out = Vec::new();
    loop {
        out.push((x, y));
        if (x, y) == b || out.len() > 4096 {
            return out;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
}

/// A 2D node's four corners (world pixels), or None for nodes without a box.
fn corners(app: &EditorApp, n: NodeId) -> Option<[Vec2; 4]> {
    let size = app.scene.sprite_extent(n)?;
    let g = app.scene.global(n);
    let (hx, hy) = (size.x * 0.5, size.y * 0.5);
    let c = |x: f32, y: f32| {
        let p = g.transform_point(Vec3::new(x, y, 0.0));
        Vec2::new(p.x, p.y)
    };
    Some([c(-hx, -hy), c(hx, -hy), c(hx, hy), c(-hx, hy)])
}

fn inside(p: Vec2, q: &[Vec2; 4]) -> bool {
    let mut sign = 0.0f32;
    for i in 0..4 {
        let (a, b) = (q[i], q[(i + 1) % 4]);
        let cross = (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
        if cross != 0.0 {
            if sign != 0.0 && cross.signum() != sign {
                return false;
            }
            sign = cross.signum();
        }
    }
    true
}

pub fn view2d(app: &mut EditorApp, ui: &mut egui::Ui) {
    let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    if !app.view2d.initialized {
        app.view2d.frame_all(rect.size());
        app.view2d.initialized = true;
    }
    // ---- pan & zoom
    if resp.dragged_by(egui::PointerButton::Middle) || resp.dragged_by(egui::PointerButton::Secondary) {
        app.view2d.offset += resp.drag_delta();
    }
    if resp.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll != 0.0 {
            if let Some(mp) = resp.hover_pos() {
                let before = app.view2d.to_world(rect, mp);
                app.view2d.zoom = (app.view2d.zoom * 1.0015f32.powf(scroll)).clamp(0.05, 16.0);
                app.view2d.offset = mp - rect.min - before * app.view2d.zoom;
            }
        }
    }

    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, theme::viewport_bg());

    // ---- grid (every 32 px, stronger every 128 px) when not too dense
    let v = &app.view2d;
    for (step, alpha) in [(32.0f32, 16u8), (128.0, 34)] {
        if step * v.zoom < 8.0 {
            continue;
        }
        let lo = v.to_world(rect, rect.min);
        let hi = v.to_world(rect, rect.max);
        let mut x = (lo.x / step).floor() * step;
        while x <= hi.x {
            let a = v.to_screen(rect, Vec2::new(x, lo.y));
            painter.line_segment([Pos2::new(a.x, rect.min.y), Pos2::new(a.x, rect.max.y)], Stroke::new(1.0_f32, theme::ca(theme::tokens().grid_line, alpha)));
            x += step;
        }
        let mut y = (lo.y / step).floor() * step;
        while y <= hi.y {
            let a = v.to_screen(rect, Vec2::new(lo.x, y));
            painter.line_segment([Pos2::new(rect.min.x, a.y), Pos2::new(rect.max.x, a.y)], Stroke::new(1.0_f32, theme::ca(theme::tokens().grid_line, alpha)));
            y += step;
        }
    }
    // Axes through the origin and the game window frame.
    let o = v.to_screen(rect, Vec2::ZERO);
    painter.line_segment([Pos2::new(rect.min.x, o.y), Pos2::new(rect.max.x, o.y)], Stroke::new(1.0_f32, theme::axis(0)));
    painter.line_segment([Pos2::new(o.x, rect.min.y), Pos2::new(o.x, rect.max.y)], Stroke::new(1.0_f32, theme::axis(1)));
    let game = Rect::from_min_max(o, v.to_screen(rect, GAME_SIZE));
    painter.rect_stroke(game, 0.0, Stroke::new(1.5_f32, theme::game_frame()), egui::StrokeKind::Outside);
    painter.text(game.left_top() + egui::vec2(4.0, -4.0), egui::Align2::LEFT_BOTTOM, "Game window (1280 × 720)", egui::FontId::proportional(12.0), theme::game_frame());
    // Camera2D nodes: the view each shows (purple), and the selected one's
    // limits (dashed) when it has any.
    let cam_col = Color32::from_rgb(190, 120, 255);
    for (id, node) in app.scene.tree.iter() {
        let NodeKind::Camera2D { cam } = node.kind else { continue };
        if !node.visible_in_tree() {
            continue;
        }
        let p = node.global().transform_point(Vec3::ZERO);
        let c = cam.clamp(rail_math::Vec2::new(p.x, p.y) + cam.offset);
        let h = cam.half_view();
        let r = Rect::from_two_pos(app.view2d.to_screen(rect, Vec2::new(c.x - h.x, c.y - h.y)), app.view2d.to_screen(rect, Vec2::new(c.x + h.x, c.y + h.y)));
        let selected = app.scene.selected == Some(id);
        painter.rect_stroke(r, 0.0, Stroke::new(if selected { 2.0_f32 } else { 1.0_f32 }, cam_col), egui::StrokeKind::Middle);
        painter.text(r.left_top() + egui::vec2(4.0, 3.0), egui::Align2::LEFT_TOP, app.scene.name_of(id), egui::FontId::proportional(11.0), cam_col);
        if selected && cam.limits != rail_scene::Cam2D::DEFAULT.limits {
            let l = cam.limits;
            let clampv = |v: f32| v.clamp(-1.0e5, 1.0e5);
            let a = app.view2d.to_screen(rect, Vec2::new(clampv(l[0]), clampv(l[1])));
            let b = app.view2d.to_screen(rect, Vec2::new(clampv(l[2]), clampv(l[3])));
            let lr = Rect::from_two_pos(a, b);
            let pts = [lr.left_top(), lr.right_top(), lr.right_bottom(), lr.left_bottom(), lr.left_top()];
            painter.add(egui::Shape::dashed_line(&pts, Stroke::new(1.0_f32, Color32::from_rgb(255, 170, 60)), 8.0, 5.0));
        }
    }

    // ---- nodes
    let mut nodes = app.scene.subtree(app.scene.root);
    // Sprites first, back to front by z (as the game draws them), then the
    // outlines of shapes and areas over them.
    nodes.sort_by_key(|&n| match app.scene.kind_of(n) {
        Some(NodeKind::Sprite2D { .. } | NodeKind::AnimatedSprite2D { .. }) => (0, app.scene.global(n).transform_point(Vec3::ZERO).z.clamp(-32768.0, 32767.0) as i32),
        _ => (1, 0),
    });
    let mut boxes: Vec<(NodeId, [Vec2; 4])> = Vec::new();
    for &n in &nodes {
        let Some(node) = app.scene.tree.get(n) else { continue };
        if !node.visible_in_tree() {
            continue;
        }
        if let (Some(q), Some((texture, _, color, mut sheet))) = (corners(app, n), node.kind.sprite()) {
            if app.view2d.anim_preview && matches!(node.kind, NodeKind::AnimatedSprite2D { .. }) {
                let t = ui.input(|i| i.time) as f32;
                if let Some(f) = app.scene.sprite_preview_frame(n, t) {
                    sheet.frame = f.min(sheet.frames() - 1);
                }
                ui.ctx().request_repaint();
            }
            let pts: Vec<Pos2> = q.iter().map(|w| app.view2d.to_screen(rect, *w)).collect();
            let c = |x: f32| (x.clamp(0.0, 1.0) * 255.0) as u8;
            let tint = Color32::from_rgba_unmultiplied(c(color.x), c(color.y), c(color.z), c(sheet.opacity));
            let store = app.scene.lib.texture_store();
            match (sprite_texture(&mut app.view2d, ui.ctx(), store, texture), store.get(rail_render::TextureHandle(texture))) {
                (Some(tex), Some(img)) => {
                    // The frame's texels, mirrored by the flips; corners go
                    // top-left, top-right, bottom-right, bottom-left.
                    let r = sheet.frame_rect(img.w, img.h);
                    let (iw, ih) = (img.w as f32, img.h as f32);
                    let (mut u0, mut v0, mut u1, mut v1) = (r[0] as f32 / iw, r[1] as f32 / ih, (r[0] + r[2]) as f32 / iw, (r[1] + r[3]) as f32 / ih);
                    if sheet.flip_h {
                        std::mem::swap(&mut u0, &mut u1);
                    }
                    if sheet.flip_v {
                        std::mem::swap(&mut v0, &mut v1);
                    }
                    let uv = [Pos2::new(u0, v0), Pos2::new(u1, v0), Pos2::new(u1, v1), Pos2::new(u0, v1)];
                    let mut mesh = egui::Mesh::with_texture(tex);
                    for i in 0..4 {
                        mesh.vertices.push(egui::epaint::Vertex { pos: pts[i], uv: uv[i], color: tint });
                    }
                    mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
                    painter.add(egui::Shape::mesh(mesh));
                }
                _ => {
                    painter.add(egui::Shape::convex_polygon(pts, tint, Stroke::NONE));
                }
            }
            boxes.push((n, q));
        } else if let NodeKind::TileMap2D { texture, tile_size, cells, .. } = node.kind {
            let g = app.scene.global(n);
            let store = app.scene.lib.texture_store();
            let img = store.get(rail_render::TextureHandle(texture)).filter(|_| texture != u32::MAX).map(|i| (i.w, i.h));
            let tex = sprite_texture(&mut app.view2d, ui.ctx(), app.scene.lib.texture_store(), texture);
            let lo_w = app.view2d.to_world(rect, rect.min);
            let hi_w = app.view2d.to_world(rect, rect.max);
            if let (Some(c), Some((iw, ih)), Some(tex)) = (app.scene.lib.tile_cells(cells).cloned(), img, tex) {
                let (cols, rows) = rail_scene::tilemap::atlas_grid(iw, ih, tile_size);
                let mut mesh = egui::Mesh::with_texture(tex);
                for (x, y, t) in c.cells() {
                    if cols == 0 || t as u32 >= cols * rows {
                        continue;
                    }
                    let (a, b) = rail_scene::tilemap::cell_rect(&g, tile_size, x, y);
                    if b.x < lo_w.x || b.y < lo_w.y || a.x > hi_w.x || a.y > hi_w.y {
                        continue;
                    }
                    let r = Rect::from_min_max(app.view2d.to_screen(rect, Vec2::new(a.x, a.y)), app.view2d.to_screen(rect, Vec2::new(b.x, b.y)));
                    let ts = tile_size as f32;
                    let (u0, v0) = ((t as u32 % cols) as f32 * ts / iw as f32, (t as u32 / cols) as f32 * ts / ih as f32);
                    let uv = Rect::from_min_max(Pos2::new(u0, v0), Pos2::new(u0 + ts / iw as f32, v0 + ts / ih as f32));
                    mesh.add_rect_with_uv(r, uv, Color32::WHITE);
                    if mesh.vertices.len() > 60_000 {
                        painter.add(egui::Shape::mesh(std::mem::replace(&mut mesh, egui::Mesh::with_texture(tex))));
                    }
                }
                painter.add(egui::Shape::mesh(mesh));
                if c.count() > 0 && app.scene.selected == Some(n) {
                    let (a, _) = rail_scene::tilemap::cell_rect(&g, tile_size, c.origin.0, c.origin.1);
                    let (_, b) = rail_scene::tilemap::cell_rect(&g, tile_size, c.origin.0 + c.w as i32 - 1, c.origin.1 + c.h as i32 - 1);
                    painter.rect_stroke(Rect::from_min_max(app.view2d.to_screen(rect, Vec2::new(a.x, a.y)), app.view2d.to_screen(rect, Vec2::new(b.x, b.y))), 0.0, Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 60)), egui::StrokeKind::Middle);
                }
            }
            // Select it by its painted area (or a tile around its origin).
            let c = app.scene.lib.tile_cells(cells).filter(|c| c.count() > 0).map(|c| (c.origin, c.w as i32, c.h as i32)).unwrap_or(((0, 0), 1, 1));
            let (a, _) = rail_scene::tilemap::cell_rect(&g, tile_size, c.0 .0, c.0 .1);
            let (_, b) = rail_scene::tilemap::cell_rect(&g, tile_size, c.0 .0 + c.1 - 1, c.0 .1 + c.2 - 1);
            let (a, b) = (Vec2::new(a.x, a.y), Vec2::new(b.x, b.y));
            boxes.push((n, [a, Vec2::new(b.x, a.y), b, Vec2::new(a.x, b.y)]));
        } else if let Some((shape, col)) = match node.kind {
            NodeKind::CollisionShape { shape, flat: true, disabled } => Some((shape, if disabled { Color32::from_gray(120) } else { crate::view3d::shape_color() })),
            NodeKind::Area2D { half, .. } => Some((rail_scene::Shape::Box { half: Vec3::new(half.x, half.y, 0.0) }, crate::view3d::area_color())),
            _ => None,
        } {
            // Collision shapes and areas: outline, and a box to select them by.
            let g = app.scene.global(n);
            let w = |p: Vec3| {
                let q = g.transform_point(p);
                Vec2::new(q.x, q.y)
            };
            for (a, b) in rail_editor_model::viewport::shape_wire(&shape, true) {
                painter.line_segment([app.view2d.to_screen(rect, w(a)), app.view2d.to_screen(rect, w(b))], Stroke::new(1.5_f32, col));
            }
            if let Some((lo, hi)) = shape.bounds() {
                boxes.push((n, [w(Vec3::new(lo.x, lo.y, 0.0)), w(Vec3::new(hi.x, lo.y, 0.0)), w(Vec3::new(hi.x, hi.y, 0.0)), w(Vec3::new(lo.x, hi.y, 0.0))]));
            }
        } else if let NodeKind::Joint { other, flat: true, .. } = node.kind {
            // Joint: body A → joint → body B, or a cross for the world.
            let p2 = |id: NodeId| {
                let p = app.scene.global(id).transform_point(Vec3::ZERO);
                app.view2d.to_screen(rect, Vec2::new(p.x, p.y))
            };
            let at = p2(n);
            let stroke = Stroke::new(2.0_f32, crate::view3d::joint_color());
            if let Some(a) = app.scene.parent_of(n) {
                painter.line_segment([p2(a), at], stroke);
            }
            match app.scene.tree.get_node(n, other.as_str()).filter(|_| !other.as_str().is_empty()) {
                Some(b) => {
                    painter.line_segment([at, p2(b)], stroke);
                }
                None => {
                    painter.line_segment([at - egui::vec2(6.0, 6.0), at + egui::vec2(6.0, 6.0)], stroke);
                    painter.line_segment([at - egui::vec2(6.0, -6.0), at + egui::vec2(6.0, -6.0)], stroke);
                }
            }
        } else if n != app.scene.root && matches!(node.kind, NodeKind::Node2D) {
            let p = app.scene.global(n).transform_point(Vec3::ZERO);
            let s = app.view2d.to_screen(rect, Vec2::new(p.x, p.y));
            painter.line_segment([s - egui::vec2(6.0, 0.0), s + egui::vec2(6.0, 0.0)], Stroke::new(1.5_f32, Color32::WHITE));
            painter.line_segment([s - egui::vec2(0.0, 6.0), s + egui::vec2(0.0, 6.0)], Stroke::new(1.5_f32, Color32::WHITE));
        }
    }
    // ---- UI controls (on top, as in the game)
    let ppp = ui.ctx().pixels_per_point();
    let res = [0.25f32, 0.5, 1.0, 2.0].into_iter().find(|s| *s >= app.view2d.zoom * ppp).unwrap_or(2.0);
    if app.view2d.ui.update(&app.scene, res) {
        let v = &mut app.view2d;
        if v.ui.rgba.is_empty() {
            v.ui_tex = None;
        } else {
            let image = egui::ColorImage::from_rgba_unmultiplied([v.ui.w, v.ui.h], &v.ui.rgba);
            match &mut v.ui_tex {
                Some(t) => t.set(image, egui::TextureOptions::LINEAR),
                None => v.ui_tex = Some(ui.ctx().load_texture("ui_preview", image, egui::TextureOptions::LINEAR)),
            }
        }
    }
    let problems: Vec<String> = std::mem::take(&mut app.view2d.ui.problems);
    for p in problems {
        app.log(format!("WARNING: font {p}"));
    }
    if let Some(t) = &app.view2d.ui_tex {
        painter.image(t.id(), game, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
    }
    let ui_boxes: Vec<(NodeId, rail_ui::scene_ui::UiBox)> = app.view2d.ui.layout.boxes.clone();
    let sel = app.scene.selected.filter(|s| *s != app.scene.root && app.scene.contains(*s));
    // Handles of the selected control (screen positions).
    let mut sel_handles: Vec<(Pos2, u8)> = Vec::new();
    if let Some(s) = sel {
        if let Some((_, q)) = boxes.iter().find(|b| b.0 == s) {
            let pts: Vec<Pos2> = q.iter().chain(q.first()).map(|w| app.view2d.to_screen(rect, *w)).collect();
            painter.add(egui::Shape::line(pts, Stroke::new(2.0_f32, crate::view3d::select_color())));
        }
        if let Some(b) = app.view2d.ui.layout.get(s) {
            let r = Rect::from_min_max(app.view2d.to_screen(rect, Vec2::new(b.x, b.y)), app.view2d.to_screen(rect, Vec2::new(b.x + b.w, b.y + b.h)));
            painter.rect_stroke(r, 0.0, Stroke::new(2.0_f32, crate::view3d::select_color()), egui::StrokeKind::Outside);
            if movable(app, s) {
                // Anchors: small green diamonds.
                if let Some(a) = app.view2d.ui.anchor_points(&app.scene, s) {
                    for p in a {
                        let c = app.view2d.to_screen(rect, rm(p));
                        let d = 5.0;
                        painter.add(egui::Shape::convex_polygon(vec![c + egui::vec2(0.0, -d), c + egui::vec2(d, 0.0), c + egui::vec2(0.0, d), c + egui::vec2(-d, 0.0)], Color32::from_rgb(90, 220, 120), Stroke::new(1.0_f32, Color32::BLACK)));
                    }
                }
                for (p, e) in handles(&b) {
                    let c = app.view2d.to_screen(rect, p);
                    painter.rect(Rect::from_center_size(c, egui::vec2(8.0, 8.0)), 1.0, Color32::WHITE, Stroke::new(1.0_f32, crate::view3d::select_color()), egui::StrokeKind::Middle);
                    sel_handles.push((c, e));
                }
            } else if app.scene.placed_by_container(s) {
                painter.text(r.left_top() + egui::vec2(0.0, -4.0), egui::Align2::LEFT_BOTTOM, "Placed by its container", egui::FontId::proportional(12.0), theme::text_dim());
            }
        }
    }
    let handle_at = |p: Pos2| sel_handles.iter().find(|(c, _)| (*c - p).length() <= 7.0).map(|h| h.1);
    if app.view2d.ui_drag.is_none() {
        if let Some(e) = resp.hover_pos().and_then(handle_at) {
            ui.ctx().set_cursor_icon(edge_cursor(e));
        }
    }
    // What is under a point: visible controls, then 2D nodes, then
    // invisible controls (a full-screen root must not hide the sprites).
    let pick = |app: &EditorApp, w: Vec2| -> Option<NodeId> {
        let ok = |n: NodeId| !app.locked.contains(&n);
        let p = rail_math::Vec2::new(w.x, w.y);
        ui_boxes
            .iter()
            .rev()
            .find(|(n, b)| b.contains(p) && ok(*n) && !invisible(app, *n))
            .map(|b| b.0)
            .or_else(|| boxes.iter().rev().find(|b| inside(w, &b.1) && ok(b.0)).map(|b| b.0))
            .or_else(|| ui_boxes.iter().rev().find(|(n, b)| b.contains(p) && ok(*n)).map(|b| b.0))
            // A node of an instanced scene selects the instance.
            .map(|n| app.scene.pick_target(n))
    };

    // ---- CPUParticles2D (the editor's preview of them)
    app.view2d.particle_sprites.clear();
    app.scene.particles.collect_2d(&app.scene.tree, None, &mut app.view2d.particle_sprites);
    for s in app.view2d.particle_sprites.iter_sorted() {
        let c = app.view2d.to_screen(rect, Vec2::new(s.pos.x, -s.pos.y));
        let col = Color32::from_rgba_unmultiplied((s.color >> 16) as u8, (s.color >> 8) as u8, s.color as u8, (s.color >> 24) as u8);
        let r = s.size.x * 0.5 * app.view2d.zoom;
        if r < 0.3 {
            continue;
        }
        painter.circle_filled(c, r.max(0.5), col);
    }
    for (id, node) in app.scene.tree.iter() {
        if matches!(node.kind, NodeKind::Particles2D { .. }) && app.scene.selected == Some(id) {
            let p = node.global().transform_point(Vec3::ZERO);
            let c = app.view2d.to_screen(rect, Vec2::new(p.x, p.y));
            let col = Color32::from_rgb(255, 170, 60);
            painter.line_segment([c - egui::vec2(8.0, 0.0), c + egui::vec2(8.0, 0.0)], Stroke::new(1.5_f32, col));
            painter.line_segment([c - egui::vec2(0.0, 8.0), c + egui::vec2(0.0, 8.0)], Stroke::new(1.5_f32, col));
        }
    }
    // ---- painting the selected TileMap2D (left mouse; Shift erases)
    let painting = app.view2d.tile_paint && sel.is_some_and(|s| matches!(app.scene.kind_of(s), Some(NodeKind::TileMap2D { .. })));
    if let (true, Some(tm)) = (painting, sel) {
        if let Some(mp) = resp.hover_pos() {
            let w = app.view2d.to_world(rect, mp);
            if let Some(cell) = app.scene.tile_at(tm, rail_math::Vec2::new(w.x, w.y)) {
                if let Some(NodeKind::TileMap2D { tile_size, .. }) = app.scene.kind_of(tm) {
                    let (a, b) = rail_scene::tilemap::cell_rect(&app.scene.global(tm), tile_size, cell.0, cell.1);
                    let r = Rect::from_min_max(app.view2d.to_screen(rect, Vec2::new(a.x, a.y)), app.view2d.to_screen(rect, Vec2::new(b.x, b.y)));
                    painter.rect_stroke(r, 0.0, Stroke::new(2.0_f32, Color32::from_rgb(255, 220, 80)), egui::StrokeKind::Middle);
                }
                let down = ui.input(|i| i.pointer.primary_down()) && resp.is_pointer_button_down_on();
                if down {
                    let erase = ui.input(|i| i.modifiers.shift) || app.view2d.tile_brush.is_none();
                    let tile = if erase { None } else { app.view2d.tile_brush };
                    if app.view2d.tile_last.is_none() {
                        app.view2d.tile_key = app.scene.fresh_key();
                        if app.view2d.tile_fill {
                            app.scene.fill_tiles(tm, cell, tile, app.view2d.tile_key);
                        }
                    }
                    if !app.view2d.tile_fill {
                        let from = app.view2d.tile_last.unwrap_or(cell);
                        let line = cell_line(from, cell);
                        app.scene.paint_tiles(tm, &line, tile, app.view2d.tile_key);
                    }
                    app.view2d.tile_last = Some(cell);
                } else if app.view2d.tile_last.take().is_some() {
                    app.scene.end_change();
                }
            }
        }
    } else {
        app.view2d.tile_last = None;
    }
    // ---- select & move (left mouse)
    let snapping = app.snap != ui.input(|i| i.modifiers.command);
    if resp.drag_started_by(egui::PointerButton::Primary) && !painting {
        if let Some(press) = ui.input(|i| i.pointer.press_origin()) {
            let w = app.view2d.to_world(rect, press);
            // A handle of the selected control, else whatever is under the mouse.
            let grab = match (sel, handle_at(press)) {
                (Some(s), Some(e)) => Some((s, e)),
                _ => pick(&*app, w).map(|n| (n, ui_view::MOVE)),
            };
            let hit = match grab {
                Some((n, edges)) if app.scene.ui_rect_of(n).is_some() => {
                    app.scene.selected = Some(n);
                    if movable(app, n) {
                        if let Some(r) = app.scene.ui_rect_of(n) {
                            app.drag_key_2d = app.scene.fresh_key();
                            app.view2d.ui_drag = Some((n, edges, r, w));
                        }
                    }
                    None
                }
                Some((n, _)) => Some(n),
                None => None,
            };
            if let Some(n) = hit {
                // Dragging one of several selected nodes moves them all.
                app.view2d.drag_others.clear();
                if app.scene.is_selected(n) {
                    for o in app.scene.selection() {
                        if o != n && movable(app, o) && app.scene.ui_rect_of(o).is_none() {
                            let t = app.scene.local(o);
                            app.view2d.drag_others.push((o, Vec2::new(t.pos.x, t.pos.y)));
                        }
                    }
                } else {
                    app.scene.select_only(Some(n));
                }
                app.scene.selected = Some(n);
                let t = app.scene.local(n);
                let key = app.scene.fresh_key();
                app.drag_key_2d = key;
                app.view2d.drag = Some((n, Vec2::new(t.pos.x, t.pos.y), w));
            } else if grab.is_none() {
                app.view2d.box_from = Some(press);
            }
        }
    }
    // ---- box selection on empty space
    if let Some(from) = app.view2d.box_from {
        let now = resp.interact_pointer_pos().or(resp.hover_pos()).unwrap_or(from);
        if resp.dragged_by(egui::PointerButton::Primary) {
            let r = Rect::from_two_pos(from, now);
            painter.rect_filled(r, 0.0, theme::accent().gamma_multiply(0.12));
            painter.rect_stroke(r, 0.0, Stroke::new(1.0_f32, theme::accent()), egui::StrokeKind::Middle);
        } else {
            if from.distance(now) > 4.0 {
                let (a, b) = (app.view2d.to_world(rect, from), app.view2d.to_world(rect, now));
                let (lo, hi) = (Vec2::new(a.x.min(b.x), a.y.min(b.y)), Vec2::new(a.x.max(b.x), a.y.max(b.y)));
                let found: Vec<NodeId> = boxes
                    .iter()
                    .filter(|(_, q)| {
                        let c = (q[0] + q[2]) * 0.5;
                        c.x >= lo.x && c.x <= hi.x && c.y >= lo.y && c.y <= hi.y
                    })
                    .map(|(n, _)| app.scene.pick_target(*n))
                    .filter(|n| !app.locked.contains(n))
                    .collect();
                let add = ui.input(|i| i.modifiers.shift || i.modifiers.command);
                app.scene.select_set(&found, add);
            }
            app.view2d.box_from = None;
        }
    }
    if let Some((n, start, grab)) = app.view2d.drag {
        if resp.dragged_by(egui::PointerButton::Primary) {
            if let Some(mp) = resp.interact_pointer_pos() {
                let w = app.view2d.to_world(rect, mp);
                // Parent scale/rotation is ignored here: 2D scenes are usually flat.
                let mut p = start + (w - grab);
                if snapping {
                    p = Vec2::new((p.x / SNAP).round() * SNAP, (p.y / SNAP).round() * SNAP);
                }
                let mut t = app.scene.local(n);
                t.pos.x = p.x;
                t.pos.y = p.y;
                let key = app.drag_key_2d;
                app.scene.set_local(n, t, key);
                let moved = p - start;
                for (o, s) in app.view2d.drag_others.clone() {
                    let mut to = app.scene.local(o);
                    to.pos.x = s.x + moved.x;
                    to.pos.y = s.y + moved.y;
                    app.scene.set_local(o, to, key);
                }
                painter.text(mp + egui::vec2(16.0, 16.0), egui::Align2::LEFT_TOP, format!("Position  {:.0}, {:.0}{}", p.x, p.y, if snapping { "   (snapping)" } else { "" }), egui::FontId::proportional(13.0), Color32::WHITE);
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
        } else {
            app.view2d.drag = None;
            app.scene.end_change();
        }
    }
    if let Some((n, edges, start, grab)) = app.view2d.ui_drag {
        if resp.dragged_by(egui::PointerButton::Primary) {
            if let Some(mp) = resp.interact_pointer_pos() {
                let w = app.view2d.to_world(rect, mp);
                let r = ui_view::dragged_rect(&start, edges, rail_math::Vec2::new(w.x - grab.x, w.y - grab.y), snapping.then_some(SNAP));
                let key = app.drag_key_2d;
                app.scene.set_ui_rect(n, r, key);
                let size = rail_editor_model::ui_tools::rect_size(&r, {
                    let p = app.view2d.ui.parent_box(&app.scene, n);
                    rail_math::Vec2::new(p.w, p.h)
                });
                let what = if edges == ui_view::MOVE { format!("Offset  {:.0}, {:.0}", r.offset[0], r.offset[1]) } else { format!("Size  {:.0} × {:.0}", size.x, size.y) };
                painter.text(mp + egui::vec2(16.0, 16.0), egui::Align2::LEFT_TOP, format!("{what}{}", if snapping { "   (snapping)" } else { "" }), egui::FontId::proportional(13.0), Color32::WHITE);
                ui.ctx().set_cursor_icon(if edges == ui_view::MOVE { egui::CursorIcon::Grabbing } else { edge_cursor(edges) });
            }
        } else {
            app.view2d.ui_drag = None;
            app.scene.end_change();
        }
    }
    if resp.clicked() && !painting {
        if let Some(mp) = resp.interact_pointer_pos() {
            let w = app.view2d.to_world(rect, mp);
            let hit = pick(&*app, w);
            app.scene.select_only(hit);
        }
    }
    // ---- scene files dropped from FileSystem: an instance under the mouse
    if let Some(path) = resp.dnd_release_payload::<String>() {
        if crate::scene_dock::is_scene_file(&path) {
            let mp = ui.input(|i| i.pointer.hover_pos()).unwrap_or(rect.center());
            let w = app.view2d.to_world(rect, mp);
            let parent = app.scene.root;
            let local = app.scene.to_local(parent, rail_math::Vec3::new(w.x, w.y, 0.0));
            app.add_scene_instance(&path, parent, local);
        }
    }
    if resp.double_clicked() {
        app.view2d.frame_all(rect.size());
    }

    let help = "Click: select  ·  Drag: move  ·  Handles: resize a UI control  ·  Right/Middle-drag: pan  ·  Wheel: zoom  ·  Double-click empty space: fit  ·  Ctrl: snap";
    painter.text(rect.left_bottom() + egui::vec2(8.0, -8.0), egui::Align2::LEFT_BOTTOM, help, egui::FontId::proportional(12.0), Color32::from_rgba_unmultiplied(230, 230, 235, 150));
    if nodes.len() <= 1 {
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, format!("Empty scene. Click {} in the Scene panel to add a Sprite2D.", icons::ADD), egui::FontId::proportional(15.0), theme::text_dim());
    }
}
