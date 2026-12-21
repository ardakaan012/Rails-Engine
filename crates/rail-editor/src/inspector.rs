//! Inspector (Godot-style): every property of the selected node in
//! collapsible sections (remembered per node type), with tooltips, reset
//! arrows, changed highlights, Copy / Paste / Reset on right-click, a search
//! box, a pin, editing several selected nodes at once, the script's exported
//! variables, and a Node tab with signals and groups. Every edit is live and
//! undoable; one drag or one typed value is one undo step.

use crate::app::EditorApp;
use crate::color_picker::{self, ColorPopup, ColorTarget, Eyedrop};
use crate::props::{self, NumSpec, PropValue, RowAction, Rows};
use crate::{icons, theme};
use eframe::egui::{self, RichText};
use rail_assets::Value;
use rail_editor_model::color::{RecentColors, Rgba};
use rail_editor_model::euler;
use rail_editor_model::nodes::is_2d;
use rail_editor_model::props::{default_kind, Unit};
use rail_editor_model::Primitive;
use rail_math::Vec3;
use rail_render::Shading;
use rail_editor_model::nodes::ShapeType;
use rail_scene::{Body, JointType, Name, NodeId, NodeKind, Shape, Stretch, Transform, UiAlign, Widget};
use rail_script::v2::{ScriptInfo, Ty};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum InspectorTab {
    #[default]
    Properties,
    Node,
}

/// Inspector state kept between frames.
#[derive(Default)]
pub struct InspectorState {
    pub tab: InspectorTab,
    pub filter: String,
    pub pinned: Option<NodeId>,
    pub clip: Option<PropValue>,
    pub color: Option<ColorPopup>,
    pub eyedrop: Option<Eyedrop>,
    pub recent: RecentColors,
    pub scale_linked: bool,
    /// Picking a node for a NodePath export: (node with the script, variable).
    pub pick_node: Option<(NodeId, String)>,
    pub new_group: String,
    /// Parsed scripts: path -> (file modified time, info).
    scripts: HashMap<String, (Option<std::time::SystemTime>, ScriptInfo)>,
}

impl InspectorState {
    /// Exported variables etc. of a script file (cached until it changes).
    pub fn script_info(&mut self, base: &std::path::Path, rel: &str) -> ScriptInfo {
        let path = base.join(rel);
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if let Some((m, info)) = self.scripts.get(rel) {
            if *m == modified {
                return info.clone();
            }
        }
        let info = std::fs::read_to_string(&path).map(|s| rail_editor_model::scripts::info(&s)).unwrap_or_default();
        self.scripts.insert(rel.to_string(), (modified, info.clone()));
        info
    }
}

fn v3(c: Vec3) -> Rgba {
    Rgba::rgb(c.x, c.y, c.z)
}

fn section(ui: &mut egui::Ui, type_name: &str, id: &str, title: &str, filter: &str, body: impl FnOnce(&mut egui::Ui)) {
    let mut h = egui::CollapsingHeader::new(RichText::new(title).family(theme::bold())).id_salt((type_name, id)).default_open(true);
    if !filter.trim().is_empty() {
        h = h.open(Some(true));
    }
    h.show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        body(ui);
    });
}

pub fn inspector(app: &mut EditorApp, ui: &mut egui::Ui) {
    crate::panels::header(ui, icons::INSPECTOR, "Inspector", "Properties of the selected node. Changes apply right away; Ctrl+Z undoes them.");
    if let Some(c) = &mut app.insp.color {
        c.seen = false;
    }
    // Tabs, pin and search.
    ui.horizontal(|ui| {
        ui.selectable_value(&mut app.insp.tab, InspectorTab::Properties, format!("{}  Inspector", icons::INSPECTOR)).on_hover_text("The node's properties.");
        ui.selectable_value(&mut app.insp.tab, InspectorTab::Node, format!("{}  Node", icons::SIGNAL)).on_hover_text("The node's signals and groups.");
        let pinned = app.insp.pinned.is_some();
        let r = ui.add(egui::Button::new(RichText::new(icons::PIN).color(if pinned { theme::accent() } else { theme::text_dim() })).selected(pinned));
        if r.on_hover_text(if pinned { "Pinned: the Inspector keeps showing this node. Click to follow the selection again." } else { "Pin: keep showing this node when you select others." }).clicked() {
            app.insp.pinned = if pinned { None } else { app.scene.selected };
        }
    });
    ui.horizontal(|ui| {
        ui.label(icons::SEARCH);
        ui.add(egui::TextEdit::singleline(&mut app.insp.filter).hint_text("Filter properties").desired_width(ui.available_width() - 30.0)).on_hover_text("Show only properties whose name contains this text.");
        if !app.insp.filter.is_empty() && ui.button(icons::CLEAR).on_hover_text("Clear the filter.").clicked() {
            app.insp.filter.clear();
        }
    });

    if app.insp.pick_node.is_some() {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            app.insp.pick_node = None;
        } else {
            ui.label(RichText::new(format!("{}  Click a node in the Scene panel (Esc cancels).", icons::NODE_PATH)).color(theme::accent()));
        }
    }
    if app.insp.pinned.is_some_and(|p| !app.scene.contains(p)) {
        app.insp.pinned = None;
    }
    let selection = match app.insp.pinned {
        Some(p) => vec![p],
        None => app.scene.selection(),
    };
    match selection.len() {
        0 => crate::panels::hint(ui, "Nothing selected.\n\nSelect a node in the Scene panel, or click an object in the viewport, to see and edit its properties here.\n\nCtrl+click selects several nodes to edit them together."),
        1 => single(app, ui, selection[0]),
        _ => multi(app, ui, &selection),
    }

    // The color picker closes when its property is not shown any more.
    if app.insp.color.as_ref().is_some_and(|c| !c.seen) {
        close_picker(app);
    }
    color_window(app, ui.ctx());
}

// ------------------------------------------------------------------ one node

fn single(app: &mut EditorApp, ui: &mut egui::Ui, id: NodeId) {
    let Some(kind) = app.scene.kind_of(id) else { return };
    let type_name = app.scene.type_name(id);
    // A node of an instanced scene is shown, not edited: its scene file has it.
    let frozen = app.scene.frozen(id);
    let instance = app.scene.instance_of(id).cloned();
    if frozen {
        let owner = app.scene.pick_target(id);
        let path = app.scene.instance_of(owner).map(|i| i.path.clone()).unwrap_or_default();
        let overridden = app.scene.is_overridden(id);
        ui.horizontal_wrapped(|ui| {
            let text = if overridden { format!("{}  Part of “{}” ({path}), changed in this scene.", icons::LINKED, app.scene.name_of(owner)) } else { format!("{}  Part of “{}”, an instance of {path}.", icons::LINKED, app.scene.name_of(owner)) };
            ui.label(RichText::new(text).color(if overridden { theme::accent() } else { theme::text_dim() }))
                .on_hover_text("Changes made here (place, visibility, properties) are kept in this scene for this instance only; the scene file and other instances stay as they are. Rename, delete or add nodes in the scene file.");
            if overridden && ui.button(format!("{}  Revert", icons::UNDO)).on_hover_text(format!("Back to how {path} has this node.")).clicked() {
                let key = app.scene.fresh_key();
                app.scene.revert_override(id, key);
                app.scene.end_change();
            }
            if ui.button(format!("{}  Open", icons::OPEN)).on_hover_text(format!("Open {path} to change it for every instance.")).clicked() {
                app.open_instance_source(owner);
            }
        });
        ui.add_space(2.0);
    }
    if let Some(i) = &instance {
        ui.horizontal_wrapped(|ui| {
            let (col, text) = if i.missing { (theme::warning(), format!("{}  Instance of {}: the file is MISSING, so it shows empty.", icons::LINKED, i.path)) } else { (theme::accent(), format!("{}  Instance of {}", icons::LINKED, i.path)) };
            ui.label(RichText::new(text).color(col)).on_hover_text("Its nodes come from that scene file: change them there and every instance follows. Here you can set its name, place, visibility and script.");
            if ui.add_enabled(!i.missing, egui::Button::new(format!("{}  Open", icons::OPEN))).on_hover_text(format!("Open {} to change it.", i.path)).clicked() {
                app.open_instance_source(id);
            }
            if ui.button(format!("{}  Make Local", icons::UNLOCK)).on_hover_text("Unlink it from its file: its nodes become this scene's own. Ctrl+Z undoes it.").clicked() {
                app.make_local(id);
            }
        });
        ui.add_space(2.0);
    }
    ui.add_enabled_ui(true, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(crate::scene_dock::node_icon(&kind)).size(18.0));
            let mut name = app.inspector_name.take().filter(|(n, _)| *n == id).map(|(_, s)| s).unwrap_or_else(|| app.scene.name_of(id).to_string());
            let r = ui.add_enabled(!frozen, egui::TextEdit::singleline(&mut name).desired_width(ui.available_width() - 4.0)).on_hover_text("Name of the node. Press Enter to apply.");
            if r.lost_focus() && name != app.scene.name_of(id) {
                app.scene.label_next("Rename");
                if let Some(n) = app.scene.rename(id, &name) {
                    app.log(format!("Renamed to “{n}”."));
                }
            } else if r.has_focus() {
                app.inspector_name = Some((id, name));
            }
        });
        ui.label(RichText::new(format!("Type: {type_name}")).color(theme::text_dim())).on_hover_text("The kind of node. It decides which properties appear below.");
        ui.separator();

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match app.insp.tab {
            InspectorTab::Properties => {
                if !matches!(kind, NodeKind::Node | NodeKind::Control { .. }) {
                    transform_section(app, ui, &[id], &kind, &type_name);
                }
                // An instance's own properties come from its scene file.
                ui.add_enabled_ui(instance.is_none(), |ui| kind_section(app, ui, id, kind, &type_name));
                visibility_section(app, ui, &[id], &type_name);
                script_section(app, ui, id, &type_name);
            }
            InspectorTab::Node => node_tab(app, ui, id, &kind),
        });
    });
}

fn multi(app: &mut EditorApp, ui: &mut egui::Ui, ids: &[NodeId]) {
    ui.label(RichText::new(format!("{} nodes selected", ids.len())).family(theme::bold()));
    let names: Vec<String> = ids.iter().map(|n| app.scene.name_of(*n).to_string()).collect();
    ui.label(RichText::new(names.join(", ")).color(theme::text_dim())).on_hover_text("Changes below apply to all of them. Ctrl+click a node to add or remove it.");
    ui.separator();
    let kinds: Vec<NodeKind> = ids.iter().filter_map(|n| app.scene.kind_of(*n)).collect();
    let first = kinds[0];
    let all_2d = kinds.iter().all(is_2d);
    let all_3d = kinds.iter().all(|k| !is_2d(k) && !matches!(k, NodeKind::Node));
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        if all_2d || all_3d {
            transform_section(app, ui, ids, &first, "multi");
        }
        if kinds.iter().all(|k| matches!(k, NodeKind::MeshInstance { .. })) {
            let filter = app.insp.filter.clone();
            section(ui, "multi", "material", "Material", &filter, |ui| {
                let NodeKind::MeshInstance { tint, .. } = first else { return };
                color_row(app, ui, ColorTarget::Node(ids[0]), "Color", "The color of all selected shapes.", v3(tint), v3(Vec3::splat(0.85)), false, ids);
            });
        }
        visibility_section(app, ui, ids, "multi");
    });
}

// ------------------------------------------------------------------ sections

fn transform_section(app: &mut EditorApp, ui: &mut egui::Ui, ids: &[NodeId], kind: &NodeKind, type_name: &str) {
    let id = ids[0];
    let t = app.scene.local(id);
    let filter = app.insp.filter.clone();
    // (component index, new value, undo key) per edited field.
    let mut edit: Option<(&'static str, Vec<f32>, u64)> = None;
    let mut reset: Vec<&'static str> = Vec::new();
    let two = is_2d(kind);
    let mut linked = app.insp.scale_linked;
    let clip = &mut app.insp.clip;
    let mut rows = Rows { filter: &filter, clip };
    let mut paste: Option<(&'static str, PropValue)> = None;
    section(ui, type_name, "transform", "Transform", &filter, |ui| {
        let deg = euler::to_degrees(euler::to_euler(t.rot));
        let clean = |x: f32| if x.abs() < 1e-4 { 0.0 } else { x };
        if two {
            let mut pos = vec![t.pos.x, t.pos.y];
            let a = rows.row(ui, "Position", "Where the node is, in pixels, relative to its parent. x grows to the right, y downwards.", Some(PropValue::Vec2([pos[0], pos[1]])), pos != [0.0, 0.0], |ui| {
                if let Some(k) = props::vec_fields(ui, &mut pos, props::PIXELS, None) {
                    edit = Some(("pos", pos.clone(), k.value()));
                }
            });
            act(a, "pos", &mut reset, &mut paste);
            let mut r = clean(deg.z) as f64;
            let a = rows.row(ui, "Rotation", "Turn, in degrees.", Some(PropValue::Num(r)), r != 0.0, |ui| {
                let resp = props::num_field(ui, &mut r, props::DEGREES, 90.0);
                if resp.changed() {
                    edit = Some(("rot2d", vec![r as f32], resp.id.value()));
                }
            });
            act(a, "rot", &mut reset, &mut paste);
            let mut sc = vec![t.scale.x, t.scale.y];
            let a = rows.row(ui, "Scale", "Size multiplier (1 = normal).", Some(PropValue::Vec2([sc[0], sc[1]])), sc != [1.0, 1.0], |ui| {
                if let Some(k) = props::vec_fields(ui, &mut sc, props::FACTOR, None) {
                    edit = Some(("scale", sc.clone(), k.value()));
                }
            });
            act(a, "scale", &mut reset, &mut paste);
        } else {
            let mut pos = vec![t.pos.x, t.pos.y, t.pos.z];
            let a = rows.row(ui, "Position", "Where the node is, in meters, relative to its parent.", Some(PropValue::Vec3([pos[0], pos[1], pos[2]])), t.pos != Vec3::ZERO, |ui| {
                if let Some(k) = props::vec_fields(ui, &mut pos, props::METERS, None) {
                    edit = Some(("pos", pos.clone(), k.value()));
                }
            });
            act(a, "pos", &mut reset, &mut paste);
            // Keep typed angles stable while dragging (no jumps between equivalent angles).
            let shown = match app.rotation_edit {
                Some((n, r, d)) if n == id && r == t.rot => d,
                _ => Vec3::new(clean(deg.x), clean(deg.y), clean(deg.z)),
            };
            let mut rot = vec![shown.x, shown.y, shown.z];
            let a = rows.row(ui, "Rotation", "Turn around the X, Y and Z axes, in degrees.", Some(PropValue::Vec3([rot[0], rot[1], rot[2]])), shown != Vec3::ZERO, |ui| {
                if let Some(k) = props::vec_fields(ui, &mut rot, props::DEGREES, None) {
                    edit = Some(("rot", rot.clone(), k.value()));
                }
            });
            act(a, "rot", &mut reset, &mut paste);
            let mut sc = vec![t.scale.x, t.scale.y, t.scale.z];
            let a = rows.row(ui, "Scale", "Size multiplier on each axis (1 = normal). The chain button keeps the proportions.", Some(PropValue::Vec3([sc[0], sc[1], sc[2]])), t.scale != Vec3::ONE, |ui| {
                if let Some(k) = props::vec_fields(ui, &mut sc, props::FACTOR, Some(&mut linked)) {
                    edit = Some(("scale", sc.clone(), k.value()));
                }
            });
            act(a, "scale", &mut reset, &mut paste);
        }
        if filter.trim().is_empty() && ui.button(format!("{}  Reset Transform", icons::RESET)).on_hover_text("Position 0, rotation 0, scale 1.").clicked() {
            reset = vec!["pos", "rot", "scale"];
        }
    });
    app.insp.scale_linked = linked;

    // Apply to every selected node (one undo step).
    if let Some((what, vals, key)) = edit {
        app.scene.label_next(match what {
            "pos" => "Move",
            "scale" => "Scale",
            _ => "Rotate",
        });
        for n in ids {
            let mut t = app.scene.local(*n);
            match what {
                "pos" if two => t.pos = Vec3::new(vals[0], vals[1], t.pos.z),
                "pos" => t.pos = Vec3::new(vals[0], vals[1], vals[2]),
                "scale" if two => t.scale = Vec3::new(vals[0], vals[1], t.scale.z),
                "scale" => t.scale = Vec3::new(vals[0], vals[1], vals[2]),
                "rot2d" => t.rot = euler::from_euler(Vec3::new(0.0, 0.0, vals[0].to_radians())),
                _ => {
                    let deg = Vec3::new(vals[0], vals[1], vals[2]);
                    t.rot = euler::from_euler(euler::to_radians(deg));
                    if *n == id {
                        app.rotation_edit = Some((id, t.rot, deg));
                    }
                }
            }
            app.scene.set_local(*n, t, key);
        }
    }
    if let Some((what, v)) = paste {
        let key = app.scene.fresh_key();
        app.scene.label_next("Paste");
        for n in ids {
            let mut t = app.scene.local(*n);
            match (what, &v) {
                ("pos", PropValue::Vec3(a)) => t.pos = Vec3::new(a[0], a[1], a[2]),
                ("pos", PropValue::Vec2(a)) => t.pos = Vec3::new(a[0], a[1], t.pos.z),
                ("rot", PropValue::Vec3(a)) => t.rot = euler::from_euler(euler::to_radians(Vec3::new(a[0], a[1], a[2]))),
                ("rot", PropValue::Num(a)) => t.rot = euler::from_euler(Vec3::new(0.0, 0.0, (*a as f32).to_radians())),
                ("scale", PropValue::Vec3(a)) => t.scale = Vec3::new(a[0], a[1], a[2]),
                ("scale", PropValue::Vec2(a)) => t.scale = Vec3::new(a[0], a[1], t.scale.z),
                _ => {}
            }
            app.scene.set_local(*n, t, key);
        }
        app.scene.end_change();
    }
    if !reset.is_empty() {
        let key = app.scene.fresh_key();
        app.scene.label_next("Reset Transform");
        for n in ids {
            let mut t = app.scene.local(*n);
            for r in &reset {
                match *r {
                    "pos" => t.pos = Vec3::ZERO,
                    "rot" => t.rot = rail_math::Quat::IDENTITY,
                    _ => t.scale = Vec3::ONE,
                }
            }
            app.scene.set_local(*n, Transform { ..t }, key);
        }
        app.scene.end_change();
    }
}

fn act(a: RowAction, what: &'static str, reset: &mut Vec<&'static str>, paste: &mut Option<(&'static str, PropValue)>) {
    match a {
        RowAction::Reset => reset.push(what),
        RowAction::Paste(v) => *paste = Some((what, v)),
        RowAction::None => {}
    }
}

/// One color property: swatch (opens the picker) and the preset row.
#[allow(clippy::too_many_arguments)]
fn color_row(app: &mut EditorApp, ui: &mut egui::Ui, target: ColorTarget, label: &str, tip: &str, value: Rgba, default: Rgba, has_alpha: bool, apply_to: &[NodeId]) {
    const PRESETS: [(&str, [f32; 3]); 10] = [
        ("White", [0.92, 0.92, 0.92]),
        ("Grey", [0.5, 0.5, 0.52]),
        ("Black", [0.08, 0.08, 0.09]),
        ("Red", [0.9, 0.18, 0.16]),
        ("Orange", [0.95, 0.52, 0.12]),
        ("Yellow", [0.95, 0.85, 0.2]),
        ("Green", [0.25, 0.75, 0.3]),
        ("Blue", [0.2, 0.45, 0.95]),
        ("Purple", [0.6, 0.3, 0.85]),
        ("Pink", [0.95, 0.5, 0.75]),
    ];
    let filter = app.insp.filter.clone();
    let open_here = app.insp.color.as_ref().is_some_and(|c| c.target == target);
    if open_here {
        if let Some(c) = &mut app.insp.color {
            c.seen = true;
        }
    }
    let mut new: Option<(Rgba, bool)> = None;
    let mut open_at = None;
    let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
    let a = rows.row(ui, label, tip, Some(PropValue::Color(value)), !value.same_as(default), |ui| {
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                let r = color_picker::swatch(ui, value, egui::vec2(44.0, 20.0), open_here);
                if r.on_hover_text(if open_here { "The color picker is open." } else { "Click to open the color picker." }).clicked() {
                    open_at = Some(r_rect_left(ui));
                }
                ui.label(RichText::new(value.to_hex()).monospace().color(theme::text_dim()));
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(3.0, 3.0);
                for (name, rgb) in PRESETS {
                    let c = Rgba::rgb(rgb[0], rgb[1], rgb[2]);
                    if color_picker::swatch(ui, c, egui::vec2(14.0, 14.0), c.same_as(value)).on_hover_text(name).clicked() {
                        new = Some((c, true));
                    }
                }
            });
        });
    });
    match a {
        RowAction::Reset => new = Some((default, true)),
        RowAction::Paste(PropValue::Color(c)) => new = Some((c, true)),
        _ => {}
    }
    if let Some(anchor) = open_at {
        if open_here {
            close_picker(app);
        } else {
            close_picker(app);
            app.insp.color = Some(ColorPopup::new(target.clone(), value, has_alpha, anchor));
        }
    }
    if let Some((c, one_shot)) = new {
        let key = app.scene.fresh_key();
        apply_color(app, &target, c, key, apply_to);
        if one_shot {
            app.scene.end_change();
            app.insp.recent.push(c);
            if let Some(p) = &mut app.insp.color {
                p.set(c);
            }
        }
    }
}

fn r_rect_left(ui: &egui::Ui) -> egui::Pos2 {
    // The picker opens to the left of the Inspector panel.
    egui::pos2(ui.max_rect().left() - 8.0, ui.min_rect().top())
}

/// Set a color property (on one node, or on all of `apply_to`).
fn apply_color(app: &mut EditorApp, target: &ColorTarget, c: Rgba, key: u64, apply_to: &[NodeId]) {
    app.scene.label_next("Change Color");
    match target {
        ColorTarget::Node(first) => {
            let ids: Vec<NodeId> = if apply_to.is_empty() { vec![*first] } else { apply_to.to_vec() };
            for id in ids {
                let rgb = Vec3::new(c.r, c.g, c.b);
                let kind = match app.scene.kind_of(id) {
                    Some(NodeKind::MeshInstance { mesh, shading, material, .. }) => NodeKind::MeshInstance { mesh, tint: rgb, shading, material },
                    Some(NodeKind::Sprite2D { texture, size, sheet, .. }) => NodeKind::Sprite2D { texture, size, color: rgb, sheet },
                    Some(NodeKind::AnimatedSprite2D { texture, size, sheet, frames, playback, .. }) => NodeKind::AnimatedSprite2D { texture, size, color: rgb, sheet, frames, playback },
                    Some(NodeKind::Light { intensity, range, shadow, .. }) => NodeKind::Light { color: rgb, intensity, range, shadow },
                    Some(NodeKind::SpotLight { intensity, range, angle, shadow, .. }) => NodeKind::SpotLight { color: rgb, intensity, range, angle, shadow },
                    Some(NodeKind::Sprite3D { texture, pixel_size, billboard, sheet, .. }) => NodeKind::Sprite3D { texture, pixel_size, color: rgb, billboard, sheet },
                    Some(NodeKind::Label3D { font_size, pixel_size, billboard, .. }) => NodeKind::Label3D { font_size, pixel_size, color: rgb, billboard },
                    Some(NodeKind::Decal { texture, size, sheet, .. }) => NodeKind::Decal { texture, size, color: rgb, sheet },
                    _ => continue,
                };
                app.scene.set_kind(id, kind, key);
            }
        }
        ColorTarget::Export(id, name) => {
            let v = Value::Tuple(Some("Color".into()), vec![Value::Num(c.r as f64), Value::Num(c.g as f64), Value::Num(c.b as f64), Value::Num(c.a as f64)]);
            app.scene.set_export(*id, name, Some(v), key);
        }
    }
}

fn close_picker(app: &mut EditorApp) {
    if let Some(p) = app.insp.color.take() {
        if !p.color().same_as(p.start) {
            app.insp.recent.push(p.color());
        }
        app.scene.end_change();
    }
    app.insp.eyedrop = None;
}

/// Draw the picker window (if open) and apply its changes.
fn color_window(app: &mut EditorApp, ctx: &egui::Context) {
    if app.insp.color.is_none() {
        return;
    }
    let picked = color_picker::eyedropper(ctx, &mut app.insp.eyedrop);
    let recent = app.insp.recent.clone();
    let palette = app.project.as_mut().map(|p| &mut p.palette);
    let Some(st) = app.insp.color.as_mut() else { return };
    if let Some(c) = picked {
        st.set(c);
    }
    let mut out = color_picker::picker(ctx, st, &recent, palette, &mut app.insp.eyedrop);
    if let Some(c) = picked {
        out.color = Some(c);
        out.finished = true;
    }
    let target = st.target.clone();
    if let Some(c) = out.color {
        // While a drag goes on, the same key merges the changes into one step.
        let key = egui::Id::new(("color_drag", format!("{target:?}"))).value();
        apply_color(app, &target, c, key, &[]);
    }
    if out.finished {
        app.scene.end_change();
        if let Some(p) = &app.insp.color {
            app.insp.recent.push(p.color());
        }
    }
    if out.palette_changed {
        if let Some(p) = &app.project {
            match p.save() {
                Ok(()) => app.log(format!("Saved the project palette ({} colors).", p.palette.swatches.len())),
                Err(e) => app.log(format!("ERROR: could not save the palette: {e}")),
            }
        }
    }
    if out.close {
        close_picker(app);
    }
}

/// A sound file and how to play it (None: stop the preview).
type SoundToPreview = Option<(String, rail_audio::PlayParams)>;

fn kind_section(app: &mut EditorApp, ui: &mut egui::Ui, id: NodeId, kind: NodeKind, type_name: &str) {
    let filter = app.insp.filter.clone();
    let defaults = default_kind(&kind);
    let mut new_kind = kind;
    let mut k: Option<u64> = None;
    let mut primitive: Option<(Primitive, u64)> = None;
    // Material file chosen (Some(None) = remove) / "+" pressed.
    let mut mat_change: Option<Option<String>> = None;
    let mut new_material = false;
    let mut edit_material = false;
    // Animator: new file list / "+" pressed.
    let mut anim_change: Option<Vec<String>> = None;
    let mut new_anim = false;
    let mut open_timeline = false;
    let mut open_graph = false;
    // AnimationTree: tree file chosen (Some(None) = none) / "+" pressed.
    let mut graph_change: Option<Option<String>> = None;
    let mut new_graph = false;
    // UI controls: new text / image file.
    let mut text_change: Option<(String, u64)> = None;
    let mut ui_tex_change: Option<Option<String>> = None;
    // WorldEnvironment: panorama image chosen (Some(None) = the gradient).
    let mut sky_change: Option<Option<String>> = None;
    let mut lut_change: Option<Option<String>> = None;
    // AudioSource: sound file chosen (Some(None) = none); preview to start
    // (Some(Some)) or stop (Some(None)).
    let mut audio_change: Option<Option<String>> = None;
    let mut audio_preview: Option<SoundToPreview> = None;
    // UI controls: theme chosen (Some(None) = none) / "+" / Edit pressed.
    let mut theme_change: Option<Option<String>> = None;
    let mut new_theme = false;
    let mut edit_theme: Option<String> = None;
    // MeshInstance3D: model file chosen / "Add Animator" pressed.
    let mut model_change: Option<String> = None;
    let mut add_animator = false;
    let mut edit_surface: Option<String> = None;
    // BoneAttachment3D: bone chosen.
    let mut bone_change: Option<String> = None;
    // Animator: preview a clip in the editor (Some(None) = stop).
    let mut anim_preview: Option<Option<String>> = None;
    // Particles3D: start the preview over.
    let mut restart_particles = false;
    // AnimatedSprite2D: animations file chosen / "New" / animations edited.
    let mut frames_file: Option<Option<String>> = None;
    let mut new_frames = false;
    let mut frames_save: Option<rail_scene::SpriteFrames> = None;
    let mut playback_edit = rail_scene::SpritePlayback::DEFAULT;
    // TileMap2D: tileset chosen / a tile marked solid / Clear.
    let mut tiles_tex: Option<Option<String>> = None;
    let mut tile_solid: Option<(u16, bool)> = None;
    let mut tiles_clear = false;
    // LightmapGI: Bake / Cancel pressed.
    let mut lightmap_bake: Option<rail_scene::lightmap::LightmapSettings> = None;
    let mut lightmap_cancel = false;
    match &mut new_kind {
        NodeKind::MeshInstance { tint, shading, .. } => {
            let current = app.scene.primitive_of(id);
            let mesh_name = app.scene.mesh_name(id).unwrap_or_default();
            let model_cur = app.scene.mesh_file_of(id);
            let model_files: Vec<String> = app.files.iter().filter(|f| !f.is_dir() && crate::scene_dock::is_model_file(&f.rel)).map(|f| f.rel.clone()).collect();
            let info = app.scene.mesh_info(id);
            let model_missing = app.scene.mesh_file_missing(id);
            let surfaces = app.scene.surface_materials(id);
            let has_override = app.scene.material_of(id).is_some();
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "mesh", "Mesh", &filter, |ui| {
                let a = rows.row(ui, "Shape", "Which built-in shape this node shows.", None, current != Some(Primitive::Box), |ui| {
                    let text = current.map(|p| p.label().to_string()).unwrap_or_else(|| format!("{mesh_name} (from file)"));
                    egui::ComboBox::from_id_salt("shape").selected_text(text).show_ui(ui, |ui| {
                        for p in Primitive::ALL {
                            let r = ui.selectable_label(current == Some(p), p.label());
                            if r.clicked() {
                                primitive = Some((p, r.id.value()));
                            }
                        }
                    });
                });
                if a == RowAction::Reset {
                    primitive = Some((Primitive::Box, 1));
                }
                rows.row(
                    ui,
                    "Model",
                    "A 3D model file (.glb, .gltf, .obj) to show instead of a built-in shape. Pick one here, or drop one from the FileSystem on this field.",
                    Some(PropValue::Text(model_cur.clone().unwrap_or_default())),
                    false,
                    |ui| {
                        let text = model_cur.as_deref().unwrap_or("(built-in shape)");
                        let r = egui::ComboBox::from_id_salt("model_file").selected_text(text).width(150.0).show_ui(ui, |ui| {
                            if model_files.is_empty() {
                                ui.label(RichText::new("No model files in the project yet.").color(theme::text_dim()));
                            }
                            for f in &model_files {
                                if ui.selectable_label(model_cur.as_deref() == Some(f.as_str()), f.as_str()).clicked() {
                                    model_change = Some(f.clone());
                                }
                            }
                        });
                        if let Some(path) = r.response.dnd_release_payload::<String>() {
                            if crate::scene_dock::is_model_file(&path) {
                                model_change = Some(path.to_string());
                            }
                        }
                    },
                );
                if model_missing {
                    let msg = format!("{} is missing. Put the file back (it loads by itself) or pick another model.", model_cur.as_deref().unwrap_or_default());
                    ui.label(RichText::new(msg).color(theme::warning()));
                }
                if let Some(info) = info.as_ref().filter(|_| !model_missing) {
                    let mut line = format!("{} triangles, {} vertices", info.triangles, info.vertices);
                    if info.bones > 0 {
                        line.push_str(&format!(", {} bones", info.bones));
                    }
                    if !info.clips.is_empty() {
                        line.push_str(&format!("\nAnimations: {}", info.clips.join(", ")));
                    }
                    ui.label(RichText::new(line).color(theme::text_dim()).small());
                    if !info.clips.is_empty() && info.animator.is_none() && ui.button(format!("{}  Add Animator", icons::ADD)).on_hover_text("Add an Animator under this node that plays the model's animations.").clicked() {
                        add_animator = true;
                    }
                }
                // A model with several materials: one per surface (part).
                if !surfaces.is_empty() {
                    let title = if has_override { "Surfaces (the Material below replaces them all):" } else { "Surfaces:" };
                    ui.label(RichText::new(title).color(theme::text_dim()).small());
                    for (i, path) in surfaces.iter().enumerate() {
                        ui.horizontal(|ui| {
                            let name = if path.is_empty() { "(no material)" } else { path.rsplit('/').next().unwrap_or(path) };
                            ui.label(RichText::new(format!("{}. {name}", i + 1)).small()).on_hover_text(if path.is_empty() { "This part has no material file." } else { path.as_str() });
                            if !path.is_empty() && ui.small_button(icons::RENAME).on_hover_text("Edit this material (Material editor with a live preview).").clicked() {
                                edit_surface = Some(path.clone());
                            }
                        });
                    }
                }
            });
            let mat_cur = app.scene.material_of(id);
            // The texture slots the material fills (shown under it).
            let mat_maps: Option<String> = mat_cur.as_deref().and_then(|p| app.scene.lib.material(p).ok()).and_then(|h| app.scene.lib.materials().get(h).copied()).map(|m| {
                let slots = [("color", m.albedo_texture.is_some()), ("normal", m.normal_texture.is_some()), ("metal/rough", m.metal_rough_texture.is_some()), ("occlusion", m.occlusion_texture.is_some()), ("emission", m.emission_texture.is_some())];
                let on: Vec<&str> = slots.iter().filter(|s| s.1).map(|s| s.0).collect();
                if on.is_empty() { "Textures: none".to_string() } else { format!("Textures: {}", on.join(", ")) }
            });
            let mat_files: Vec<String> = app.files.iter().filter(|f| f.rel.ends_with(".rmat") && !f.is_dir()).map(|f| f.rel.clone()).collect();
            let (tint_v, default_tint, shading_default) = match defaults {
                NodeKind::MeshInstance { tint: dt, shading: ds, .. } => (*tint, dt, ds),
                _ => (*tint, *tint, Shading::Flat),
            };
            section(ui, type_name, "material", "Material", &filter, |ui| {
                color_row(app, ui, ColorTarget::Node(id), "Color", "The color of the shape. Click the swatch for the color picker.", v3(tint_v), v3(default_tint), false, &[]);
                let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
                let a = rows.row(ui, "Shading", "Flat: faceted. Smooth: soft edges. Unlit: no lighting, just the color.", None, *shading != shading_default, |ui| {
                    let name = |s: Shading| match s {
                        Shading::Flat => "Flat",
                        Shading::Vertex => "Smooth",
                        Shading::Unlit => "Unlit",
                        Shading::Baked => "Baked",
                        Shading::Decal => "Decal",
                    };
                    egui::ComboBox::from_id_salt("shading").selected_text(name(*shading)).show_ui(ui, |ui| {
                        for s in [Shading::Flat, Shading::Vertex, Shading::Unlit] {
                            let r = ui.selectable_value(shading, s, name(s));
                            if r.clicked() {
                                k = Some(r.id.value());
                            }
                        }
                    });
                });
                if a == RowAction::Reset {
                    *shading = shading_default;
                    k = Some(app.scene.fresh_key());
                }
                let a = rows.row(
                    ui,
                    "Material",
                    "A material file (.rmat): texture, emission, opacity and shine. Its color is multiplied with Color. Drop a .rmat file from the FileSystem here, or press + to make a new one.",
                    Some(PropValue::Text(mat_cur.clone().unwrap_or_default())),
                    mat_cur.is_some(),
                    |ui| {
                        let text = mat_cur.as_deref().unwrap_or("(none)");
                        let r = egui::ComboBox::from_id_salt("material_file").selected_text(text).width(150.0).show_ui(ui, |ui| {
                            if ui.selectable_label(mat_cur.is_none(), "(none)").clicked() {
                                mat_change = Some(None);
                            }
                            for f in &mat_files {
                                if ui.selectable_label(mat_cur.as_deref() == Some(f.as_str()), f.as_str()).clicked() {
                                    mat_change = Some(Some(f.clone()));
                                }
                            }
                        });
                        if let Some(path) = r.response.dnd_release_payload::<String>() {
                            if path.ends_with(".rmat") {
                                mat_change = Some(Some(path.to_string()));
                            }
                        }
                        if ui.small_button(icons::ADD).on_hover_text("Make a new material file in materials/ and use it here.").clicked() {
                            new_material = true;
                        }
                        if mat_cur.is_some() && ui.small_button(icons::RENAME).on_hover_text("Edit this material (Material editor with a live preview).").clicked() {
                            edit_material = true;
                        }
                    },
                );
                if a == RowAction::Reset {
                    mat_change = Some(None);
                }
                if let Some(t) = &mat_maps {
                    ui.label(RichText::new(t).small().color(theme::text_dim())).on_hover_text("PBR texture slots of this material (color, normal, metallic-roughness, occlusion, emission). Edit them with the pencil button (Material editor).");
                }
            });
        }
        NodeKind::Camera { fov, near, far, current } => {
            let NodeKind::Camera { fov: dfov, near: dnear, far: dfar, .. } = defaults else { return };
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "camera", "Camera", &filter, |ui| {
                let mut deg = fov.to_degrees() as f64;
                let a = rows.row(ui, "Field of View", "How wide the camera sees, in degrees (bigger = wider).", Some(PropValue::Num(deg)), (*fov - dfov).abs() > 1e-4, |ui| {
                    let r = props::slider(ui, &mut deg, NumSpec::new(Unit::Degrees, 0.5).range(10.0, 150.0).decimals(1), 0.0);
                    if r.changed() {
                        *fov = (deg as f32).to_radians();
                        k = Some(r.id.value());
                    }
                });
                num_reset(a, fov, dfov, &mut k, |v| (v as f32).to_radians());
                let mut v = *near as f64;
                let a = rows.row(ui, "Near", "Things closer than this are not drawn (meters).", Some(PropValue::Num(v)), *near != dnear, |ui| {
                    let r = props::num_field(ui, &mut v, NumSpec::new(Unit::Meters, 0.01).range(0.001, 10.0), 90.0);
                    if r.changed() {
                        *near = v as f32;
                        k = Some(r.id.value());
                    }
                });
                num_reset(a, near, dnear, &mut k, |v| v as f32);
                let mut v = *far as f64;
                let a = rows.row(ui, "Far", "Things farther than this are not drawn (meters).", Some(PropValue::Num(v)), *far != dfar, |ui| {
                    let r = props::num_field(ui, &mut v, NumSpec::new(Unit::Meters, 1.0).range(1.0, 100000.0), 90.0);
                    if r.changed() {
                        *far = v as f32;
                        k = Some(r.id.value());
                    }
                });
                num_reset(a, far, dfar, &mut k, |v| v as f32);
                rows.row(ui, "Current", "The game is seen through the current camera. Only one camera can be current.", Some(PropValue::Bool(*current)), false, |ui| {
                    let r = ui.checkbox(current, "");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
            });
        }
        NodeKind::Light { color, intensity, range, shadow } => {
            let omni = *range > 0.0;
            let (dcolor, dint, drange) = match defaults {
                NodeKind::Light { color, intensity, range, .. } => (color, intensity, range),
                _ => (Vec3::ONE, 1.0, 5.0),
            };
            let color_v = *color;
            section(ui, type_name, "light", "Light", &filter, |ui| {
                color_row(app, ui, ColorTarget::Node(id), "Color", "The color of the light.", v3(color_v), v3(dcolor), false, &[]);
                let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
                let mut v = *intensity as f64;
                let a = rows.row(ui, "Energy", "How strong the light is.", Some(PropValue::Num(v)), *intensity != dint, |ui| {
                    let r = props::slider(ui, &mut v, NumSpec::new(Unit::None, 0.01).range(0.0, 4.0).decimals(2), 0.0);
                    if r.changed() {
                        *intensity = v as f32;
                        k = Some(r.id.value());
                    }
                });
                num_reset(a, intensity, dint, &mut k, |v| v as f32);
                if omni {
                    let mut v = *range as f64;
                    let a = rows.row(ui, "Range", "How far the light reaches, in meters.", Some(PropValue::Num(v)), *range != drange, |ui| {
                        let r = props::num_field(ui, &mut v, NumSpec::new(Unit::Meters, 0.1).range(0.1, 1000.0), 90.0);
                        if r.changed() {
                            *range = v as f32;
                            k = Some(r.id.value());
                        }
                    });
                    num_reset(a, range, drange, &mut k, |v| v as f32);
                }
                let tip = if omni {
                    "Things cast shadows in this light all around it (GPU renderer: up to 16 shadow maps for the omni and spot lights nearest the camera; an omni light takes 6 of them)."
                } else {
                    "Things cast shadows in this sun's light (up to 40 m from the camera). Costs some speed on the software renderer."
                };
                let a = rows.row(ui, "Shadow", tip, None, *shadow, |ui| {
                    let r = ui.checkbox(shadow, "");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
                if a == RowAction::Reset {
                    *shadow = false;
                    k = Some(2);
                }
            });
        }
        NodeKind::Sprite3D { pixel_size, color, billboard, sheet, .. } => {
            let tex_path = app.scene.sprite3d_texture_path(id);
            let pngs: Vec<String> = app.files.iter().filter(|f| !f.is_dir() && f.rel.to_ascii_lowercase().ends_with(".png")).map(|f| f.rel.clone()).collect();
            let color_v = *color;
            section(ui, type_name, "sprite3d", "Sprite3D", &filter, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Texture").on_hover_text("The image shown (PNG). Drop a PNG here.");
                    let r = egui::ComboBox::from_id_salt("sprite3d_tex").width(170.0).selected_text(tex_path.clone().unwrap_or_else(|| "(none)".into())).show_ui(ui, |ui| {
                        if ui.selectable_label(tex_path.is_none(), "(none)").clicked() {
                            ui_tex_change = Some(None);
                        }
                        for p in &pngs {
                            if ui.selectable_label(tex_path.as_deref() == Some(p.as_str()), p.as_str()).clicked() {
                                ui_tex_change = Some(Some(p.clone()));
                            }
                        }
                    });
                    if let Some(path) = r.response.dnd_release_payload::<String>() {
                        if path.to_ascii_lowercase().ends_with(".png") {
                            ui_tex_change = Some(Some(path.to_string()));
                        }
                    }
                });
                color_row(app, ui, ColorTarget::Node(id), "Modulate", "Multiplies the image's colors.", v3(color_v), v3(Vec3::ONE), false, &[]);
                let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
                let mut v = *pixel_size as f64;
                let a = rows.row(ui, "Pixel Size", "Meters per image pixel (0.01: a 100 px image is 1 m wide).", Some(PropValue::Num(v)), *pixel_size != 0.01, |ui| {
                    let r = props::num_field(ui, &mut v, NumSpec::new(Unit::Meters, 0.0005).range(0.00001, 10.0).decimals(4), 90.0);
                    if r.changed() {
                        *pixel_size = v as f32;
                        k = Some(r.id.value());
                    }
                });
                num_reset(a, pixel_size, 0.01, &mut k, |v| (v as f32).max(0.00001));
                let r = ui.checkbox(billboard, "Billboard").on_hover_text("Always turns to face the camera.");
                if r.changed() {
                    k = Some(r.id.value());
                }
                for (label, val, tip) in [("H Frames", &mut sheet.hframes, "Frames across the image (a sprite sheet)."), ("V Frames", &mut sheet.vframes, "Frames down the image.")] {
                    ui.horizontal(|ui| {
                        ui.label(label);
                        let r = ui.add(egui::DragValue::new(val).speed(0.05).range(1..=256)).on_hover_text(tip);
                        if r.changed() {
                            k = Some(r.id.value());
                        }
                    });
                }
                let max = sheet.hframes.saturating_mul(sheet.vframes).saturating_sub(1);
                ui.horizontal(|ui| {
                    ui.label("Frame");
                    let r = ui.add(egui::DragValue::new(&mut sheet.frame).speed(0.05).range(0..=max));
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
                let r = ui.checkbox(&mut sheet.flip_h, "Flip H");
                if r.changed() {
                    k = Some(r.id.value());
                }
            });
        }
        NodeKind::Decal { size, color, sheet, .. } => {
            let tex_path = app.scene.sprite3d_texture_path(id);
            let pngs: Vec<String> = app.files.iter().filter(|f| !f.is_dir() && f.rel.to_ascii_lowercase().ends_with(".png")).map(|f| f.rel.clone()).collect();
            let color_v = *color;
            section(ui, type_name, "decal", "Decal", &filter, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Texture").on_hover_text("The image laid on the surface (PNG). Drop a PNG here.");
                    let r = egui::ComboBox::from_id_salt("decal_tex").width(170.0).selected_text(tex_path.clone().unwrap_or_else(|| "(none)".into())).show_ui(ui, |ui| {
                        if ui.selectable_label(tex_path.is_none(), "(none)").clicked() {
                            ui_tex_change = Some(None);
                        }
                        for p in &pngs {
                            if ui.selectable_label(tex_path.as_deref() == Some(p.as_str()), p.as_str()).clicked() {
                                ui_tex_change = Some(Some(p.clone()));
                            }
                        }
                    });
                    if let Some(path) = r.response.dnd_release_payload::<String>() {
                        if path.to_ascii_lowercase().ends_with(".png") {
                            ui_tex_change = Some(Some(path.to_string()));
                        }
                    }
                });
                color_row(app, ui, ColorTarget::Node(id), "Modulate", "Multiplies the image's colors.", v3(color_v), v3(Vec3::ONE), false, &[]);
                ui.horizontal(|ui| {
                    ui.label("Size (m)").on_hover_text("Width (X) and length (Z) on the surface.");
                    for v in [&mut size.x, &mut size.y] {
                        let r = ui.add(egui::DragValue::new(v).speed(0.02).range(0.001..=1000.0).max_decimals(3));
                        if r.changed() {
                            k = Some(r.id.value());
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Opacity").on_hover_text("How see-through the whole decal is. The image's own transparent pixels are cut out.");
                    let r = ui.add(egui::Slider::new(&mut sheet.opacity, 0.0..=1.0));
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
                for (label, val) in [("H Frames", &mut sheet.hframes), ("V Frames", &mut sheet.vframes)] {
                    ui.horizontal(|ui| {
                        ui.label(label);
                        let r = ui.add(egui::DragValue::new(val).speed(0.05).range(1..=256));
                        if r.changed() {
                            k = Some(r.id.value());
                        }
                    });
                }
                let max = sheet.hframes.saturating_mul(sheet.vframes).saturating_sub(1);
                ui.horizontal(|ui| {
                    ui.label("Frame");
                    let r = ui.add(egui::DragValue::new(&mut sheet.frame).speed(0.05).range(0..=max));
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
            });
        }
        NodeKind::Ragdoll { mass, thickness } => {
            let ok = !app.scene.bones_for_attachment(id).is_empty();
            section(ui, type_name, "ragdoll", "Ragdoll3D", &filter, |ui| {
                if !ok {
                    ui.colored_label(theme::warning(), "Put this node under an animated (skinned) MeshInstance3D.");
                }
                ui.horizontal(|ui| {
                    ui.label("Mass (kg)").on_hover_text("Of the whole body; each bone gets a share by its length.");
                    let r = ui.add(egui::DragValue::new(mass).speed(0.5).range(0.1..=10000.0));
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Thickness").on_hover_text("How thick the bones' capsules are (1: about a third of each bone's length, 4–14 cm).");
                    let r = ui.add(egui::DragValue::new(thickness).speed(0.01).range(0.1..=5.0));
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
                ui.label(egui::RichText::new("Scripts: start_simulation(), stop_simulation(), is_simulating(), apply_impulse(Vec3).").small().color(theme::text_dim()));
            });
        }
        NodeKind::MultiMesh { count, extent, seed, scale_min, scale_max, random_yaw, thin_start, thin_end } => {
            let templates = app.scene.tree.children(id).filter(|c| matches!(app.scene.kind_of(*c), Some(NodeKind::MeshInstance { .. }))).count();
            section(ui, type_name, "multimesh", "MultiMeshInstance3D", &filter, |ui| {
                if templates == 0 {
                    ui.colored_label(theme::warning(), "Add a MeshInstance3D under this node: it is what gets repeated.");
                }
                let row = |ui: &mut egui::Ui, label: &str, tip: &str, w: egui::DragValue| -> Option<u64> {
                    ui.horizontal(|ui| {
                        ui.label(label).on_hover_text(tip);
                        let r = ui.add(w);
                        r.changed().then(|| r.id.value())
                    })
                    .inner
                };
                if let Some(x) = row(ui, "Count", "How many copies (of each child mesh).", egui::DragValue::new(count).speed(1.0).range(0..=rail_scene::MAX_MULTIMESH)) {
                    k = Some(x);
                }
                ui.label("Area (half size, m)").on_hover_text("Copies are scattered from -x..x, -y..y, -z..z around the node. Y 0: all on the node's ground.");
                ui.horizontal(|ui| {
                    for v in [&mut extent.x, &mut extent.y, &mut extent.z] {
                        let r = ui.add(egui::DragValue::new(v).speed(0.1).range(0.0..=10000.0).max_decimals(2));
                        if r.changed() {
                            k = Some(r.id.value());
                        }
                    }
                });
                if let Some(x) = row(ui, "Seed", "Another number gives other places.", egui::DragValue::new(seed).speed(1.0)) {
                    k = Some(x);
                }
                if let Some(x) = row(ui, "Scale Min", "Smallest size of a copy.", egui::DragValue::new(scale_min).speed(0.01).range(0.001..=100.0)) {
                    k = Some(x);
                }
                if let Some(x) = row(ui, "Scale Max", "Largest size of a copy.", egui::DragValue::new(scale_max).speed(0.01).range(0.001..=100.0)) {
                    k = Some(x);
                }
                if *scale_max < *scale_min {
                    *scale_max = *scale_min;
                }
                let r = ui.checkbox(random_yaw, "Random Turn").on_hover_text("Each copy turned a random amount round Y.");
                if r.changed() {
                    k = Some(r.id.value());
                }
                if let Some(x) = row(ui, "Thin From (m)", "Copies start thinning out this far from the camera.", egui::DragValue::new(thin_start).speed(0.5).range(0.0..=10000.0)) {
                    k = Some(x);
                }
                if let Some(x) = row(ui, "Thin To (m)", "No copies past this distance from the camera. 0: never thin out.", egui::DragValue::new(thin_end).speed(0.5).range(0.0..=10000.0)) {
                    k = Some(x);
                }
                if *thin_end > 0.0 && *thin_end < *thin_start {
                    *thin_end = *thin_start;
                }
            });
        }
        NodeKind::Path3D { closed } => {
            let mut pts = rail_scene::path::parse_points(app.scene.tree.text(id));
            let before = pts.clone();
            let len = rail_scene::BakedPath::new(&pts, *closed).length();
            section(ui, type_name, "path3d", "Path3D", &filter, |ui| {
                let r = ui.checkbox(closed, "Closed").on_hover_text("Join the last point back to the first (a loop).");
                if r.changed() {
                    k = Some(r.id.value());
                }
                ui.label(format!("Length: {len:.2} m"));
                ui.label("Points (in the node's space)").on_hover_text("The line goes smoothly through every point, in order.");
                let mut remove = None;
                let mut insert = None;
                for (i, p) in pts.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(format!("{i}"));
                        for v in [&mut p.x, &mut p.y, &mut p.z] {
                            ui.add(egui::DragValue::new(v).speed(0.05).max_decimals(3));
                        }
                        if ui.small_button("+").on_hover_text("Add a point after this one").clicked() {
                            insert = Some(i);
                        }
                        if ui.small_button(icons::DELETE).on_hover_text("Remove this point").clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = insert {
                    // Halfway to the next point; after the last one, one
                    // more step the same way (2 m along -Z for a single one).
                    let a = pts[i];
                    let p = match (pts.get(i + 1), i.checked_sub(1).map(|j| pts[j])) {
                        (Some(&b), _) => (a + b) * 0.5,
                        (None, Some(prev)) => a + (a - prev),
                        (None, None) => a + Vec3::new(0.0, 0.0, -2.0),
                    };
                    pts.insert(i + 1, p);
                }
                if let Some(i) = remove {
                    pts.remove(i);
                }
                if pts.is_empty() && ui.button(format!("{} Add Point", icons::ADD)).clicked() {
                    pts.push(Vec3::ZERO);
                }
            });
            if pts != before {
                app.scene.label_next("Edit Path");
                let key = app.scene.fresh_key();
                app.scene.set_text(id, &rail_scene::path::points_text(&pts), key);
                app.scene.end_change();
            }
        }
        NodeKind::PathFollow3D { progress, looping, rotate } => {
            let len = app.scene.tree.get(id).and_then(|n| n.parent()).and_then(|p| rail_scene::baked_path(&app.scene.tree, p));
            section(ui, type_name, "pathfollow3d", "PathFollow3D", &filter, |ui| {
                match &len {
                    Some(b) => {
                        ui.label(format!("Path length: {:.2} m", b.length()));
                    }
                    None => {
                        ui.colored_label(theme::warning(), "Put this node under a Path3D.");
                    }
                }
                let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
                let mut v = *progress as f64;
                let a = rows.row(ui, "Progress", "How far along the path, in meters (scripts: progress; progress_ratio is 0 to 1).", Some(PropValue::Num(v)), *progress != 0.0, |ui| {
                    let r = props::num_field(ui, &mut v, NumSpec::new(Unit::Meters, 0.05).range(-1.0e6, 1.0e6), 90.0);
                    if r.changed() {
                        *progress = v as f32;
                        k = Some(r.id.value());
                    }
                });
                num_reset(a, progress, 0.0, &mut k, |v| v as f32);
                if let Some(b) = &len {
                    let mut ratio = if b.length() > 0.0 { (*progress / b.length()).clamp(0.0, 1.0) } else { 0.0 };
                    let r = ui.add(egui::Slider::new(&mut ratio, 0.0..=1.0).text("Ratio"));
                    if r.changed() {
                        *progress = ratio * b.length();
                        k = Some(r.id.value());
                    }
                }
                let r = ui.checkbox(looping, "Loop").on_hover_text("Past the end it starts again from the start.");
                if r.changed() {
                    k = Some(r.id.value());
                }
                let r = ui.checkbox(rotate, "Rotate").on_hover_text("Turn so -Z points along the path.");
                if r.changed() {
                    k = Some(r.id.value());
                }
            });
        }
        NodeKind::Label3D { font_size, pixel_size, color, billboard } => {
            let color_v = *color;
            let mut text = app.scene.tree.text(id).to_string();
            let mut text_changed = false;
            section(ui, type_name, "label3d", "Label3D", &filter, |ui| {
                ui.label("Text");
                if ui.add(egui::TextEdit::multiline(&mut text).desired_rows(2).desired_width(f32::INFINITY)).changed() {
                    text_changed = true;
                }
                color_row(app, ui, ColorTarget::Node(id), "Color", "The color of the letters (they are not lit).", v3(color_v), v3(Vec3::ONE), false, &[]);
                let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
                let mut v = *font_size as f64;
                let a = rows.row(ui, "Font Size", "Height of the letters in pixels (with Pixel Size: in meters).", Some(PropValue::Num(v)), *font_size != 32.0, |ui| {
                    let r = props::num_field(ui, &mut v, NumSpec::new(Unit::Pixels, 1.0).range(1.0, 1024.0), 90.0);
                    if r.changed() {
                        *font_size = v as f32;
                        k = Some(r.id.value());
                    }
                });
                num_reset(a, font_size, 32.0, &mut k, |v| (v as f32).max(1.0));
                let mut v = *pixel_size as f64;
                let a = rows.row(ui, "Pixel Size", "Meters per pixel (0.005: 32 px letters are 16 cm tall).", Some(PropValue::Num(v)), *pixel_size != 0.005, |ui| {
                    let r = props::num_field(ui, &mut v, NumSpec::new(Unit::Meters, 0.0005).range(0.00001, 10.0).decimals(4), 90.0);
                    if r.changed() {
                        *pixel_size = v as f32;
                        k = Some(r.id.value());
                    }
                });
                num_reset(a, pixel_size, 0.005, &mut k, |v| (v as f32).max(0.00001));
                let r = ui.checkbox(billboard, "Billboard").on_hover_text("Always turns to face the camera.");
                if r.changed() {
                    k = Some(r.id.value());
                }
            });
            if text_changed {
                app.scene.label_next("Change Text");
                let key = app.scene.fresh_key();
                app.scene.set_text(id, &text, key);
                app.scene.end_change();
            }
        }
        NodeKind::Timer { wait_time, one_shot, autostart } => {
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "timer", "Timer", &filter, |ui| {
                let mut v = *wait_time as f64;
                let a = rows.row(ui, "Wait Time", "Seconds until timeout().", Some(PropValue::Num(v)), *wait_time != 1.0, |ui| {
                    let r = props::num_field(ui, &mut v, NumSpec::new(Unit::None, 0.05).range(0.001, 100000.0), 90.0);
                    if r.changed() {
                        *wait_time = v as f32;
                        k = Some(r.id.value());
                    }
                });
                num_reset(a, wait_time, 1.0, &mut k, |v| v as f32);
                let r = ui.checkbox(one_shot, "One Shot").on_hover_text("Stops after the first timeout() (else it starts again).");
                if r.changed() {
                    k = Some(r.id.value());
                }
                let r = ui.checkbox(autostart, "Autostart").on_hover_text("Starts by itself when the scene starts.");
                if r.changed() {
                    k = Some(r.id.value());
                }
            });
        }
        NodeKind::SpotLight { color, intensity, range, angle, shadow } => {
            let (dcolor, dint, drange, dangle) = match defaults {
                NodeKind::SpotLight { color, intensity, range, angle, .. } => (color, intensity, range, angle),
                _ => (Vec3::ONE, 1.0, 8.0, 30.0),
            };
            let color_v = *color;
            section(ui, type_name, "light", "Light", &filter, |ui| {
                color_row(app, ui, ColorTarget::Node(id), "Color", "The color of the light.", v3(color_v), v3(dcolor), false, &[]);
                let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
                let mut v = *intensity as f64;
                let a = rows.row(ui, "Energy", "How strong the light is.", Some(PropValue::Num(v)), *intensity != dint, |ui| {
                    let r = props::slider(ui, &mut v, NumSpec::new(Unit::None, 0.01).range(0.0, 8.0).decimals(2), 0.0);
                    if r.changed() {
                        *intensity = v as f32;
                        k = Some(r.id.value());
                    }
                });
                num_reset(a, intensity, dint, &mut k, |v| v as f32);
                let mut v = *range as f64;
                let a = rows.row(ui, "Range", "How far the light reaches, in meters.", Some(PropValue::Num(v)), *range != drange, |ui| {
                    let r = props::num_field(ui, &mut v, NumSpec::new(Unit::Meters, 0.1).range(0.1, 1000.0), 90.0);
                    if r.changed() {
                        *range = v as f32;
                        k = Some(r.id.value());
                    }
                });
                num_reset(a, range, drange, &mut k, |v| v as f32);
                let mut v = *angle as f64;
                let a = rows.row(ui, "Angle", "Half the opening of the cone, in degrees (the light points along -Z).", Some(PropValue::Num(v)), *angle != dangle, |ui| {
                    let r = props::slider(ui, &mut v, NumSpec::new(Unit::None, 0.5).range(1.0, 89.0).decimals(1), 0.0);
                    if r.changed() {
                        *angle = v as f32;
                        k = Some(r.id.value());
                    }
                });
                num_reset(a, angle, dangle, &mut k, |v| v as f32);
                let r = ui.checkbox(shadow, "Shadow").on_hover_text("Things in the cone cast shadows (GPU renderer and GPU view; 16 shadow maps go to the nearest omni and spot lights with shadows: a spot takes 1, an omni 6).");
                if r.changed() {
                    k = Some(r.id.value());
                }
            });
        }
        NodeKind::WorldEnvironment { sky, energy, look } => {
            let pano = app.scene.sky_panorama_path(id);
            let lut_path = app.scene.grade_lut_path(id);
            let pngs: Vec<String> = app.files.iter().filter(|f| !f.is_dir() && f.rel.to_ascii_lowercase().ends_with(".png")).map(|f| f.rel.clone()).collect();
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "environment", "Sky", &filter, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Sky");
                    let grad = matches!(sky, rail_scene::Sky::Gradient { .. });
                    if ui.selectable_label(grad, "Gradient").on_hover_text("Colors from the top down to the horizon and the ground, with the sun.").clicked() && !grad {
                        sky_change = Some(None);
                    }
                    let r = egui::ComboBox::from_id_salt("sky_panorama").width(150.0).selected_text(pano.clone().unwrap_or_else(|| "Panorama…".into())).show_ui(ui, |ui| {
                        if pngs.is_empty() {
                            ui.label("No .png files in the project.");
                        }
                        for p in &pngs {
                            if ui.selectable_label(pano.as_deref() == Some(p.as_str()), p.as_str()).clicked() {
                                sky_change = Some(Some(p.clone()));
                            }
                        }
                    });
                    let resp = r.response.on_hover_text("An image all around the world (equirectangular, twice as wide as high). Drop a PNG here.");
                    if let Some(path) = resp.dnd_release_payload::<String>() {
                        if path.to_ascii_lowercase().ends_with(".png") {
                            sky_change = Some(Some(path.to_string()));
                        }
                    }
                });
                if let rail_scene::Sky::Gradient { top, horizon, ground, sun_size } = sky {
                    for (label, tip, c) in [("Top", "The sky straight up.", top), ("Horizon", "The sky at the horizon (far things fade into it).", horizon), ("Ground", "Below the horizon.", ground)] {
                        ui.horizontal(|ui| {
                            ui.label(label).on_hover_text(tip);
                            let mut a = [c.x, c.y, c.z];
                            let r = ui.color_edit_button_rgb(&mut a);
                            if r.changed() {
                                *c = Vec3::new(a[0], a[1], a[2]);
                                k = Some(r.id.value());
                            }
                        });
                    }
                    let mut v = *sun_size as f64;
                    let a = rows.row(ui, "Sun Size", "The sun's disk, in degrees (0 = none). It is where the DirectionalLight3D shines from.", Some(PropValue::Num(v)), (*sun_size - 2.0).abs() > 1e-4, |ui| {
                        let r = props::num_field(ui, &mut v, NumSpec::new(Unit::Degrees, 0.1).range(0.0, 45.0).decimals(1), 90.0);
                        if r.changed() {
                            *sun_size = v as f32;
                            k = Some(r.id.value());
                        }
                    });
                    num_reset(a, sun_size, 2.0, &mut k, |v| (v as f32).clamp(0.0, 45.0));
                }
                let mut v = *energy as f64;
                let a = rows.row(ui, "Energy", "How bright the sky is.", Some(PropValue::Num(v)), (*energy - 1.0).abs() > 1e-4, |ui| {
                    let r = props::slider(ui, &mut v, NumSpec::new(Unit::None, 0.01).range(0.0, 4.0).decimals(2), 0.0);
                    if r.changed() {
                        *energy = v as f32;
                        k = Some(r.id.value());
                    }
                });
                num_reset(a, energy, 1.0, &mut k, |v| (v as f32).max(0.0));
            });
            look_section(ui, type_name, &mut rows, &filter, look, &mut k);
            grade_section(ui, type_name, &mut rows, &filter, &mut look.grade, &mut k, &pngs, lut_path.as_deref(), &mut lut_change);
        }
        NodeKind::Area { half, mask } => {
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "area", "Area", &filter, |ui| {
                let size = *half * 2.0;
                let mut s = vec![size.x, size.y, size.z];
                let a = rows.row(ui, "Size", "Width, height and depth of the box, in meters.", Some(PropValue::Vec3([s[0], s[1], s[2]])), size != Vec3::splat(2.0), |ui| {
                    if let Some(x) = props::vec_fields(ui, &mut s, props::METERS, None) {
                        *half = Vec3::new(s[0].max(0.01), s[1].max(0.01), s[2].max(0.01)) * 0.5;
                        k = Some(x.value());
                    }
                });
                if a == RowAction::Reset {
                    *half = Vec3::ONE;
                    k = Some(1);
                }
                let a = rows.row(ui, "Layers", "Which layers this area watches (1 to 32). Click a number to turn it on or off.", Some(PropValue::Num(*mask as f64)), *mask != u32::MAX, |ui| {
                    if let Some(x) = props::layer_grid(ui, mask) {
                        k = Some(x.value());
                    }
                });
                if a == RowAction::Reset {
                    *mask = u32::MAX;
                    k = Some(2);
                }
                ui.label(RichText::new(format!("On: {}", rail_editor_model::props::layers_text(*mask))).color(theme::text_dim()));
            });
        }
        NodeKind::Sprite2D { size, color, sheet, .. } | NodeKind::AnimatedSprite2D { size, color, sheet, .. } => {
            let (dsize, dcolor) = match defaults {
                NodeKind::Sprite2D { size, color, .. } | NodeKind::AnimatedSprite2D { size, color, .. } => (size, color),
                _ => (*size, *color),
            };
            let animated = matches!(kind, NodeKind::AnimatedSprite2D { .. });
            let d = rail_scene::SpriteSheet::DEFAULT;
            let color_v = *color;
            let tex_path = app.scene.sprite_texture_path(id);
            let image = app.scene.sprite_image_size(id);
            let pngs: Vec<String> = app.files.iter().filter(|f| !f.is_dir() && f.rel.to_ascii_lowercase().ends_with(".png")).map(|f| f.rel.clone()).collect();
            section(ui, type_name, "sprite", "Sprite", &filter, |ui| {
                let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
                ui.horizontal(|ui| {
                    ui.label("Texture").on_hover_text("The image shown (PNG). Without one the sprite is a rectangle of its Size and Color. Drop a PNG here.");
                    let r = egui::ComboBox::from_id_salt("sprite_tex").width(170.0).selected_text(tex_path.clone().unwrap_or_else(|| "(none)".into())).show_ui(ui, |ui| {
                        if ui.selectable_label(tex_path.is_none(), "(none)").clicked() {
                            ui_tex_change = Some(None);
                        }
                        if pngs.is_empty() {
                            ui.label("No .png files in the project.");
                        }
                        for p in &pngs {
                            if ui.selectable_label(tex_path.as_deref() == Some(p.as_str()), p.as_str()).clicked() {
                                ui_tex_change = Some(Some(p.clone()));
                            }
                        }
                    });
                    if let Some(path) = r.response.dnd_release_payload::<String>() {
                        if path.to_ascii_lowercase().ends_with(".png") {
                            ui_tex_change = Some(Some(path.to_string()));
                        }
                    }
                });
                match image {
                    Some((w, h)) => {
                        let r = sheet.frame_rect(w, h);
                        ui.label(RichText::new(format!("Image {w} × {h} px; drawn at the frame's size, {} × {} px (scale the node to resize it).", r[2], r[3])).small().color(theme::text_dim()));
                    }
                    None => {
                        let mut sz = vec![size.x, size.y];
                        let a = rows.row(ui, "Size", "Width and height in pixels (without an image).", Some(PropValue::Vec2([sz[0], sz[1]])), *size != dsize, |ui| {
                            if let Some(x) = props::vec_fields(ui, &mut sz, props::PIXELS, None) {
                                size.x = sz[0].max(1.0);
                                size.y = sz[1].max(1.0);
                                k = Some(x.value());
                            }
                        });
                        if a == RowAction::Reset {
                            *size = dsize;
                            k = Some(1);
                        }
                    }
                }
                color_row(app, ui, ColorTarget::Node(id), "Color", "The color of the rectangle, or a tint over the image (white shows it as drawn).", v3(color_v), v3(dcolor), false, &[]);
                let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
                let mut v = sheet.opacity as f64;
                let a = rows.row(ui, "Opacity", "0 = invisible, 1 = solid. Scripts: opacity, or the alpha of color.", Some(PropValue::Num(v)), (sheet.opacity - d.opacity).abs() > 1e-4, |ui| {
                    let r = props::slider(ui, &mut v, NumSpec::new(Unit::None, 0.01).range(0.0, 1.0).decimals(2), 0.0);
                    if r.changed() {
                        sheet.opacity = v as f32;
                        k = Some(r.id.value());
                    }
                });
                num_reset(a, &mut sheet.opacity, d.opacity, &mut k, |v| (v as f32).clamp(0.0, 1.0));
                for (label, tip, flag, def) in [("Flip H", "Mirror the image left to right (a character turning around).", &mut sheet.flip_h, d.flip_h), ("Flip V", "Mirror the image top to bottom.", &mut sheet.flip_v, d.flip_v)] {
                    let a = rows.row(ui, label, tip, Some(PropValue::Bool(*flag)), *flag != def, |ui| {
                        let r = ui.checkbox(flag, "");
                        if r.changed() {
                            k = Some(r.id.value());
                        }
                    });
                    bool_row_action(a, flag, def, &mut k);
                }
            });
            if image.is_some() {
                section(ui, type_name, "sprite_sheet", if animated { "Sprite Sheet" } else { "Animation (sprite sheet)" }, &filter, |ui| {
                    let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
                    for (label, tip, field) in [("Hframes", "How many frames side by side in the image (columns).", &mut sheet.hframes), ("Vframes", "How many rows of frames the image has.", &mut sheet.vframes)] {
                        let mut v = *field as f64;
                        let changed = *field != 1;
                        let a = rows.row(ui, label, tip, Some(PropValue::Num(v)), changed, |ui| {
                            let r = props::num_field(ui, &mut v, NumSpec::new(Unit::None, 1.0).range(1.0, 256.0).decimals(0), 90.0);
                            if r.changed() {
                                *field = (v.round() as u16).clamp(1, 256);
                                k = Some(r.id.value());
                            }
                        });
                        match a {
                            RowAction::Reset => {
                                *field = 1;
                                k = Some(5);
                            }
                            RowAction::Paste(PropValue::Num(x)) => {
                                *field = (x.round() as u16).clamp(1, 256);
                                k = Some(6);
                            }
                            _ => {}
                        }
                    }
                    let last = sheet.frames() - 1;
                    sheet.frame = sheet.frame.min(last);
                    let mut v = sheet.frame as f64;
                    let a = rows.row(ui, "Frame", "The frame shown, counted from 0, left to right then down. Scripts: frame = 3 (frame += 1 loops).", Some(PropValue::Num(v)), sheet.frame != 0, |ui| {
                        let r = props::slider(ui, &mut v, NumSpec::new(Unit::None, 1.0).range(0.0, last as f64).decimals(0), 1.0);
                        if r.changed() {
                            sheet.frame = (v.round() as u16).min(last);
                            k = Some(r.id.value());
                        }
                    });
                    match a {
                        RowAction::Reset => {
                            sheet.frame = 0;
                            k = Some(7);
                        }
                        RowAction::Paste(PropValue::Num(x)) => {
                            sheet.frame = (x.max(0.0).round() as u16).min(last);
                            k = Some(8);
                        }
                        _ => {}
                    }
                    ui.label(RichText::new(format!("{} frames.", last + 1)).small().color(theme::text_dim()));
                });
            }
                    if let NodeKind::AnimatedSprite2D { playback, .. } = kind {
                playback_edit = playback;
                let file = app.scene.sprite_frames_path(id);
                let data = app.scene.sprite_frames_of(id);
                let files: Vec<String> = app.files.iter().filter(|f| !f.is_dir() && f.rel.to_ascii_lowercase().ends_with(".rframes")).map(|f| f.rel.clone()).collect();
                section(ui, type_name, "sprite_anims", "Animations", &filter, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Frames File").on_hover_text("The .rframes file that keeps the animations (several sprites can share one).");
                        egui::ComboBox::from_id_salt("sprite_frames_file").width(150.0).selected_text(file.clone().unwrap_or_else(|| "(none)".into())).show_ui(ui, |ui| {
                            if ui.selectable_label(file.is_none(), "(none)").clicked() {
                                frames_file = Some(None);
                            }
                            for f in &files {
                                if ui.selectable_label(file.as_deref() == Some(f.as_str()), f.as_str()).clicked() {
                                    frames_file = Some(Some(f.clone()));
                                }
                            }
                        });
                        if ui.button("New").on_hover_text("Make a new animations file for this sprite, with one animation over all its frames.").clicked() {
                            new_frames = true;
                        }
                    });
                    let Some(data) = data else {
                        ui.label(RichText::new("Press New to make the animations (set the image and its Hframes/Vframes first).").small().color(theme::text_dim()));
                        return;
                    };
                    let mut edited = (*data).clone();
                    let mut changed = false;
                    let mut remove = None;
                    egui::Grid::new("sprite_anim_grid").num_columns(5).spacing([6.0, 4.0]).show(ui, |ui| {
                        ui.label(RichText::new("Name").small());
                        ui.label(RichText::new("Frames").small()).on_hover_text("Frames of the sheet, from 0: \"0-3\" or \"0, 1, 2, 1\".");
                        ui.label(RichText::new("FPS").small());
                        ui.label(RichText::new("Loop").small());
                        ui.end_row();
                        for (i, a) in edited.anims.iter_mut().enumerate() {
                            if let Some(t) = commit_text(ui, ("sa_name", id, i), &a.name, 80.0) {
                                let t = t.trim().to_string();
                                if !t.is_empty() && !data.anims.iter().any(|o| o.name == t) {
                                    a.name = t;
                                    changed = true;
                                }
                            }
                            if let Some(t) = commit_text(ui, ("sa_frames", id, i), &rail_scene::sprite_anim::format_frame_list(&a.frames), 90.0) {
                                if let Ok(fr) = rail_scene::sprite_anim::parse_frame_list(&t) {
                                    a.frames = fr;
                                    changed = true;
                                }
                            }
                            let mut fps = a.fps;
                            if ui.add(egui::DragValue::new(&mut fps).range(0.0..=60.0).speed(0.2).max_decimals(1)).changed() {
                                a.fps = fps;
                                changed = true;
                            }
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut a.looping, "").changed() {
                                    changed = true;
                                }
                                if ui.small_button("✕").on_hover_text("Remove this animation").clicked() {
                                    remove = Some(i);
                                }
                            });
                            ui.end_row();
                        }
                    });
                    if let Some(i) = remove {
                        edited.anims.remove(i);
                        changed = true;
                    }
                    if ui.button("+ Add Animation").clicked() && edited.anims.len() < rail_scene::sprite_anim::MAX_SPRITE_ANIMS {
                        let mut n = edited.anims.len() + 1;
                        while edited.find(&format!("anim{n}")).is_some() {
                            n += 1;
                        }
                        edited.anims.push(rail_scene::SpriteAnim::new(&format!("anim{n}"), vec![0], 8.0, true));
                        changed = true;
                    }
                    if changed {
                        frames_save = Some(edited.clone());
                    }
                    ui.separator();
                    {
                        let p = &mut playback_edit;
                        ui.horizontal(|ui| {
                            ui.label("Autoplay").on_hover_text("Played when the game starts. Scripts: play(\"walk\"), stop(), pause(), animation, speed_scale.");
                            egui::ComboBox::from_id_salt("sprite_autoplay").width(120.0).selected_text(if p.autoplay.as_str().is_empty() { "(none)" } else { p.autoplay.as_str() }).show_ui(ui, |ui| {
                                if ui.selectable_label(p.autoplay.as_str().is_empty(), "(none)").clicked() {
                                    p.autoplay = rail_scene::Name::EMPTY;
                                    k = Some(9);
                                }
                                for a in &edited.anims {
                                    if ui.selectable_label(p.autoplay.as_str() == a.name, a.name.as_str()).clicked() {
                                        p.autoplay = rail_scene::Name::new(&a.name);
                                        k = Some(10);
                                    }
                                }
                            });
                        });
                        ui.horizontal(|ui| {
                            ui.label("Speed").on_hover_text("1 = the animations' own FPS.");
                            let mut v = p.speed;
                            if ui.add(egui::DragValue::new(&mut v).range(0.0..=10.0).speed(0.02).max_decimals(2)).changed() {
                                p.speed = v;
                                k = Some(23);
                            }
                        });
                    }
                    ui.checkbox(&mut app.view2d.anim_preview, "Preview in the 2D view").on_hover_text("Plays the autoplay animation (or the first) in the editor.");
                });
            }
        }
        NodeKind::Control { rect, widget } => {
            let parent_size = {
                let b = app.view2d.ui.parent_box(&app.scene, id);
                rail_math::Vec2::new(b.w, b.h)
            };
            let has_text = matches!(widget, Widget::Label { .. } | Widget::Button { .. } | Widget::LineEdit { .. } | Widget::CheckBox { .. } | Widget::OptionButton { .. });
            let in_container = app.scene.parent_of(id).and_then(|p| app.scene.kind_of(p)).is_some_and(|k| matches!(k, NodeKind::Control { widget, .. } if widget.is_container()));
            let pngs: Vec<String> = app.files.iter().filter(|f| !f.is_dir() && f.rel.to_ascii_lowercase().ends_with(".png")).map(|f| f.rel.clone()).collect();
            let tex_path = app.scene.ui_texture_path(id);
            let mut text = app.scene.text_of(id);
            if has_text {
                section(ui, type_name, "ui_text", "Text", &filter, |ui| {
                    let r = ui.add(egui::TextEdit::multiline(&mut text).desired_rows(2).desired_width(ui.available_width() - 8.0)).on_hover_text("The text shown. Scripts change it with .text = \"...\".");
                    if r.changed() {
                        text_change = Some((text.clone(), r.id.value()));
                    }
                });
            }
            section(ui, type_name, "ui_layout", "Layout", &filter, |ui| {
                if in_container {
                    ui.label(RichText::new("Placed by its container. Min Size and Expand still count.").color(theme::text_dim()));
                } else {
                    ui.horizontal(|ui| {
                        ui.label("Preset");
                        egui::ComboBox::from_id_salt("ui_preset").width(150.0).selected_text("Anchor to…").show_ui(ui, |ui| {
                            for p in rail_editor_model::ui_tools::PRESETS {
                                let r = ui.selectable_label(false, p);
                                if r.clicked() {
                                    *rect = rail_editor_model::ui_tools::apply_preset(rect, p, parent_size, 0.0);
                                    k = Some(r.id.value());
                                }
                            }
                        })
                        .response
                        .on_hover_text("Stick the control to an edge, a corner or the middle of its parent (keeps its size).");
                    });
                    let names = ["Left", "Top", "Right", "Bottom"];
                    egui::Grid::new("ui_anchor_grid").num_columns(5).spacing([6.0, 4.0]).show(ui, |ui| {
                        ui.label("").on_hover_text("");
                        for n in names {
                            ui.label(RichText::new(n).color(theme::text_dim()));
                        }
                        ui.end_row();
                        ui.label("Anchor").on_hover_text("Where each edge is tied to, as a fraction of the parent (0 = left/top, 1 = right/bottom).");
                        for a in rect.anchor.iter_mut() {
                            let r = ui.add(egui::DragValue::new(a).speed(0.01).range(0.0..=1.0).fixed_decimals(2));
                            if r.changed() {
                                k = Some(r.id.value());
                            }
                        }
                        ui.end_row();
                        ui.label("Offset").on_hover_text("Pixels from the anchor (design pixels, 1280×720 screen).");
                        for o in rect.offset.iter_mut() {
                            let r = ui.add(egui::DragValue::new(o).speed(1.0).fixed_decimals(0));
                            if r.changed() {
                                k = Some(r.id.value());
                            }
                        }
                        ui.end_row();
                    });
                }
                ui.horizontal(|ui| {
                    ui.label("Min Size").on_hover_text("The control is never smaller than this.");
                    let r = ui.add(egui::DragValue::new(&mut rect.min_size.x).speed(1.0).range(0.0..=4096.0).prefix("w "));
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                    let r = ui.add(egui::DragValue::new(&mut rect.min_size.y).speed(1.0).range(0.0..=4096.0).prefix("h "));
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                    let r = ui.checkbox(&mut rect.expand, "Expand").on_hover_text("In a VBox/HBox: take a share of the spare room.");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
            });
            // Show (and edit) the look with the theme applied; a style
            // field changed here becomes this control's own (an override).
            let shown = app.scene.styled_widget(id).unwrap_or(*widget);
            *widget = shown;
            let theme_cur = app.scene.theme_path_of(id);
            let inherited = if theme_cur.is_none() { app.scene.parent_of(id).and_then(|p| app.scene.theme_in_use(p)).map(|t| t.0) } else { None };
            let themes: Vec<String> = app.files.iter().filter(|f| !f.is_dir() && f.rel.to_ascii_lowercase().ends_with(".rtheme")).map(|f| f.rel.clone()).collect();
            section(ui, type_name, "ui_theme", "Theme", &filter, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Theme").on_hover_text("A .rtheme file: font and default colors and sizes for this control and the controls inside it. Drop one from the FileSystem here, or press + for a new one.");
                    let none = if inherited.is_some() { "(from parent)" } else { "(none)" };
                    let r = egui::ComboBox::from_id_salt("ui_theme_file").width(150.0).selected_text(theme_cur.clone().unwrap_or_else(|| none.into())).show_ui(ui, |ui| {
                        if ui.selectable_label(theme_cur.is_none(), none).clicked() {
                            theme_change = Some(None);
                        }
                        for t in &themes {
                            if ui.selectable_label(theme_cur.as_deref() == Some(t.as_str()), t.as_str()).clicked() {
                                theme_change = Some(Some(t.clone()));
                            }
                        }
                    });
                    if let Some(path) = r.response.dnd_release_payload::<String>() {
                        if path.to_ascii_lowercase().ends_with(".rtheme") {
                            theme_change = Some(Some(path.to_string()));
                        }
                    }
                    if ui.small_button(icons::ADD).on_hover_text("Make a new theme file in themes/ and use it here.").clicked() {
                        new_theme = true;
                    }
                    if let Some(t) = theme_cur.clone().or_else(|| inherited.clone()) {
                        if ui.small_button("Edit").on_hover_text(format!("Open {t} in the theme editor.")).clicked() {
                            edit_theme = Some(t);
                        }
                    }
                });
                if let Some(p) = &inherited {
                    ui.label(RichText::new(format!("Uses {p} from a control above.")).color(theme::text_dim()));
                }
                let own: Vec<(usize, &str)> = widget.style_fields().iter().enumerate().filter(|(i, _)| rect.overrides & (1 << i) != 0).map(|(i, f)| (i, *f)).collect();
                if !own.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Own values:").color(theme::text_dim())).on_hover_text("Fields set on this control; the theme doesn't change them. Press one to use the theme's value again.");
                        for (i, f) in own {
                            let r = ui.small_button(format!("{} ✕", f.replace('_', " "))).on_hover_text("Use the theme's value.");
                            if r.clicked() {
                                rect.overrides &= !(1u8 << i);
                                k = Some(r.id.value());
                            }
                        }
                    });
                }
            });
            let color = |ui: &mut egui::Ui, label: &str, c: &mut rail_math::Vec4, k: &mut Option<u64>| {
                ui.horizontal(|ui| {
                    ui.label(label);
                    let mut a = [c.x, c.y, c.z, c.w];
                    let r = ui.color_edit_button_rgba_unmultiplied(&mut a);
                    if r.changed() {
                        *c = rail_math::Vec4::new(a[0], a[1], a[2], a[3]);
                        *k = Some(r.id.value());
                    }
                });
            };
            let num = |ui: &mut egui::Ui, label: &str, v: &mut f32, lo: f32, hi: f32, k: &mut Option<u64>| {
                ui.horizontal(|ui| {
                    ui.label(label);
                    let r = ui.add(egui::DragValue::new(v).speed(0.5).range(lo..=hi));
                    if r.changed() {
                        *k = Some(r.id.value());
                    }
                });
            };
            let align = |ui: &mut egui::Ui, label: &str, id: &str, a: &mut UiAlign, names: [&str; 3], k: &mut Option<u64>| {
                ui.horizontal(|ui| {
                    ui.label(label);
                    for (v, n) in [UiAlign::Start, UiAlign::Center, UiAlign::End].into_iter().zip(names) {
                        let r = ui.selectable_label(*a == v, n);
                        if r.clicked() && *a != v {
                            *a = v;
                            *k = Some(r.id.value() ^ id.len() as u64);
                        }
                    }
                });
            };
            section(ui, type_name, "ui_widget", widget.type_name(), &filter, |ui| match widget {
                Widget::Control | Widget::Center => {
                    ui.label(RichText::new("No settings.").color(theme::text_dim()));
                }
                Widget::Panel { color: c, border, border_width, radius } => {
                    color(ui, "Color", c, &mut k);
                    color(ui, "Border", border, &mut k);
                    num(ui, "Border Width", border_width, 0.0, 64.0, &mut k);
                    num(ui, "Corner Radius", radius, 0.0, 256.0, &mut k);
                }
                Widget::Label { color: c, size, align: al, valign, wrap } => {
                    color(ui, "Color", c, &mut k);
                    num(ui, "Font Size", size, 4.0, 256.0, &mut k);
                    align(ui, "Align", "a", al, ["Left", "Center", "Right"], &mut k);
                    align(ui, "Vertical", "v", valign, ["Top", "Center", "Bottom"], &mut k);
                    let r = ui.checkbox(wrap, "Wrap words").on_hover_text("Break long text into lines that fit the width.");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                }
                Widget::Button { color: c, text_color, size, radius, disabled } => {
                    color(ui, "Color", c, &mut k);
                    color(ui, "Text Color", text_color, &mut k);
                    num(ui, "Font Size", size, 4.0, 256.0, &mut k);
                    num(ui, "Corner Radius", radius, 0.0, 256.0, &mut k);
                    let r = ui.checkbox(disabled, "Disabled").on_hover_text("Greyed out; can't be pressed.");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                }
                Widget::ProgressBar { value, max, fill, back, radius, show_text } => {
                    num(ui, "Value", value, -1e6, 1e6, &mut k);
                    num(ui, "Max", max, 0.0, 1e6, &mut k);
                    color(ui, "Fill", fill, &mut k);
                    color(ui, "Background", back, &mut k);
                    num(ui, "Corner Radius", radius, 0.0, 256.0, &mut k);
                    let r = ui.checkbox(show_text, "Show percent");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                }
                Widget::TextureRect { tint, stretch, .. } => {
                    ui.horizontal(|ui| {
                        ui.label("Image");
                        let r = egui::ComboBox::from_id_salt("ui_tex").width(160.0).selected_text(tex_path.clone().unwrap_or_else(|| "(none)".into())).show_ui(ui, |ui| {
                            if ui.selectable_label(tex_path.is_none(), "(none)").clicked() {
                                ui_tex_change = Some(None);
                            }
                            for p in &pngs {
                                if ui.selectable_label(tex_path.as_deref() == Some(p.as_str()), p.as_str()).clicked() {
                                    ui_tex_change = Some(Some(p.clone()));
                                }
                            }
                        });
                        if let Some(path) = r.response.dnd_release_payload::<String>() {
                            if path.to_ascii_lowercase().ends_with(".png") {
                                ui_tex_change = Some(Some(path.to_string()));
                            }
                        }
                    });
                    color(ui, "Tint", tint, &mut k);
                    ui.horizontal(|ui| {
                        ui.label("Stretch");
                        for (v, n, tip) in [(Stretch::Scale, "Scale", "Fill the box (may distort)."), (Stretch::Keep, "Keep", "Whole image, keeping its shape."), (Stretch::Cover, "Cover", "Fill the box, keeping its shape (edges cut)."), (Stretch::Tile, "Tile", "Repeat at its own size.")] {
                            let r = ui.selectable_label(*stretch == v, n).on_hover_text(tip);
                            if r.clicked() && *stretch != v {
                                *stretch = v;
                                k = Some(r.id.value());
                            }
                        }
                    });
                }
                Widget::LineEdit { color: c, text_color, size, radius, max_length, secret, editable } => {
                    color(ui, "Color", c, &mut k);
                    color(ui, "Text Color", text_color, &mut k);
                    num(ui, "Font Size", size, 4.0, 256.0, &mut k);
                    num(ui, "Corner Radius", radius, 0.0, 256.0, &mut k);
                    ui.horizontal(|ui| {
                        ui.label("Max Length");
                        let r = ui.add(egui::DragValue::new(max_length).speed(0.2).range(0..=10000)).on_hover_text("Most characters it takes (0: no limit).");
                        if r.changed() {
                            k = Some(r.id.value());
                        }
                    });
                    let r = ui.checkbox(secret, "Secret").on_hover_text("Shows * instead of the letters (passwords).");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                    let r = ui.checkbox(editable, "Editable").on_hover_text("People can type in it while the game runs.");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                }
                Widget::Slider { value, min, max, step, fill, back, .. } => {
                    num(ui, "Value", value, -1e6, 1e6, &mut k);
                    num(ui, "Min", min, -1e6, 1e6, &mut k);
                    num(ui, "Max", max, -1e6, 1e6, &mut k);
                    num(ui, "Step", step, 0.0, 1e6, &mut k);
                    color(ui, "Fill", fill, &mut k);
                    color(ui, "Background", back, &mut k);
                }
                Widget::CheckBox { checked, color: c, text_color, size, disabled } => {
                    let r = ui.checkbox(checked, "Checked");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                    color(ui, "Check Color", c, &mut k);
                    color(ui, "Text Color", text_color, &mut k);
                    num(ui, "Font Size", size, 4.0, 256.0, &mut k);
                    let r = ui.checkbox(disabled, "Disabled");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                }
                Widget::ScrollContainer { scroll, bar } => {
                    num(ui, "Scroll", scroll, 0.0, 1e6, &mut k);
                    color(ui, "Bar", bar, &mut k);
                    ui.label(RichText::new("Its children are stacked in one column and clipped to its box; the wheel scrolls them.").color(theme::text_dim()));
                }
                Widget::OptionButton { selected, color: c, text_color, size, radius } => {
                    ui.horizontal(|ui| {
                        ui.label("Selected");
                        let r = ui.add(egui::DragValue::new(selected).speed(0.1).range(-1..=999)).on_hover_text("The chosen item (its line in Text, from 0; -1: none).");
                        if r.changed() {
                            k = Some(r.id.value());
                        }
                    });
                    color(ui, "Color", c, &mut k);
                    color(ui, "Text Color", text_color, &mut k);
                    num(ui, "Font Size", size, 4.0, 256.0, &mut k);
                    num(ui, "Corner Radius", radius, 0.0, 256.0, &mut k);
                    ui.label(RichText::new("Items: one per line of Text.").color(theme::text_dim()));
                }
                Widget::VBox { separation, align: al } | Widget::HBox { separation, align: al } => {
                    num(ui, "Separation", separation, 0.0, 512.0, &mut k);
                    align(ui, "Align", "b", al, ["Start", "Center", "End"], &mut k);
                }
                Widget::Grid { columns, separation } => {
                    ui.horizontal(|ui| {
                        ui.label("Columns");
                        let r = ui.add(egui::DragValue::new(columns).speed(0.1).range(1..=64));
                        if r.changed() {
                            k = Some(r.id.value());
                        }
                    });
                    num(ui, "Separation X", &mut separation.x, 0.0, 512.0, &mut k);
                    num(ui, "Separation Y", &mut separation.y, 0.0, 512.0, &mut k);
                }
                Widget::Margin { margin } => {
                    for (v, n) in margin.iter_mut().zip(["Left", "Top", "Right", "Bottom"]) {
                        num(ui, n, v, 0.0, 1024.0, &mut k);
                    }
                }
            });
            rect.overrides |= rail_editor_model::ui_tools::changed_style_bits(&shown, widget);
        }
        NodeKind::AnimationTree { active, root_motion, .. } => {
            let bones = app.scene.bones_for_attachment(id);
            let cur = app.scene.graph_path_of(id);
            let (states, params, problem) = app.scene.graph_info(id);
            let files: Vec<String> = app.files.iter().filter(|f| !f.is_dir() && f.rel.to_ascii_lowercase().ends_with(".rtree")).map(|f| f.rel.clone()).collect();
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "anim_tree", "Animation Tree", &filter, |ui| {
                let a = rows.row(
                    ui,
                    "Tree",
                    "The tree file (.rtree): its animation files, blend spaces, layers and state machine. Drop one from the FileSystem here, or press + for a new one.",
                    Some(PropValue::Text(cur.clone().unwrap_or_default())),
                    cur.is_some(),
                    |ui| {
                        let r = egui::ComboBox::from_id_salt("anim_tree_file").width(150.0).selected_text(cur.clone().unwrap_or_else(|| "(none)".into())).show_ui(ui, |ui| {
                            if ui.selectable_label(cur.is_none(), "(none)").clicked() {
                                graph_change = Some(None);
                            }
                            for f in &files {
                                if ui.selectable_label(cur.as_deref() == Some(f.as_str()), f.as_str()).clicked() {
                                    graph_change = Some(Some(f.clone()));
                                }
                            }
                        });
                        if let Some(path) = r.response.dnd_release_payload::<String>() {
                            if path.to_ascii_lowercase().ends_with(".rtree") {
                                graph_change = Some(Some(path.to_string()));
                            }
                        }
                        if ui.small_button(icons::ADD).on_hover_text("Make a new tree file in animations/ and use it here.").clicked() {
                            new_graph = true;
                        }
                    },
                );
                if a == RowAction::Reset {
                    graph_change = Some(None);
                }
                let r = rows.row(ui, "Active", "Off: the tree stops moving the nodes.", None, !*active, |ui| {
                    let r = ui.checkbox(active, "");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
                if r == RowAction::Reset {
                    *active = true;
                    k = Some(1);
                }
                root_motion_rows(ui, &mut rows, root_motion, &bones, &mut k);
                if let Some(p) = &problem {
                    ui.label(RichText::new(p).color(theme::warning()));
                }
                if !states.is_empty() {
                    ui.label(RichText::new(format!("States: {}", states.join(", "))).color(theme::text_dim())).on_hover_text("Go to one from a script with travel(\"name\").");
                }
                if !params.is_empty() {
                    ui.label(RichText::new(format!("Parameters: {}", params.join(", "))).color(theme::text_dim())).on_hover_text("Set them from a script with set_param(\"name\", value).");
                }
                if ui.button(format!("{}  Open Graph", icons::ANIMATION)).on_hover_text("Edit the tree as a graph in the Animation tab at the bottom.").clicked() {
                    open_graph = true;
                }
            });
        }
        NodeKind::Animator { autoplay, speed, root_motion, .. } => {
            let bones = app.scene.bones_for_attachment(id);
            let paths = app.scene.anim_paths_of(id);
            let names = app.scene.clip_names_of(id);
            let previewing = app.scene.animator_preview().filter(|p| p.animator == id).map(|p| p.clip.clone());
            let candidates: Vec<String> = app
                .files
                .iter()
                .filter(|f| {
                    let l = f.rel.to_ascii_lowercase();
                    !f.is_dir() && (l.ends_with(".ranim") || l.ends_with(".glb") || l.ends_with(".gltf")) && !paths.contains(&f.rel)
                })
                .map(|f| f.rel.clone())
                .collect();
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "animation", "Animation", &filter, |ui| {
                rows.row(
                    ui,
                    "Animations",
                    "Files this Animator can play: .ranim animations and the clips inside .glb/.gltf models. Drop one from the FileSystem on Add, or press + for a new empty animation.",
                    None,
                    !paths.is_empty(),
                    |ui| {
                        ui.vertical(|ui| {
                            for (i, p) in paths.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    ui.label(p.as_str());
                                    if ui.small_button(icons::DELETE).on_hover_text("Remove this file from the Animator (the file stays).").clicked() {
                                        anim_change = Some(paths.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, x)| x.clone()).collect());
                                    }
                                });
                            }
                            ui.horizontal(|ui| {
                                let r = egui::ComboBox::from_id_salt("anim_add").width(140.0).selected_text("Add…").show_ui(ui, |ui| {
                                    if candidates.is_empty() {
                                        ui.label("No other .ranim / .glb files in the project.");
                                    }
                                    for c in &candidates {
                                        if ui.selectable_label(false, c.as_str()).clicked() {
                                            let mut v = paths.clone();
                                            v.push(c.clone());
                                            anim_change = Some(v);
                                        }
                                    }
                                });
                                if let Some(path) = r.response.dnd_release_payload::<String>() {
                                    let l = path.to_ascii_lowercase();
                                    if l.ends_with(".ranim") || l.ends_with(".glb") || l.ends_with(".gltf") {
                                        let mut v = paths.clone();
                                        v.push(path.to_string());
                                        anim_change = Some(v);
                                    }
                                }
                                if ui.small_button(icons::ADD).on_hover_text("Make a new empty animation file in animations/ and add it.").clicked() {
                                    new_anim = true;
                                }
                            });
                        });
                    },
                );
                if ui.button(format!("{}  Open Timeline", icons::ANIMATION)).on_hover_text("Edit this Animator's animations in the Animation tab at the bottom.").clicked() {
                    open_timeline = true;
                }
                // Play a clip in the editor (skinned models move too).
                if !names.is_empty() {
                    ui.horizontal(|ui| {
                        let shown = previewing.clone().unwrap_or_else(|| names[0].clone());
                        let mut pick = shown.clone();
                        egui::ComboBox::from_id_salt("anim_preview").width(120.0).selected_text(pick.as_str()).show_ui(ui, |ui| {
                            for n in &names {
                                ui.selectable_value(&mut pick, n.clone(), n.as_str());
                            }
                        });
                        if pick != shown {
                            // Picking a clip plays it.
                            anim_preview = Some(Some(pick));
                        } else if previewing.is_some() {
                            if ui.button(format!("{}  Stop", icons::STOP)).on_hover_text("Stop the preview; the scene shows its real values again.").clicked() {
                                anim_preview = Some(None);
                            }
                        } else if ui.button(format!("{}  Preview", icons::PLAY)).on_hover_text("Play this animation here in the editor (looping). Nothing in the scene changes; Stop puts everything back.").clicked() {
                            anim_preview = Some(Some(shown));
                        }
                    });
                }
                if !names.is_empty() {
                    ui.label(RichText::new(format!("Plays: {}", names.join(", "))).color(theme::text_dim())).on_hover_text("Animation names to use in scripts: get_node(\"Animator\").play(\"name\").");
                }
                let current = autoplay.as_str().to_string();
                let a = rows.row(ui, "Autoplay", "The animation that starts when the scene starts.", Some(PropValue::Text(current.clone())), !current.is_empty(), |ui| {
                    let text = if current.is_empty() { "(none)".to_string() } else { current.clone() };
                    egui::ComboBox::from_id_salt("anim_autoplay").width(140.0).selected_text(text).show_ui(ui, |ui| {
                        let r = ui.selectable_label(current.is_empty(), "(none)");
                        if r.clicked() {
                            *autoplay = Name::new("");
                            k = Some(r.id.value());
                        }
                        for n in &names {
                            let r = ui.selectable_label(current == *n, n.as_str());
                            if r.clicked() {
                                *autoplay = Name::new(n);
                                k = Some(r.id.value());
                            }
                        }
                    });
                });
                if a == RowAction::Reset {
                    *autoplay = Name::new("");
                    k = Some(1);
                }
                let mut v = *speed as f64;
                let a = rows.row(ui, "Speed", "Time scale: 2 = twice as fast, 0 = frozen.", Some(PropValue::Num(v)), (*speed - 1.0).abs() > 1e-4, |ui| {
                    let r = props::num_field(ui, &mut v, NumSpec::new(Unit::None, 0.01).range(0.0, 100.0), 90.0);
                    if r.changed() {
                        *speed = v as f32;
                        k = Some(r.id.value());
                    }
                });
                num_reset(a, speed, 1.0, &mut k, |v| (v as f32).max(0.0));
                root_motion_rows(ui, &mut rows, root_motion, &bones, &mut k);
            });
        }
        NodeKind::AudioSource { space, volume_db, pitch, autoplay, looping, bus, unit_size, max_distance, .. } => {
            let cur = app.scene.audio_path_of(id);
            let files: Vec<String> = app.files.iter().filter(|f| !f.is_dir() && rail_editor_model::audio::is_sound_file(&f.rel)).map(|f| f.rel.clone()).collect();
            let buses = app.scene.bus_names();
            let (d_unit, d_max) = match space.new_source() {
                NodeKind::AudioSource { unit_size, max_distance, .. } => (unit_size, max_distance),
                _ => (10.0, 0.0),
            };
            let preview_on = if app.audio.preview.is_playing() { app.audio.preview.playing.clone() } else { None };
            let flat = *space == rail_scene::AudioSpace::Flat;
            let dist_unit = if *space == rail_scene::AudioSpace::TwoD { Unit::Pixels } else { Unit::Meters };
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "audio", "Audio", &filter, |ui| {
                let a = rows.row(ui, "Stream", "The sound file (.wav or .ogg). Drop one from the FileSystem here. OGG files are decoded while they play (good for music).", Some(PropValue::Text(cur.clone().unwrap_or_default())), cur.is_some(), |ui| {
                    let r = egui::ComboBox::from_id_salt("audio_stream").width(170.0).selected_text(cur.clone().unwrap_or_else(|| "(none)".into())).show_ui(ui, |ui| {
                        if ui.selectable_label(cur.is_none(), "(none)").clicked() {
                            audio_change = Some(None);
                        }
                        if files.is_empty() {
                            ui.label("No .wav or .ogg files in the project. Drop some on the editor window.");
                        }
                        for f in &files {
                            if ui.selectable_label(cur.as_deref() == Some(f.as_str()), f.as_str()).clicked() {
                                audio_change = Some(Some(f.clone()));
                            }
                        }
                    });
                    if let Some(path) = r.response.dnd_release_payload::<String>() {
                        if rail_editor_model::audio::is_sound_file(&path) {
                            audio_change = Some(Some(path.to_string()));
                        }
                    }
                });
                if a == RowAction::Reset {
                    audio_change = Some(None);
                }
                let mut v = *volume_db as f64;
                let a = rows.row(ui, "Volume dB", "Loudness in decibels: 0 = as recorded, -6 = half, -80 = silent, +6 = twice as loud.", Some(PropValue::Num(v)), *volume_db != 0.0, |ui| {
                    let r = props::num_field(ui, &mut v, NumSpec::new(Unit::None, 0.1).range(-80.0, 24.0).decimals(1), 90.0);
                    if r.changed() {
                        *volume_db = v as f32;
                        k = Some(r.id.value());
                    }
                });
                num_reset(a, volume_db, 0.0, &mut k, |v| (v as f32).clamp(-80.0, 24.0));
                let mut p = *pitch as f64;
                let a = rows.row(ui, "Pitch Scale", "Speed and pitch: 2 = an octave higher and twice as fast, 0.5 = lower and slower.", Some(PropValue::Num(p)), (*pitch - 1.0).abs() > 1e-4, |ui| {
                    let r = props::num_field(ui, &mut p, NumSpec::new(Unit::None, 0.01).range(0.01, 16.0).decimals(2), 90.0);
                    if r.changed() {
                        *pitch = p as f32;
                        k = Some(r.id.value());
                    }
                });
                num_reset(a, pitch, 1.0, &mut k, |v| (v as f32).clamp(0.01, 16.0));
                let a = rows.row(ui, "Autoplay", "Start playing when the scene starts (or when the node is added).", None, *autoplay, |ui| {
                    let r = ui.checkbox(autoplay, "");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
                if a == RowAction::Reset {
                    *autoplay = false;
                    k = Some(1);
                }
                let a = rows.row(ui, "Loop", "Start again at the end (music, engine hum).", None, *looping, |ui| {
                    let r = ui.checkbox(looping, "");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
                if a == RowAction::Reset {
                    *looping = false;
                    k = Some(2);
                }
                let current = bus.as_str().to_string();
                let a = rows.row(ui, "Bus", "The mixer bus it plays on (default_bus_layout.rbus). Buses have their own volume and effects.", Some(PropValue::Text(current.clone())), current != "Master", |ui| {
                    egui::ComboBox::from_id_salt("audio_bus").width(140.0).selected_text(current.clone()).show_ui(ui, |ui| {
                        for b in &buses {
                            let r = ui.selectable_label(current == *b, b.as_str());
                            if r.clicked() {
                                *bus = Name::new(b);
                                k = Some(r.id.value());
                            }
                        }
                    });
                });
                if a == RowAction::Reset {
                    *bus = Name::new("Master");
                    k = Some(1);
                }
                if !buses.contains(&current) {
                    ui.label(RichText::new(format!("There is no bus '{current}': it plays on Master.")).color(theme::warning()));
                }
                if !flat {
                    let mut u = *unit_size as f64;
                    let a = rows.row(ui, "Unit Size", "Full volume within this distance; twice as far is half as loud.", Some(PropValue::Num(u)), (*unit_size - d_unit).abs() > 1e-4, |ui| {
                        let r = props::num_field(ui, &mut u, NumSpec::new(dist_unit, 0.1).range(0.001, 100000.0), 90.0);
                        if r.changed() {
                            *unit_size = u as f32;
                            k = Some(r.id.value());
                        }
                    });
                    num_reset(a, unit_size, d_unit, &mut k, |v| (v as f32).max(0.001));
                    let mut m = *max_distance as f64;
                    let a = rows.row(ui, "Max Distance", "Silent further away than this (0 = heard at any distance).", Some(PropValue::Num(m)), (*max_distance - d_max).abs() > 1e-4, |ui| {
                        let r = props::num_field(ui, &mut m, NumSpec::new(dist_unit, 1.0).range(0.0, 1000000.0), 90.0);
                        if r.changed() {
                            *max_distance = m as f32;
                            k = Some(r.id.value());
                        }
                    });
                    num_reset(a, max_distance, d_max, &mut k, |v| (v as f32).max(0.0));
                }
                if let Some(path) = &cur {
                    let on = preview_on.as_deref() == Some(path.as_str());
                    let label = if on { "■  Stop" } else { "▶  Preview" };
                    if ui.button(label).on_hover_text("Hear the sound here, with this node's volume, pitch and bus (not its position).").clicked() {
                        audio_preview = Some(if on { None } else { Some((path.clone(), rail_audio::PlayParams { bus: bus.as_str().to_string(), volume_db: *volume_db, pitch: *pitch, ..Default::default() })) });
                    }
                }
                ui.label(RichText::new("Scripts: play(), stop(), is_playing(), volume_db; it emits finished() at the end.").color(theme::text_dim()));
            });
        }
        NodeKind::StaticBody { body } | NodeKind::RigidBody { body } | NodeKind::KinematicBody { body } => {
            let rigid = matches!(kind, NodeKind::RigidBody { .. });
            let kinematic = matches!(kind, NodeKind::KinematicBody { .. });
            let d = if body.flat { Body::DEFAULT_2D } else { Body::DEFAULT };
            let has_shape = app.scene.tree.children(id).any(|c| matches!(app.scene.kind_of(c), Some(NodeKind::CollisionShape { .. })));
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "collision", "Collision", &filter, |ui| {
                let a = rows.row(ui, "Layer", "The collision layers this body is on (1 to 32). Click a number to turn it on or off.", Some(PropValue::Num(body.layer as f64)), body.layer != d.layer, |ui| {
                    if let Some(x) = props::layer_grid(ui, &mut body.layer) {
                        k = Some(x.value());
                    }
                });
                if a == RowAction::Reset {
                    body.layer = d.layer;
                    k = Some(1);
                }
                ui.label(RichText::new(format!("On: {}", rail_editor_model::props::layers_text(body.layer))).color(theme::text_dim()));
                let a = rows.row(ui, "Mask", "The layers this body collides with. Two bodies touch when one's mask has the other's layer.", Some(PropValue::Num(body.mask as f64)), body.mask != d.mask, |ui| {
                    if let Some(x) = props::layer_grid(ui, &mut body.mask) {
                        k = Some(x.value());
                    }
                });
                if a == RowAction::Reset {
                    body.mask = d.mask;
                    k = Some(2);
                }
                ui.label(RichText::new(format!("Collides with: {}", rail_editor_model::props::layers_text(body.mask))).color(theme::text_dim()));
            });
            if !kinematic {
                section(ui, type_name, "physics_material", "Physics Material", &filter, |ui| {
                    let mut v = body.friction as f64;
                    let a = rows.row(ui, "Friction", "How much the surface grips: 0 = ice, 1 = rubber.", Some(PropValue::Num(v)), body.friction != d.friction, |ui| {
                        let r = props::slider(ui, &mut v, NumSpec::new(Unit::None, 0.01).range(0.0, 2.0).decimals(2), 0.0);
                        if r.changed() {
                            body.friction = v as f32;
                            k = Some(r.id.value());
                        }
                    });
                    num_reset(a, &mut body.friction, d.friction, &mut k, |v| v as f32);
                    let mut v = body.bounce as f64;
                    let a = rows.row(ui, "Bounce", "How much it bounces back: 0 = not at all, 1 = fully.", Some(PropValue::Num(v)), body.bounce != d.bounce, |ui| {
                        let r = props::slider(ui, &mut v, NumSpec::new(Unit::None, 0.01).range(0.0, 1.0).decimals(2), 0.0);
                        if r.changed() {
                            body.bounce = v as f32;
                            k = Some(r.id.value());
                        }
                    });
                    num_reset(a, &mut body.bounce, d.bounce, &mut k, |v| v as f32);
                });
            }
            if rigid {
                section(ui, type_name, "rigid", "Rigid Body", &filter, |ui| {
                    let mut v = body.mass as f64;
                    let a = rows.row(ui, "Mass", "How heavy the body is, in kilograms. Heavy bodies push light ones.", Some(PropValue::Num(v)), body.mass != d.mass, |ui| {
                        let r = props::num_field(ui, &mut v, NumSpec::new(Unit::None, 0.05).range(0.001, 100000.0), 90.0);
                        if r.changed() {
                            body.mass = v as f32;
                            k = Some(r.id.value());
                        }
                    });
                    num_reset(a, &mut body.mass, d.mass, &mut k, |v| (v as f32).max(0.001));
                    let mut v = body.gravity_scale as f64;
                    let a = rows.row(ui, "Gravity Scale", "How strongly gravity pulls it: 0 = floats, 1 = normal, 2 = double.", Some(PropValue::Num(v)), body.gravity_scale != d.gravity_scale, |ui| {
                        let r = props::slider(ui, &mut v, NumSpec::new(Unit::None, 0.01).range(-2.0, 4.0).decimals(2), 0.0);
                        if r.changed() {
                            body.gravity_scale = v as f32;
                            k = Some(r.id.value());
                        }
                    });
                    num_reset(a, &mut body.gravity_scale, d.gravity_scale, &mut k, |v| v as f32);
                });
            }
            if !has_shape {
                ui.label(RichText::new(format!("⚠  This body has no shape, so nothing can touch it. Add a {} under it.", if body.flat { "CollisionShape2D" } else { "CollisionShape3D" })).color(theme::warning()));
            }
        }
        NodeKind::CollisionShape { shape, flat, disabled } => {
            let flat = *flat;
            let parent_ok = app.scene.parent_of(id).and_then(|p| app.scene.kind_of(p)).is_some_and(|pk| rail_editor_model::nodes::is_body(&pk) || matches!(pk, NodeKind::Area { .. } | NodeKind::Area2D { .. }));
            let spec = if flat { NumSpec::new(Unit::Pixels, 0.5).range(0.5, 100000.0).decimals(1) } else { NumSpec::new(Unit::Meters, 0.01).range(0.001, 10000.0) };
            let fresh = ShapeType::of(shape).make(flat);
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "shape", "Shape", &filter, |ui| {
                let cur = ShapeType::of(shape);
                rows.row(ui, "Type", "The kind of shape. Mesh uses the triangles of the MeshInstance3D nodes under the same body (best for StaticBody3D).", None, false, |ui| {
                    egui::ComboBox::from_id_salt("collision_shape_type").selected_text(cur.label(flat)).show_ui(ui, |ui| {
                        let list: &[ShapeType] = if flat { &ShapeType::ALL_2D } else { &ShapeType::ALL };
                        for t in list {
                            if ui.selectable_label(cur == *t, t.label(flat)).clicked() && cur != *t {
                                *shape = t.make(flat);
                                k = Some(5);
                            }
                        }
                    });
                });
                match shape {
                    Shape::Box { half } => {
                        let n = if flat { 2 } else { 3 };
                        let mut s = vec![half.x * 2.0, half.y * 2.0, half.z * 2.0];
                        s.truncate(n);
                        let value = if flat { PropValue::Vec2([s[0], s[1]]) } else { PropValue::Vec3([s[0], s[1], s[2]]) };
                        let dflt = match fresh {
                            Shape::Box { half: h } => h,
                            _ => *half,
                        };
                        let a = rows.row(ui, "Size", if flat { "Width and height, in pixels." } else { "Width, height and depth, in meters." }, Some(value), *half != dflt, |ui| {
                            if let Some(x) = props::vec_fields(ui, &mut s, spec, None) {
                                half.x = s[0].max(0.001) * 0.5;
                                half.y = s[1].max(0.001) * 0.5;
                                if !flat {
                                    half.z = s[2].max(0.001) * 0.5;
                                }
                                k = Some(x.value());
                            }
                        });
                        if a == RowAction::Reset {
                            *half = dflt;
                            k = Some(6);
                        }
                    }
                    Shape::Sphere { radius } => {
                        let dr = match fresh {
                            Shape::Sphere { radius: r } => r,
                            _ => *radius,
                        };
                        let mut v = *radius as f64;
                        let a = rows.row(ui, "Radius", "Distance from the center to the edge.", Some(PropValue::Num(v)), *radius != dr, |ui| {
                            let r = props::num_field(ui, &mut v, spec, 90.0);
                            if r.changed() {
                                *radius = v as f32;
                                k = Some(r.id.value());
                            }
                        });
                        num_reset(a, radius, dr, &mut k, |v| (v as f32).max(0.001));
                    }
                    Shape::Capsule { radius, height } => {
                        let (dr, dh) = match fresh {
                            Shape::Capsule { radius: r, height: h } => (r, h),
                            _ => (*radius, *height),
                        };
                        let mut v = *radius as f64;
                        let a = rows.row(ui, "Radius", "Thickness: distance from the middle line to the side.", Some(PropValue::Num(v)), *radius != dr, |ui| {
                            let r = props::num_field(ui, &mut v, spec, 90.0);
                            if r.changed() {
                                *radius = v as f32;
                                *height = height.max(*radius * 2.0);
                                k = Some(r.id.value());
                            }
                        });
                        num_reset(a, radius, dr, &mut k, |v| (v as f32).max(0.001));
                        let mut v = *height as f64;
                        let a = rows.row(ui, "Height", "Total height, round ends included (at least twice the radius).", Some(PropValue::Num(v)), *height != dh, |ui| {
                            let r = props::num_field(ui, &mut v, spec, 90.0);
                            if r.changed() {
                                *height = (v as f32).max(*radius * 2.0);
                                k = Some(r.id.value());
                            }
                        });
                        num_reset(a, height, dh, &mut k, |v| v as f32);
                    }
                    Shape::Mesh => {
                        ui.label(RichText::new("Uses the triangles of the MeshInstance3D nodes under the same body.").color(theme::text_dim()));
                    }
                }
                rows.row(ui, "Disabled", "A disabled shape is ignored by physics (handy for testing).", Some(PropValue::Bool(*disabled)), *disabled, |ui| {
                    let r = ui.checkbox(disabled, "");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
            });
            if !parent_ok {
                ui.label(RichText::new("⚠  A collision shape only works directly under a StaticBody, RigidBody, KinematicBody or Area.").color(theme::warning()));
            }
        }
        NodeKind::Joint { joint, other, min, max, flat } => {
            let flat = *flat;
            let parent_ok = app.scene.parent_of(id).and_then(|p| app.scene.kind_of(p)).is_some_and(|pk| rail_editor_model::nodes::is_body(&pk));
            let b_found = other.as_str().is_empty() || app.scene.tree.get_node(id, other.as_str()).and_then(|b| app.scene.kind_of(b)).is_some_and(|bk| rail_editor_model::nodes::is_body(&bk));
            let spec = if flat { NumSpec::new(Unit::Pixels, 0.5).range(0.0, 100000.0).decimals(1) } else { NumSpec::new(Unit::Meters, 0.01).range(0.0, 10000.0) };
            let mut text = other.as_str().to_string();
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "joint", "Joint", &filter, |ui| {
                rows.row(ui, "Node B", "Path to the other body, from this joint, like get_node: \"../../Crate\". Empty: body A is held to the joint's place in the world.", Some(PropValue::Text(text.clone())), !text.is_empty(), |ui| {
                    let r = ui.add(egui::TextEdit::singleline(&mut text).hint_text("(the world)").desired_width(170.0));
                    if r.changed() {
                        *other = Name::new(&text);
                        k = Some(r.id.value());
                    }
                });
                if *joint == JointType::Distance {
                    let mut v = *min as f64;
                    let a = rows.row(ui, "Min", "Shortest allowed distance (a rope: 0).", Some(PropValue::Num(v)), *min != 0.0, |ui| {
                        let r = props::num_field(ui, &mut v, spec, 90.0);
                        if r.changed() {
                            *min = v as f32;
                            k = Some(r.id.value());
                        }
                    });
                    num_reset(a, min, 0.0, &mut k, |v| (v as f32).max(0.0));
                    let mut v = *max as f64;
                    let a = rows.row(ui, "Max", "Longest allowed distance. 0 keeps the distance the bodies start at (a rod).", Some(PropValue::Num(v)), *max != 0.0, |ui| {
                        let r = props::num_field(ui, &mut v, spec, 90.0);
                        if r.changed() {
                            *max = v as f32;
                            k = Some(r.id.value());
                        }
                    });
                    num_reset(a, max, 0.0, &mut k, |v| (v as f32).max(0.0));
                    ui.label(RichText::new(if *max <= 0.0 { "Keeps the distance they start at.".to_string() } else { format!("Between {:.2} and {:.2}.", min, max) }).color(theme::text_dim()));
                } else if matches!(*joint, JointType::Hinge | JointType::Slider) && !flat {
                    let hinge = *joint == JointType::Hinge;
                    let lspec = if hinge { NumSpec::new(Unit::None, 1.0).range(-360.0, 360.0).decimals(1) } else { NumSpec::new(Unit::Meters, 0.01).range(-10000.0, 10000.0) };
                    let mut v = *min as f64;
                    let a = rows.row(ui, "Min", if hinge { "Smallest angle, in degrees (Min and Max both 0: turns freely)." } else { "How far back along X it may slide (Min and Max both 0: no limit)." }, Some(PropValue::Num(v)), *min != 0.0, |ui| {
                        let r = props::num_field(ui, &mut v, lspec, 90.0);
                        if r.changed() {
                            *min = v as f32;
                            k = Some(r.id.value());
                        }
                    });
                    num_reset(a, min, 0.0, &mut k, |v| v as f32);
                    let mut v = *max as f64;
                    let a = rows.row(ui, "Max", if hinge { "Largest angle, in degrees." } else { "How far forward along X it may slide." }, Some(PropValue::Num(v)), *max != 0.0, |ui| {
                        let r = props::num_field(ui, &mut v, lspec, 90.0);
                        if r.changed() {
                            *max = v as f32;
                            k = Some(r.id.value());
                        }
                    });
                    num_reset(a, max, 0.0, &mut k, |v| v as f32);
                    ui.label(RichText::new(if hinge { "Turns only around the joint's Z axis (blue)." } else { "Slides only along the joint's X axis (red), without turning." }).color(theme::text_dim()));
                } else {
                    ui.label(RichText::new("Body A (the parent) and Node B swing around each other, keeping their distance.").color(theme::text_dim()));
                }
            });
            if !parent_ok {
                ui.label(RichText::new("⚠  A joint holds the body it is under: put it under a RigidBody, StaticBody or KinematicBody.").color(theme::warning()));
            }
            if !b_found {
                ui.label(RichText::new("⚠  Node B was not found, or it is not a body.").color(theme::warning()));
            }
        }
        NodeKind::Area2D { half, mask } => {
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "area", "Area", &filter, |ui| {
                let size = *half * 2.0;
                let mut s = vec![size.x, size.y];
                let a = rows.row(ui, "Size", "Width and height of the rectangle, in pixels.", Some(PropValue::Vec2([s[0], s[1]])), size != rail_math::Vec2::new(64.0, 64.0), |ui| {
                    if let Some(x) = props::vec_fields(ui, &mut s, props::PIXELS, None) {
                        *half = rail_math::Vec2::new(s[0].max(1.0), s[1].max(1.0)) * 0.5;
                        k = Some(x.value());
                    }
                });
                if a == RowAction::Reset {
                    *half = rail_math::Vec2::new(32.0, 32.0);
                    k = Some(1);
                }
                let a = rows.row(ui, "Layers", "Which layers this area watches (1 to 32). Click a number to turn it on or off.", Some(PropValue::Num(*mask as f64)), *mask != u32::MAX, |ui| {
                    if let Some(x) = props::layer_grid(ui, mask) {
                        k = Some(x.value());
                    }
                });
                if a == RowAction::Reset {
                    *mask = u32::MAX;
                    k = Some(2);
                }
                ui.label(RichText::new(format!("On: {}", rail_editor_model::props::layers_text(*mask))).color(theme::text_dim()));
            });
        }
        NodeKind::BoneAttachment { bone } => {
            let bones = app.scene.bones_for_attachment(id);
            let cur = bone.as_str().to_string();
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "bone", "Bone", &filter, |ui| {
                rows.row(ui, "Bone", "The bone this node follows. Its children (a sword, a hat, a light) move with it when the model is animated.", Some(PropValue::Text(cur.clone())), false, |ui| {
                    if bones.is_empty() {
                        ui.label(RichText::new("Put this node under a MeshInstance3D that shows an animated (skinned) model.").color(theme::warning()));
                    } else {
                        let text = if cur.is_empty() { "(pick a bone)" } else { cur.as_str() };
                        egui::ComboBox::from_id_salt("bone").selected_text(text).width(180.0).show_ui(ui, |ui| {
                            for b in &bones {
                                if ui.selectable_label(*b == cur, b.as_str()).clicked() {
                                    bone_change = Some(b.clone());
                                }
                            }
                        });
                    }
                });
            });
        }
        NodeKind::BoneIK { ik } => {
            let bones = app.scene.bones_for_attachment(id);
            let d = rail_scene::IkSettings::DEFAULT;
            let found = |p: &str| !p.is_empty() && app.scene.tree.get_node(id, p).is_some();
            let (target_ok, pole_ok) = (found(ik.target.as_str()), ik.pole.as_str().is_empty() || found(ik.pole.as_str()));
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "ik", "IK", &filter, |ui| {
                let cur = ik.tip.as_str().to_string();
                rows.row(ui, "Tip Bone", "The bone that reaches the target (a hand). Its parent and grandparent bones (forearm, upper arm) turn.", Some(PropValue::Text(cur.clone())), false, |ui| {
                    if bones.is_empty() {
                        ui.label(RichText::new("Put this node under a MeshInstance3D that shows an animated (skinned) model.").color(theme::warning()));
                    } else {
                        egui::ComboBox::from_id_salt("ik_tip").selected_text(if cur.is_empty() { "(pick a bone)" } else { cur.as_str() }).width(180.0).show_ui(ui, |ui| {
                            for b in &bones {
                                if ui.selectable_label(*b == cur, b.as_str()).clicked() {
                                    ik.tip = rail_scene::Name::new(b);
                                    k = Some(31);
                                }
                            }
                        });
                    }
                });
                for (label, tip, field, ok) in [
                    ("Target", "Path of the node to reach, from this node: \"../Rifle/Grip\" (a Node3D placed where the hand should hold). Up to 32 letters.", &mut ik.target, target_ok),
                    ("Pole", "Optional: path of a node the elbow (or knee) bends toward. Empty: it bends as the animation has it.", &mut ik.pole, pole_ok),
                ] {
                    rows.row(ui, label, tip, Some(PropValue::Text(field.as_str().to_string())), false, |ui| {
                        if let Some(t) = commit_text(ui, ("ik_path", label, id), field.as_str(), 160.0) {
                            *field = rail_scene::Name::new(t.trim());
                            k = Some(32);
                        }
                        if !ok {
                            ui.label(RichText::new("not found").small().color(theme::warning()));
                        }
                    });
                }
                particle_num(&mut rows, ui, "Influence", "0: the animation as it is. 1: the bone fully on the target. Scripts: influence = 0.5.", &mut ik.influence, d.influence, NumSpec::new(Unit::None, 0.01).range(0.0, 1.0).decimals(2), &mut k);
                let a = rows.row(ui, "Use Target Rotation", "The bone also turns like the target node (a hand holding a grip).", Some(PropValue::Bool(ik.use_target_rotation)), ik.use_target_rotation, |ui| {
                    let r = ui.checkbox(&mut ik.use_target_rotation, "");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
                bool_row_action(a, &mut ik.use_target_rotation, d.use_target_rotation, &mut k);
                ui.label(RichText::new("Works while the game runs (after the animation, each frame).").small().color(theme::text_dim()));
            });
        }
        NodeKind::Custom(_) => {
            section(ui, type_name, "game", "Game", &filter, |ui| {
                ui.label(RichText::new("This node is set up by the game's own code.").color(theme::text_dim()));
            });
        }
        NodeKind::Particles3D { params } | NodeKind::Particles2D { params } => {
            // 2D particles are in pixels and start from other defaults.
            let flat = matches!(kind, NodeKind::Particles2D { .. });
            let d = if flat { rail_scene::particles::default_params_2d() } else { rail_scene::EmitterParams::default() };
            let len_unit = if flat { Unit::Pixels } else { Unit::Meters };
            let len_spec = if flat { props::PIXELS } else { props::METERS };
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            let live = app.scene.particles.live_of(id);
            let mut preview = app.scene.particle_preview;
            section(ui, type_name, "particles", "Emission", &filter, |ui| {
                ui.horizontal(|ui| {
                    if ui.button(format!("{} Restart", icons::UNDO)).on_hover_text("Start the particles over (the preview here; restart() in a script).").clicked() {
                        restart_particles = true;
                    }
                    ui.checkbox(&mut preview, "Preview").on_hover_text("Play particles in the editor's views. They are not part of the scene; turn this off if they get in the way.");
                    ui.label(RichText::new(format!("{live} alive")).color(theme::text_dim()));
                });
                let a = rows.row(ui, "Emitting", "Sends out particles. Scripts turn it on and off (emitting = true); a One Shot node turns it off itself when its particles are out.", Some(PropValue::Bool(params.emitting)), params.emitting != d.emitting, |ui| {
                    let r = ui.checkbox(&mut params.emitting, "");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
                if a == RowAction::Reset {
                    params.emitting = d.emitting;
                    k = Some(1);
                }
                let mut v = params.amount as f64;
                let a = rows.row(ui, "Amount", "How many particles are alive at most. One cycle (Lifetime) sends each of them out once.", Some(PropValue::Num(v)), params.amount != d.amount, |ui| {
                    let r = props::num_field(ui, &mut v, NumSpec::new(Unit::None, 1.0).range(1.0, 4096.0).decimals(0), 90.0);
                    if r.changed() {
                        params.amount = (v.round() as u32).clamp(1, 4096);
                        k = Some(r.id.value());
                    }
                });
                match a {
                    RowAction::Reset => {
                        params.amount = d.amount;
                        k = Some(3);
                    }
                    RowAction::Paste(PropValue::Num(x)) => {
                        params.amount = (x.round() as u32).clamp(1, 4096);
                        k = Some(4);
                    }
                    _ => {}
                }
                particle_num(&mut rows, ui, "Lifetime", "How long each particle lives, in seconds. Also the length of one cycle.", &mut params.lifetime, d.lifetime, NumSpec::new(Unit::Seconds, 0.01).range(0.01, 600.0).decimals(2), &mut k);
                let a = rows.row(ui, "One Shot", "Send the particles out once (an explosion, a hit), then stop. Scripts start it again with emitting = true or restart().", Some(PropValue::Bool(params.one_shot)), params.one_shot != d.one_shot, |ui| {
                    let r = ui.checkbox(&mut params.one_shot, "");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
                if a == RowAction::Reset {
                    params.one_shot = d.one_shot;
                    k = Some(2);
                }
                particle_num(&mut rows, ui, "Explosiveness", "0: particles go out one after another over the cycle. 1: all at once at its start.", &mut params.explosiveness, d.explosiveness, NumSpec::new(Unit::None, 0.01).range(0.0, 1.0).decimals(2), &mut k);
                particle_num(&mut rows, ui, "Randomness", "0: every particle lives the whole Lifetime. 1: some live much shorter (looks less regular).", &mut params.randomness, d.randomness, NumSpec::new(Unit::None, 0.01).range(0.0, 1.0).decimals(2), &mut k);
                let a = rows.row(ui, "Local Coords", "Particles move with the node. Off: they stay where they were sent out (smoke trails behind a moving node).", Some(PropValue::Bool(params.local_coords)), params.local_coords != d.local_coords, |ui| {
                    let r = ui.checkbox(&mut params.local_coords, "");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
                if a == RowAction::Reset {
                    params.local_coords = d.local_coords;
                    k = Some(5);
                }
            });
            section(ui, type_name, "particles_shape", "Shape", &filter, |ui| {
                use rail_scene::EmitShape;
                let names = ["Point", "Sphere", "Box", "Ring"];
                let cur = match params.shape {
                    EmitShape::Point => 0,
                    EmitShape::Sphere { .. } => 1,
                    EmitShape::Box { .. } => 2,
                    EmitShape::Ring { .. } => 3,
                };
                let a = rows.row(ui, "Emission Shape", "Where particles start: one point, anywhere in a ball or a box, or on a flat ring (a fountain, a portal).", None, cur != 0, |ui| {
                    egui::ComboBox::from_id_salt("emit_shape").selected_text(names[cur]).show_ui(ui, |ui| {
                        for (i, n) in names.iter().enumerate() {
                            let r = ui.selectable_label(i == cur, *n);
                            if r.clicked() && i != cur {
                                params.shape = match i {
                                    1 => EmitShape::Sphere { radius: 0.5 },
                                    2 => EmitShape::Box { half: Vec3::splat(0.5) },
                                    3 => EmitShape::Ring { radius: 1.0 },
                                    _ => EmitShape::Point,
                                };
                                k = Some(r.id.value());
                            }
                        }
                    });
                });
                if a == RowAction::Reset {
                    params.shape = EmitShape::Point;
                    k = Some(6);
                }
                match &mut params.shape {
                    EmitShape::Sphere { radius } | EmitShape::Ring { radius } => {
                        particle_num(&mut rows, ui, "Radius", "The size of the ball or ring, in meters.", radius, 0.5, NumSpec::new(len_unit, 0.01).range(0.0, 1000.0), &mut k);
                    }
                    EmitShape::Box { half } => {
                        let size = *half * 2.0;
                        let mut s = vec![size.x, size.y, size.z];
                        let a = rows.row(ui, "Size", "Width, height and depth of the box, in meters.", Some(PropValue::Vec3([s[0], s[1], s[2]])), size != Vec3::ONE, |ui| {
                            if let Some(x) = props::vec_fields(ui, &mut s, len_spec, None) {
                                *half = Vec3::new(s[0].max(0.0), s[1].max(0.0), s[2].max(0.0)) * 0.5;
                                k = Some(x.value());
                            }
                        });
                        if a == RowAction::Reset {
                            *half = Vec3::splat(0.5);
                            k = Some(7);
                        }
                    }
                    EmitShape::Point => {}
                }
            });
            section(ui, type_name, "particles_motion", "Motion", &filter, |ui| {
                particle_vec(&mut rows, ui, "Direction", "The way particles fly (in the node's space; it turns with the node).", &mut params.direction, d.direction, props::FACTOR, &mut k);
                particle_num(&mut rows, ui, "Spread", "How far from Direction a particle may fly, in degrees (180 = all around).", &mut params.spread, d.spread, NumSpec::new(Unit::Degrees, 0.5).range(0.0, 180.0).decimals(1), &mut k);
                particle_num(&mut rows, ui, "Speed Min", "Slowest start speed, m/s.", &mut params.speed_min, d.speed_min, NumSpec::new(Unit::None, 0.05).range(0.0, 1000.0).decimals(2), &mut k);
                particle_num(&mut rows, ui, "Speed Max", "Fastest start speed, m/s (each particle gets one in between).", &mut params.speed_max, d.speed_max, NumSpec::new(Unit::None, 0.05).range(0.0, 1000.0).decimals(2), &mut k);
                params.speed_max = params.speed_max.max(params.speed_min);
                particle_vec(&mut rows, ui, "Gravity", "Pulls particles every second, m/s² (in the world). (0, -9.8, 0) falls like things do; (0, 1, 0) rises like smoke.", &mut params.gravity, d.gravity, props::FACTOR, &mut k);
                particle_num(&mut rows, ui, "Damping", "Speed lost every second, m/s (air resistance).", &mut params.damping, d.damping, NumSpec::new(Unit::None, 0.05).range(0.0, 1000.0).decimals(2), &mut k);
            });
            section(ui, type_name, "particles_look", "Look", &filter, |ui| {
                let a = rows.row(ui, "Soft", "Round dots with a soft rim. Off: square particles.", Some(PropValue::Bool(params.soft)), params.soft != d.soft, |ui| {
                    let r = ui.checkbox(&mut params.soft, "");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
                if a == RowAction::Reset {
                    params.soft = d.soft;
                    k = Some(12);
                }
                particle_num(&mut rows, ui, "Size", "Width of a particle when it is sent out, in meters.", &mut params.size, d.size, NumSpec::new(len_unit, if flat { 0.5 } else { 0.005 }).range(0.0, if flat { 2000.0 } else { 100.0 }), &mut k);
                particle_num(&mut rows, ui, "Size End", "Width at the end of its life (0 = it shrinks away).", &mut params.size_end, d.size_end, NumSpec::new(len_unit, if flat { 0.5 } else { 0.005 }).range(0.0, if flat { 2000.0 } else { 100.0 }), &mut k);
                particle_num(&mut rows, ui, "Opacity", "How solid a particle is when it is sent out (1 = solid, 0 = invisible). See-through particles look dotted up close.", &mut params.opacity, d.opacity, NumSpec::new(Unit::None, 0.01).range(0.0, 1.0).decimals(2), &mut k);
                particle_num(&mut rows, ui, "Opacity End", "How solid it is at the end of its life: 0 fades it out (smoke, dust).", &mut params.opacity_end, d.opacity_end, NumSpec::new(Unit::None, 0.01).range(0.0, 1.0).decimals(2), &mut k);
                for (label, tip, c, dc) in [("Color", "Color when it is sent out. Particles glow: lights and shadows do not change them.", &mut params.color, d.color), ("Color End", "Color at the end of its life (fire: yellow to dark red).", &mut params.color_end, d.color_end)] {
                    let a = rows.row(ui, label, tip, Some(PropValue::Color(v3(*c))), *c != dc, |ui| {
                        let mut a = [c.x, c.y, c.z];
                        let r = ui.color_edit_button_rgb(&mut a);
                        if r.changed() {
                            *c = Vec3::new(a[0], a[1], a[2]);
                            k = Some(r.id.value());
                        }
                    });
                    match a {
                        RowAction::Reset => {
                            *c = dc;
                            k = Some(8);
                        }
                        RowAction::Paste(PropValue::Color(x)) => {
                            *c = Vec3::new(x.r, x.g, x.b);
                            k = Some(9);
                        }
                        _ => {}
                    }
                }
            });
            section(ui, type_name, "particles_over_life", "Over Life", &filter, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Size Curve").on_hover_text("Size over a particle's life: drag the points (× its Size → Size End). Flat at 1 = no change.");
                    if params.size_curve != rail_scene::FLAT_CURVE && ui.small_button("Reset").clicked() {
                        params.size_curve = rail_scene::FLAT_CURVE;
                        k = Some(10);
                    }
                });
                if let Some(x) = crate::curves::curve_editor(ui, ui.id().with(("size_curve", id)), &mut params.size_curve, 3.0) {
                    k = Some(x);
                }
                ui.add_space(4.0);
                let r = ui.checkbox(&mut params.use_gradient, "Color Gradient").on_hover_text("Color and opacity over a particle's life from four colors, in place of Color / Color End and Opacity / Opacity End.");
                if r.changed() {
                    k = Some(r.id.value());
                }
                if params.use_gradient && crate::curves::gradient_editor(ui, &mut params.gradient) {
                    k = Some(ui.id().with(("gradient", id)).value());
                }
            });
            if preview != app.scene.particle_preview {
                app.scene.particle_preview = preview;
            }
        }
        NodeKind::Lightmap { settings } => {
            let d = rail_scene::lightmap::LightmapSettings::DEFAULT;
            let candidates = app.scene.lightmap_candidate_count();
            let progress = app.scene.lightmap_progress();
            let saved = app.scene.path.is_some();
            let status = app.scene.lightmaps.status.clone();
            let shown = app.scene.lightmaps.maps.len();
            let stale = app.scene.lightmaps.maps.stale.len();
            let mut hidden = app.scene.lightmaps.hidden;
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "lightmap", "Baked Light", &filter, |ui| {
                particle_num(&mut rows, ui, "Texel Size", "Meters per lightmap pixel. Smaller: sharper shadows and corners, but a longer bake and bigger files. (Very large scenes get a bigger size so the bake stays reasonable.)", &mut settings.texel, d.texel, NumSpec::new(Unit::Meters, 0.01).range(0.01, 2.0).decimals(2), &mut k);
                let mut b = settings.bounces as f64;
                let a = rows.row(ui, "Bounces", "How many times light bounces off surfaces onto others (a red wall tints the floor near it). 0: direct light and sky only.", Some(PropValue::Num(b)), settings.bounces != d.bounces, |ui| {
                    let r = props::num_field(ui, &mut b, NumSpec::new(Unit::None, 1.0).range(0.0, 8.0).decimals(0), 90.0);
                    if r.changed() {
                        settings.bounces = b.round().clamp(0.0, 8.0) as u8;
                        k = Some(r.id.value());
                    }
                });
                if a == RowAction::Reset {
                    settings.bounces = d.bounces;
                    k = Some(1);
                }
                rows.row(ui, "Quality", "Rays per lightmap pixel: Low bakes fast but looks grainy, High is smooth but slow.", None, settings.quality != d.quality, |ui| {
                    for (q, name) in [(0u8, "Low"), (1, "Medium"), (2, "High")] {
                        if ui.selectable_label(settings.quality == q, name).clicked() && settings.quality != q {
                            settings.quality = q;
                            k = Some(2 + q as u64);
                        }
                    }
                });
                ui.add_space(4.0);
                match progress {
                    Some(p) => {
                        ui.horizontal(|ui| {
                            ui.add(egui::ProgressBar::new(p).desired_width(170.0).show_percentage());
                            if ui.button("Cancel").clicked() {
                                lightmap_cancel = true;
                            }
                        });
                    }
                    None => {
                        ui.horizontal(|ui| {
                            let r = ui.add_enabled(saved && candidates > 0, egui::Button::new(format!("{} Bake Lightmaps", icons::ENVIRONMENT)));
                            let r = r.on_hover_text("Work out the light on the meshes that never move and keep it next to the scene (level.lightmap/). Bake again after moving them or changing the lights.");
                            if r.clicked() {
                                lightmap_bake = Some(*settings);
                            }
                            if ui.checkbox(&mut hidden, "Hide").on_hover_text("Show the meshes lit as without the lightmap (the game still uses it).").changed() {
                                app.scene.lightmaps.hidden = hidden;
                                app.scene.revision += 1;
                            }
                        });
                    }
                }
                if !saved {
                    ui.label(RichText::new("Save the scene first: the lightmap is kept next to it.").color(theme::warning()));
                }
                ui.label(RichText::new(format!("{candidates} mesh(es) stay still and will be baked (not under a RigidBody3D or CharacterBody3D, not animated, no script). Moving things keep their usual light and still cast sun shadows on baked ones.")).small().color(theme::text_dim()));
                if shown > 0 {
                    ui.label(RichText::new(format!("{shown} mesh(es) show baked light.")).small().color(theme::text_dim()));
                }
                if stale > 0 {
                    ui.label(RichText::new(format!("{stale} baked mesh(es) are gone or changed shape: bake again.")).color(theme::warning()));
                }
                if !status.is_empty() {
                    ui.label(RichText::new(status).small());
                }
            });
        }
        NodeKind::NavRegion { nav } => {
            let d = rail_scene::NavSettings::default();
            let baked = app.scene.nav_preview(id).map(|(m, _)| (m.walkable_count(), m.w, m.h, m.cell));
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "nav_region", "Navigation", &filter, |ui| {
                particle_vec(&mut rows, ui, "Size", "Width, height and depth of the box agents can walk in, centered on this node (turning or scaling the node does not change it).", &mut nav.size, d.size, props::METERS, &mut k);
                nav.size = nav.size.max(Vec3::splat(0.1));
                particle_num(&mut rows, ui, "Cell Size", "Grid cell in meters. Smaller: paths hug corners more closely, baking takes longer.", &mut nav.cell, d.cell, NumSpec::new(Unit::Meters, 0.01).range(0.05, 10.0), &mut k);
                particle_num(&mut rows, ui, "Agent Radius", "How far agents keep from walls and drops (about the character's radius).", &mut nav.agent_radius, d.agent_radius, NumSpec::new(Unit::Meters, 0.01).range(0.0, 50.0), &mut k);
                particle_num(&mut rows, ui, "Agent Height", "Room an agent needs above the floor (lower passages are left out).", &mut nav.agent_height, d.agent_height, NumSpec::new(Unit::Meters, 0.01).range(0.1, 50.0), &mut k);
                particle_num(&mut rows, ui, "Max Step", "Highest step an agent walks up (stairs, curbs).", &mut nav.max_step, d.max_step, NumSpec::new(Unit::Meters, 0.01).range(0.0, 10.0), &mut k);
                particle_num(&mut rows, ui, "Max Slope", "Steepest floor an agent walks on, in degrees.", &mut nav.max_slope, d.max_slope, NumSpec::new(Unit::Degrees, 0.5).range(0.0, 89.0).decimals(1), &mut k);
                match baked {
                    Some((n, w, h, cell)) => {
                        ui.label(RichText::new(format!("{n} walkable cells ({w} × {h}, {cell:.2} m each). The green outline in the 3D view shows the floor.")).color(theme::text_dim()));
                        if n == 0 {
                            ui.label(RichText::new("No walkable floor: put a StaticBody3D with a CollisionShape3D (the ground) inside the box.").color(theme::warning()));
                        }
                    }
                    None => {
                        ui.label(RichText::new("Not baked.").color(theme::warning()));
                    }
                }
            });
        }
        NodeKind::TileMap2D { tile_size, collision_layer, .. } => {
            let info = app.scene.tilemap_info(id);
            let pngs: Vec<String> = app.files.iter().filter(|f| !f.is_dir() && f.rel.to_ascii_lowercase().ends_with(".png")).map(|f| f.rel.clone()).collect();
            let tex_path = info.as_ref().and_then(|i| i.texture.clone());
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "tilemap", "TileMap", &filter, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Tileset").on_hover_text("The image the tiles are cut from (PNG): squares of Tile Size pixels, counted from 0 left to right, then down.");
                    let r = egui::ComboBox::from_id_salt("tileset_tex").width(170.0).selected_text(tex_path.clone().unwrap_or_else(|| "(none)".into())).show_ui(ui, |ui| {
                        if ui.selectable_label(tex_path.is_none(), "(none)").clicked() {
                            tiles_tex = Some(None);
                        }
                        for p in &pngs {
                            if ui.selectable_label(tex_path.as_deref() == Some(p.as_str()), p.as_str()).clicked() {
                                tiles_tex = Some(Some(p.clone()));
                            }
                        }
                    });
                    if let Some(path) = r.response.dnd_release_payload::<String>() {
                        if path.to_ascii_lowercase().ends_with(".png") {
                            tiles_tex = Some(Some(path.to_string()));
                        }
                    }
                });
                let mut ts = *tile_size as f64;
                let a = rows.row(ui, "Tile Size", "Width and height of one tile in pixels (in the image and in the scene).", Some(PropValue::Num(ts)), *tile_size != 16, |ui| {
                    let r = props::num_field(ui, &mut ts, NumSpec::new(Unit::Pixels, 1.0).range(1.0, 1024.0).decimals(0), 90.0);
                    if r.changed() {
                        *tile_size = (ts.round() as u16).clamp(1, 1024);
                        k = Some(r.id.value());
                    }
                });
                if a == RowAction::Reset {
                    *tile_size = 16;
                    k = Some(1);
                }
                let mut layer = *collision_layer as f64;
                let a = rows.row(ui, "Collision Layer", "Solid tiles are on these layers (bits: 1 = layer 1, 2 = layer 2, 3 = both).", Some(PropValue::Num(layer)), *collision_layer != 1, |ui| {
                    let r = props::num_field(ui, &mut layer, NumSpec::new(Unit::None, 1.0).range(0.0, u32::MAX as f64).decimals(0), 90.0);
                    if r.changed() {
                        *collision_layer = layer.max(0.0) as u32;
                        k = Some(r.id.value());
                    }
                });
                if a == RowAction::Reset {
                    *collision_layer = 1;
                    k = Some(2);
                }
                let Some(info) = info.as_ref().filter(|i| i.cols > 0) else {
                    ui.label(RichText::new("Pick a tileset image to paint with.").small().color(theme::text_dim()));
                    return;
                };
                let painted = info.cells.as_ref().map(|c| c.count()).unwrap_or(0);
                ui.horizontal(|ui| {
                    ui.toggle_value(&mut app.view2d.tile_paint, "🖌 Paint").on_hover_text("Paint in the 2D view: left-drag paints, Shift+drag erases. Turn off to select and move nodes again.");
                    ui.selectable_value(&mut app.view2d.tile_fill, false, "Brush");
                    ui.selectable_value(&mut app.view2d.tile_fill, true, "Fill").on_hover_text("Click fills the area of the same tile (or empty cells) inside the painted part.");
                    if ui.selectable_label(app.view2d.tile_brush.is_none(), "Eraser").clicked() {
                        app.view2d.tile_brush = None;
                    }
                });
                ui.label(RichText::new("Click a tile to paint with it. Right-click a tile: solid or not (solid tiles collide; red corner).").small().color(theme::text_dim()));
                let tex = crate::view2d::sprite_texture(&mut app.view2d, ui.ctx(), app.scene.lib.texture_store(), match app.scene.kind_of(id) {
                    Some(NodeKind::TileMap2D { texture, .. }) => texture,
                    _ => u32::MAX,
                });
                if let Some(tex) = tex {
                    let cell = (240.0 / info.cols.max(1) as f32).clamp(16.0, 40.0);
                    egui::ScrollArea::vertical().max_height(220.0).id_salt("tile_palette").show(ui, |ui| {
                        for row in 0..info.rows {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
                                for col in 0..info.cols {
                                    let t = (row * info.cols + col) as u16;
                                    let (r, resp) = ui.allocate_exact_size(egui::vec2(cell, cell), egui::Sense::click());
                                    let uv = egui::Rect::from_min_size(egui::pos2(col as f32 / info.cols as f32, row as f32 / info.rows as f32), egui::vec2(1.0 / info.cols as f32, 1.0 / info.rows as f32));
                                    ui.painter().rect_filled(r, 0.0, egui::Color32::from_gray(40));
                                    ui.painter().image(tex, r, uv, egui::Color32::WHITE);
                                    let solid = info.cells.as_ref().is_some_and(|c| c.is_solid(t));
                                    if solid {
                                        ui.painter().add(egui::Shape::convex_polygon(vec![r.right_top(), r.right_top() + egui::vec2(0.0, 8.0), r.right_top() - egui::vec2(8.0, 0.0)], egui::Color32::from_rgb(230, 60, 60), egui::Stroke::NONE));
                                    }
                                    if app.view2d.tile_brush == Some(t) {
                                        ui.painter().rect_stroke(r, 0.0, egui::Stroke::new(2.0_f32, egui::Color32::from_rgb(255, 220, 80)), egui::StrokeKind::Inside);
                                    }
                                    if resp.clicked() {
                                        app.view2d.tile_brush = Some(t);
                                        app.view2d.tile_paint = true;
                                    }
                                    if resp.secondary_clicked() {
                                        tile_solid = Some((t, !solid));
                                    }
                                    resp.on_hover_text(format!("Tile {t}{}", if solid { " (solid)" } else { "" }));
                                }
                            });
                        }
                    });
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{painted} tiles painted.")).small().color(theme::text_dim()));
                    if painted > 0 && ui.small_button("Clear").on_hover_text("Erase every tile of this map").clicked() {
                        tiles_clear = true;
                    }
                });
            });
        }
        NodeKind::Camera2D { cam } => {
            let d = rail_scene::Cam2D::DEFAULT;
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "camera2d", "Camera2D", &filter, |ui| {
                let a = rows.row(ui, "Current", "This camera shows the game (the first current one in the scene; turn it on from scripts with make_current()).", Some(PropValue::Bool(cam.current)), cam.current != d.current, |ui| {
                    let r = ui.checkbox(&mut cam.current, "");
                    if r.changed() {
                        k = Some(r.id.value());
                    }
                });
                bool_row_action(a, &mut cam.current, d.current, &mut k);
                particle_num(&mut rows, ui, "Zoom", "2 = everything looks twice as big (the view covers half as much).", &mut cam.zoom, d.zoom, NumSpec::new(Unit::None, 0.01).range(0.05, 20.0).decimals(2), &mut k);
                let mut off = vec![cam.offset.x, cam.offset.y];
                let a = rows.row(ui, "Offset", "Shift of the view from this node, in pixels (e.g. look a little ahead or above the character).", Some(PropValue::Vec2([off[0], off[1]])), cam.offset != d.offset, |ui| {
                    if let Some(x) = props::vec_fields(ui, &mut off, props::PIXELS, None) {
                        cam.offset = rail_math::Vec2::new(off[0], off[1]);
                        k = Some(x.value());
                    }
                });
                if a == RowAction::Reset {
                    cam.offset = d.offset;
                    k = Some(1);
                }
                particle_num(&mut rows, ui, "Smoothing", "How fast the view catches up with the node: 0 = at once, 5 = smoothly, 1 = slowly.", &mut cam.smoothing, d.smoothing, NumSpec::new(Unit::None, 0.1).range(0.0, 50.0).decimals(1), &mut k);
                ui.label(RichText::new("Limits: the view does not go past these edges (pixels). Leave them far away for no limit.").small().color(theme::text_dim()));
                for (i, label) in ["Limit Left", "Limit Top", "Limit Right", "Limit Bottom"].into_iter().enumerate() {
                    particle_num(&mut rows, ui, label, "An edge of the world the view stays inside.", &mut cam.limits[i], d.limits[i], NumSpec::new(Unit::Pixels, 1.0).range(-1.0e7, 1.0e7).decimals(0), &mut k);
                }
                ui.label(RichText::new("The purple frame in the 2D view is what the camera shows. Put the camera under the character to follow it.").small().color(theme::text_dim()));
            });
        }
        NodeKind::NavAgent { agent } => {
            let d = rail_scene::AgentSettings::default();
            let has_region = app.scene.tree.iter().any(|(_, n)| matches!(n.kind, NodeKind::NavRegion { .. }));
            let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
            section(ui, type_name, "nav_agent", "Agent", &filter, |ui| {
                particle_num(&mut rows, ui, "Path Desired Distance", "A corner of the path counts as passed this close (meters).", &mut agent.path_distance, d.path_distance, NumSpec::new(Unit::Meters, 0.01).range(0.01, 100.0), &mut k);
                particle_num(&mut rows, ui, "Target Desired Distance", "The target counts as reached this close; then is_navigation_finished() is true and navigation_finished() is emitted.", &mut agent.target_distance, d.target_distance, NumSpec::new(Unit::Meters, 0.01).range(0.01, 100.0), &mut k);
                ui.label(RichText::new("It steers its parent: a script sets target_position, then each frame moves the character toward get_next_path_position().").color(theme::text_dim()));
                if !has_region {
                    ui.label(RichText::new("The scene has no NavigationRegion3D: the agent heads straight for its target.").color(theme::warning()));
                }
            });
        }
        NodeKind::Node | NodeKind::Node3D | NodeKind::Node2D => {}
    }
    if restart_particles {
        app.scene.restart_particles(id);
    }
    if let Some(rel) = model_change {
        let key = app.scene.fresh_key();
        app.scene.label_next("Change Model");
        match app.scene.set_mesh_file(id, &rel, key) {
            Ok(()) => app.log(format!("Now showing {rel}.")),
            Err(e) => app.log(format!("Could not use {rel}: {e}")),
        }
        app.scene.end_change();
        return;
    }
    match anim_preview {
        Some(Some(clip)) => {
            if let Err(e) = app.scene.start_animator_preview(id, &clip) {
                app.log(format!("Could not preview: {e}"));
            }
            return;
        }
        Some(None) => {
            app.scene.stop_animator_preview();
            return;
        }
        None => {}
    }
    if let Some(b) = bone_change {
        let key = app.scene.fresh_key();
        app.scene.label_next("Set Bone");
        if let Err(e) = app.scene.set_attachment_bone(id, &b, key) {
            app.log(format!("Could not follow the bone: {e}"));
        }
        app.scene.end_change();
        return;
    }
    if let Some(path) = edit_surface {
        crate::material_editor::open(app, &path);
        return;
    }
    if add_animator {
        match app.scene.add_model_animator(id) {
            Ok(_) => app.log("Added an Animator for the model's animations."),
            Err(e) => app.log(format!("Could not add an Animator: {e}")),
        }
        return;
    }
    if let NodeKind::AnimatedSprite2D { playback, .. } = &mut new_kind {
        *playback = playback_edit;
    }
    if let Some((p, key)) = primitive {
        app.scene.label_next("Change Shape");
        if let Err(e) = app.scene.set_primitive(id, p, key) {
            app.log(format!("Could not change the shape: {e}"));
        }
        app.scene.end_change();
    } else if let Some(key) = k {
        app.scene.label_next("Edit Property");
        // Small keys (1, 2) mark one-shot resets: each is its own step.
        if key < 16 {
            let fresh = app.scene.fresh_key();
            app.scene.set_kind(id, new_kind, fresh);
            app.scene.end_change();
        } else {
            app.scene.set_kind(id, new_kind, key);
        }
    }
    if let Some(p) = tiles_tex {
        app.scene.label_next("Change Tileset");
        let key = app.scene.fresh_key();
        if let Err(e) = app.scene.set_tilemap_texture(id, p.as_deref(), key) {
            app.log(format!("Could not use the tileset: {e}"));
        }
        app.scene.end_change();
    }
    if let Some((t, on)) = tile_solid {
        let key = app.scene.fresh_key();
        app.scene.set_tile_solid(id, t, on, key);
        app.scene.end_change();
    }
    if let Some(settings) = lightmap_bake {
        match app.scene.start_lightmap_bake(settings) {
            Ok(n) => app.log(format!("Baking the light of {n} meshes…")),
            Err(e) => app.log(format!("Could not bake: {e}")),
        }
    }
    if lightmap_cancel {
        app.scene.cancel_lightmap_bake();
    }
    if tiles_clear {
        let key = app.scene.fresh_key();
        app.scene.clear_tiles(id, key);
        app.scene.end_change();
    }
    if let Some(f) = frames_file {
        app.scene.label_next("Change Animations File");
        let key = app.scene.fresh_key();
        if let Err(e) = app.scene.set_sprite_frames_file(id, f.as_deref(), key) {
            app.log(format!("Could not use the animations: {e}"));
        }
        app.scene.end_change();
    }
    if new_frames {
        app.scene.label_next("New Animations");
        let key = app.scene.fresh_key();
        match app.scene.new_sprite_frames(id, key) {
            Ok(p) => {
                app.log(format!("Made {p}."));
                app.refresh_files();
            }
            Err(e) => app.log(format!("Could not make the animations: {e}")),
        }
        app.scene.end_change();
    }
    if let Some(f) = frames_save {
        if let Err(e) = app.scene.save_sprite_frames(id, f) {
            app.log(format!("Could not save the animations: {e}"));
        }
    }
    let mut edit_after_create = false;
    if new_material {
        let name = app.scene.name_of(id).to_string();
        match app.scene.create_material(&name) {
            Ok(path) => {
                app.log(format!("Created {path}."));
                app.files_dirty = true;
                mat_change = Some(Some(path));
                edit_after_create = true;
            }
            Err(e) => app.log(format!("Could not create the material: {e}")),
        }
    }
    if new_anim {
        let name = app.scene.name_of(id).to_string();
        match app.scene.create_animation(&name) {
            Ok(path) => {
                app.log(format!("Created {path}."));
                app.files_dirty = true;
                let mut v = app.scene.anim_paths_of(id);
                v.push(path);
                anim_change = Some(v);
            }
            Err(e) => app.log(format!("Could not create the animation: {e}")),
        }
    }
    if open_graph {
        app.bottom_tab = crate::app::BottomTab::Animation;
    }
    if open_timeline {
        app.bottom_tab = crate::app::BottomTab::Animation;
        app.timeline.animator = Some(id);
    }
    if let Some((t, key)) = text_change {
        app.scene.label_next("Edit Text");
        app.scene.set_text(id, &t, key);
    }
    if let Some(path) = lut_change {
        app.scene.label_next("Change Color Table");
        let key = app.scene.fresh_key();
        if let Err(e) = app.scene.set_grade_lut(id, path.as_deref(), key) {
            app.log(format!("Could not use the color table: {e}"));
        }
        app.scene.end_change();
    }
    if let Some(path) = sky_change {
        app.scene.label_next("Change Sky");
        let key = app.scene.fresh_key();
        if let Err(e) = app.scene.set_sky_panorama(id, path.as_deref(), key) {
            app.log(format!("Could not use the image: {e}"));
        }
        app.scene.end_change();
    }
    match audio_preview {
        Some(Some((path, p))) => crate::audio_tab::preview(app, &path, p),
        Some(None) => crate::audio_tab::stop_preview(app),
        None => {}
    }
    if let Some(path) = audio_change {
        app.scene.label_next("Change Sound");
        let key = app.scene.fresh_key();
        if let Err(e) = app.scene.set_audio_stream(id, path.as_deref(), key) {
            app.log(format!("Could not use the sound: {e}"));
        }
        app.scene.end_change();
    }
    if let Some(path) = ui_tex_change {
        app.scene.label_next("Change Image");
        let key = app.scene.fresh_key();
        let r = if app.scene.kind_of(id).is_some_and(|k| k.sprite().is_some()) {
            app.scene.set_sprite_texture(id, path.as_deref(), key)
        } else if matches!(app.scene.kind_of(id), Some(NodeKind::Sprite3D { .. } | NodeKind::Decal { .. })) {
            app.scene.set_sprite3d_texture(id, path.as_deref(), key)
        } else {
            app.scene.set_ui_texture(id, path.as_deref(), key)
        };
        if let Err(e) = r {
            app.log(format!("Could not use the image: {e}"));
        }
        app.scene.end_change();
    }
    if new_theme {
        let name = app.scene.name_of(id).to_string();
        match app.scene.create_theme(&name) {
            Ok(path) => {
                app.log(format!("Created {path}."));
                app.files_dirty = true;
                theme_change = Some(Some(path.clone()));
                edit_theme = Some(path);
            }
            Err(e) => app.log(format!("Could not create the theme: {e}")),
        }
    }
    if let Some(path) = theme_change {
        app.scene.label_next("Change Theme");
        let key = app.scene.fresh_key();
        if let Err(e) = app.scene.set_theme(id, path.as_deref(), key) {
            app.log(format!("Could not load the theme: {e}"));
        }
        app.scene.end_change();
    }
    if let Some(rel) = edit_theme {
        crate::theme_editor::open(app, &rel);
    }
    if new_graph {
        let name = app.scene.name_of(id).to_string();
        match app.scene.create_anim_tree(&name) {
            Ok(path) => {
                app.log(format!("Created {path}."));
                app.files_dirty = true;
                graph_change = Some(Some(path));
            }
            Err(e) => app.log(format!("Could not create the tree: {e}")),
        }
    }
    if let Some(path) = graph_change {
        app.scene.label_next("Change Animation Tree");
        let key = app.scene.fresh_key();
        if let Err(e) = app.scene.set_graph(id, path.as_deref(), key) {
            app.log(format!("Could not load the tree: {e}"));
        }
        app.scene.end_change();
    }
    if let Some(paths) = anim_change {
        app.scene.label_next("Change Animations");
        let key = app.scene.fresh_key();
        if let Err(e) = app.scene.set_anim_paths(id, paths, key) {
            app.log(format!("Could not load the animations: {e}"));
        }
        app.scene.end_change();
    }
    if edit_material {
        if let Some(rel) = app.scene.material_of(id) {
            crate::material_editor::open(app, &rel);
        }
    }
    if let Some(path) = mat_change {
        app.scene.label_next("Change Material");
        let key = app.scene.fresh_key();
        if let Err(e) = app.scene.set_material(id, path.as_deref(), key) {
            app.log(format!("Could not use the material: {e}"));
        }
        app.scene.end_change();
        if edit_after_create {
            if let Some(rel) = app.scene.material_of(id) {
                crate::material_editor::open(app, &rel);
            }
        }
    }
}

/// The WorldEnvironment's look: filmic light, sky ambient, soft shadows and
/// the GPU's screen effects. Reset goes to the modern look (new scenes).
fn look_section(ui: &mut egui::Ui, type_name: &str, rows: &mut Rows, filter: &str, look: &mut rail_render::Look, k: &mut Option<u64>) {
    let d = rail_render::Look::MODERN;
    section(ui, type_name, "environment", "Look", filter, |ui| {
        ui.horizontal(|ui| {
            ui.label("Preset");
            if ui.selectable_label(look.is_preset(&d), "Modern").on_hover_text("Filmic colors, light from the sky, soft shadows, SSAO, bloom and FXAA (the fog stays).").clicked() {
                *look = look.with_preset(d);
                *k = Some(11);
            }
            if ui.selectable_label(look.is_preset(&rail_render::Look::CLASSIC), "Classic").on_hover_text("Plain colors and hard shadows, as before (fastest; the fog stays).").clicked() {
                *look = look.with_preset(rail_render::Look::CLASSIC);
                *k = Some(12);
            }
        });
        let a = rows.row(ui, "Tonemap", "Filmic (ACES): light is mixed in linear color and bright parts roll off softly instead of clipping. Off: the classic colors.", Some(PropValue::Bool(look.filmic)), look.filmic != d.filmic, |ui| {
            let r = ui.checkbox(&mut look.filmic, "Filmic (ACES)");
            if r.changed() {
                *k = Some(r.id.value());
            }
        });
        bool_row_action(a, &mut look.filmic, d.filmic, k);
        look_num(ui, rows, "Exposure", "How bright the picture is, before the filmic curve.", &mut look.exposure, d.exposure, (0.1, 4.0), k);
        look_num(ui, rows, "Sky Ambient", "Light from the sky: things facing up take the sky's color, facing down the ground's. 0 = a flat ambient.", &mut look.sky_ambient, d.sky_ambient, (0.0, 2.0), k);
        look_num(ui, rows, "Shadow Softness", "How blurred shadow edges are (GPU). 0 = hard edges.", &mut look.shadow_softness, d.shadow_softness, (0.0, 4.0), k);
        look_num(ui, rows, "SSAO", "Darkens corners and creases where light hardly reaches (GPU). 0 = off.", &mut look.ssao, d.ssao, (0.0, 2.0), k);
        look_num(ui, rows, "SSAO Radius", "How far around a point SSAO looks, in meters.", &mut look.ssao_radius, d.ssao_radius, (0.05, 3.0), k);
        look_num(ui, rows, "Bloom", "Bright parts glow (GPU). 0 = off.", &mut look.bloom, d.bloom, (0.0, 2.0), k);
        look_num(ui, rows, "Bloom Threshold", "How bright a part must be to glow.", &mut look.bloom_threshold, d.bloom_threshold, (0.0, 4.0), k);
        let a = rows.row(ui, "FXAA", "Smooths jagged edges (GPU).", Some(PropValue::Bool(look.fxaa)), look.fxaa != d.fxaa, |ui| {
            let r = ui.checkbox(&mut look.fxaa, "");
            if r.changed() {
                *k = Some(r.id.value());
            }
        });
        bool_row_action(a, &mut look.fxaa, d.fxaa, k);
        fog_rows(ui, rows, &mut look.fog, k);
        wind_rows(ui, rows, &mut look.wind, k);
        ui.label(RichText::new("Soft shadows, SSAO, bloom and FXAA are drawn on the GPU (the game, and the 3D view: Editor Settings). The software renderer shows the filmic colors and sky ambient.").small().color(theme::text_dim()));
    });
}

/// The WorldEnvironment's color grading (after tone mapping).
#[allow(clippy::too_many_arguments)]
fn grade_section(ui: &mut egui::Ui, type_name: &str, rows: &mut Rows, filter: &str, g: &mut rail_render::ColorGrade, k: &mut Option<u64>, pngs: &[String], lut: Option<&str>, lut_change: &mut Option<Option<String>>) {
    let d = rail_render::ColorGrade::NEUTRAL;
    section(ui, type_name, "grading", "Color Grading", filter, |ui| {
        ui.horizontal(|ui| {
            ui.label("Color Table").on_hover_text("A LUT: a PNG strip of 16 slices of 16×16 (256×16; blue from slice to slice, red across, green down). Applied after tone mapping (GPU).");
            let r = egui::ComboBox::from_id_salt("grade_lut").width(150.0).selected_text(lut.unwrap_or("(none)")).show_ui(ui, |ui| {
                if ui.selectable_label(lut.is_none(), "(none)").clicked() {
                    *lut_change = Some(None);
                }
                for p in pngs {
                    if ui.selectable_label(lut == Some(p.as_str()), p.as_str()).clicked() {
                        *lut_change = Some(Some(p.clone()));
                    }
                }
            });
            if let Some(path) = r.response.dnd_release_payload::<String>() {
                if path.to_ascii_lowercase().ends_with(".png") {
                    *lut_change = Some(Some(path.to_string()));
                }
            }
        });
        if g.lut.is_some() {
            look_num(ui, rows, "Table Strength", "How much of the color table is used.", &mut g.lut_strength, d.lut_strength, (0.0, 1.0), k);
        }
        look_num(ui, rows, "Saturation", "1 = as is, 0 = grey, more = more colorful.", &mut g.saturation, d.saturation, (0.0, 2.0), k);
        look_num(ui, rows, "Contrast", "1 = as is; more = darker darks, brighter lights.", &mut g.contrast, d.contrast, (0.5, 2.0), k);
        for (label, tip, c) in [("Shadows Tint", "A color pushed into the dark parts (white = none).", &mut g.shadows), ("Midtones Tint", "A color pushed into the middle (white = none).", &mut g.midtones), ("Highlights Tint", "A color pushed into the bright parts (white = none).", &mut g.highlights)] {
            let a = rows.row(ui, label, tip, None, *c != rail_math::Vec3::ONE, |ui| {
                let mut a = [c.x, c.y, c.z];
                let r = ui.color_edit_button_rgb(&mut a);
                if r.changed() {
                    *c = rail_math::Vec3::new(a[0], a[1], a[2]);
                    *k = Some(r.id.value());
                }
            });
            if a == RowAction::Reset {
                *c = rail_math::Vec3::ONE;
                *k = Some(31);
            }
        }
        look_num(ui, rows, "Tint Strength", "How strong the three tints are.", &mut g.tint_strength, d.tint_strength, (0.0, 1.0), k);
        look_num(ui, rows, "Vignette", "Darker corners. 0 = none.", &mut g.vignette, d.vignette, (0.0, 1.0), k);
        look_num(ui, rows, "Film Grain", "A light noise over the picture (GPU). 0 = none.", &mut g.grain, d.grain, (0.0, 0.5), k);
        ui.label(RichText::new("The software renderer does contrast, tints, saturation and the vignette (not the table or grain).").small().color(theme::text_dim()));
    });
}

/// Height fog rows (under the Look section).
fn fog_rows(ui: &mut egui::Ui, rows: &mut Rows, fog: &mut rail_render::HeightFog, k: &mut Option<u64>) {
    let d = rail_render::HeightFog::OFF;
    ui.add_space(4.0);
    ui.label(RichText::new("Height Fog").strong());
    look_num(ui, rows, "Fog Density", "How thick the fog is at Fog Height (per meter). 0 = no fog. Around 0.02-0.08 hides things 50-150 m away.", &mut fog.density, d.density, (0.0, 0.3), k);
    if !fog.is_on() {
        return;
    }
    let a = rows.row(ui, "Fog Color", "The fog's color (the side away from the sun).", None, fog.color != d.color, |ui| {
        let mut c = [fog.color.x, fog.color.y, fog.color.z];
        let r = ui.color_edit_button_rgb(&mut c);
        if r.changed() {
            fog.color = rail_math::Vec3::new(c[0], c[1], c[2]);
            *k = Some(r.id.value());
        }
    });
    if a == RowAction::Reset {
        fog.color = d.color;
        *k = Some(21);
    }
    look_num(ui, rows, "Fog Height", "World height (y) where the fog is as thick as Fog Density; it is thicker below and thinner above.", &mut fog.height, d.height, (-100.0, 200.0), k);
    look_num(ui, rows, "Height Falloff", "How fast the fog thins out going up (per meter). 0 = the same at every height.", &mut fog.falloff, d.falloff, (0.0, 2.0), k);
    look_num(ui, rows, "Fog Start", "No fog nearer to the camera than this (meters).", &mut fog.start, d.start, (0.0, 200.0), k);
    look_num(ui, rows, "Sun Glow", "How much brighter the fog is looking toward the sun.", &mut fog.sun_scatter, d.sun_scatter, (0.0, 2.0), k);
    look_num(ui, rows, "Volumetric", "Light shafts: the sun's light and shadows in the fog (GPU, drawn at a lower resolution). 0 = off.", &mut fog.volumetric, d.volumetric, (0.0, 2.0), k);
}

fn wind_rows(ui: &mut egui::Ui, rows: &mut Rows, wind: &mut rail_render::Wind, k: &mut Option<u64>) {
    let d = rail_render::Wind::CALM;
    ui.add_space(4.0);
    ui.label(RichText::new("Wind").strong());
    look_num(ui, rows, "Wind Strength", "How far grass, leaves and branches lean (materials with Wind above 0). 0 = calm.", &mut wind.strength, d.strength, (0.0, 2.0), k);
    if wind.strength <= 0.0 {
        return;
    }
    look_num(ui, rows, "Wind Direction", "Where it blows toward, degrees around Y (0 = toward -Z, 90 = toward -X).", &mut wind.direction, d.direction, (-180.0, 180.0), k);
    look_num(ui, rows, "Wind Speed", "How fast it sways.", &mut wind.speed, d.speed, (0.0, 10.0), k);
}

#[allow(clippy::too_many_arguments)]
fn look_num(ui: &mut egui::Ui, rows: &mut Rows, label: &str, tip: &str, field: &mut f32, default: f32, range: (f64, f64), k: &mut Option<u64>) {
    let mut v = *field as f64;
    let a = rows.row(ui, label, tip, Some(PropValue::Num(v)), (*field - default).abs() > 1e-4, |ui| {
        let r = props::slider(ui, &mut v, NumSpec::new(Unit::None, 0.01).range(range.0, range.1).decimals(2), 0.0);
        if r.changed() {
            *field = v as f32;
            *k = Some(r.id.value());
        }
    });
    num_reset(a, field, default, k, |v| (v as f32).clamp(range.0 as f32, range.1 as f32));
}

/// A text field that hands back its text when editing ends (Enter or
/// clicking away) and it changed; while typing, the text lives in egui's
/// memory under `salt`.
fn commit_text(ui: &mut egui::Ui, salt: impl std::hash::Hash, current: &str, width: f32) -> Option<String> {
    let id = ui.make_persistent_id(salt);
    let mut buf: String = ui.data_mut(|d| d.get_temp::<String>(id)).unwrap_or_else(|| current.to_string());
    let r = ui.add(egui::TextEdit::singleline(&mut buf).id(id.with("edit")).desired_width(width));
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, buf));
        return None;
    }
    ui.data_mut(|d| d.remove::<String>(id));
    (r.lost_focus() && buf != current).then_some(buf)
}

fn bool_row_action(a: RowAction, field: &mut bool, default: bool, k: &mut Option<u64>) {
    match a {
        RowAction::Reset => {
            *field = default;
            *k = Some(3);
        }
        RowAction::Paste(PropValue::Bool(b)) => {
            *field = b;
            *k = Some(4);
        }
        _ => {}
    }
}

fn num_reset(a: RowAction, field: &mut f32, default: f32, k: &mut Option<u64>, from_num: impl Fn(f64) -> f32) {
    match a {
        RowAction::Reset => {
            *field = default;
            *k = Some(3);
        }
        RowAction::Paste(PropValue::Num(v)) => {
            *field = from_num(v);
            *k = Some(4);
        }
        _ => {}
    }
}

/// A number row of a Particles3D node (reset and paste included).
#[allow(clippy::too_many_arguments)]
fn particle_num(rows: &mut Rows, ui: &mut egui::Ui, label: &str, tip: &str, field: &mut f32, default: f32, spec: NumSpec, k: &mut Option<u64>) {
    let mut v = *field as f64;
    let a = rows.row(ui, label, tip, Some(PropValue::Num(v)), (*field - default).abs() > 1e-6, |ui| {
        let r = props::num_field(ui, &mut v, spec, 90.0);
        if r.changed() {
            *field = (v as f32).clamp(spec.min as f32, spec.max as f32);
            *k = Some(r.id.value());
        }
    });
    num_reset(a, field, default, k, |x| (x as f32).clamp(spec.min as f32, spec.max as f32));
}

/// A vector row of a Particles3D node (reset and paste included).
#[allow(clippy::too_many_arguments)]
fn particle_vec(rows: &mut Rows, ui: &mut egui::Ui, label: &str, tip: &str, field: &mut Vec3, default: Vec3, spec: NumSpec, k: &mut Option<u64>) {
    let mut s = vec![field.x, field.y, field.z];
    let a = rows.row(ui, label, tip, Some(PropValue::Vec3([s[0], s[1], s[2]])), *field != default, |ui| {
        if let Some(x) = props::vec_fields(ui, &mut s, spec, None) {
            *field = Vec3::new(s[0], s[1], s[2]);
            *k = Some(x.value());
        }
    });
    match a {
        RowAction::Reset => {
            *field = default;
            *k = Some(10);
        }
        RowAction::Paste(PropValue::Vec3(x)) => {
            *field = Vec3::new(x[0], x[1], x[2]);
            *k = Some(11);
        }
        _ => {}
    }
}

fn visibility_section(app: &mut EditorApp, ui: &mut egui::Ui, ids: &[NodeId], type_name: &str) {
    let filter = app.insp.filter.clone();
    let mut set: Option<(bool, u64)> = None;
    let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
    let mut v = app.scene.tree.get(ids[0]).map(|n| n.visible).unwrap_or(true);
    section(ui, type_name, "visibility", "Visibility", &filter, |ui| {
        let a = rows.row(ui, "Visible", "Hide or show this node and its children.", Some(PropValue::Bool(v)), !v, |ui| {
            let r = ui.checkbox(&mut v, "");
            if r.changed() {
                set = Some((v, r.id.value()));
            }
        });
        match a {
            RowAction::Reset => set = Some((true, 5)),
            RowAction::Paste(PropValue::Bool(b)) => set = Some((b, 6)),
            _ => {}
        }
    });
    if let Some((v, _)) = set {
        let key = app.scene.fresh_key();
        app.scene.label_next(if v { "Show" } else { "Hide" });
        for n in ids {
            app.scene.set_visible(*n, v, key);
        }
        app.scene.end_change();
    }
}

// ------------------------------------------------------------------ script

fn script_section(app: &mut EditorApp, ui: &mut egui::Ui, id: NodeId, type_name: &str) {
    let script = app.scene.script_of(id);
    let other_data = app.scene.data(id).filter(|d| d.name() != Some("Script")).map(rail_assets::to_ron);
    let filter = app.insp.filter.clone();
    section(ui, type_name, "script", "Script", &filter, |ui| {
        match &script {
            Some(s) => {
                ui.horizontal(|ui| {
                    let r = ui.label(format!("{}  {s}", icons::SCRIPT_BADGE)).on_hover_text("The script file that runs on this node when the game plays. Drop another .rail file here to replace it.");
                    if let Some(path) = r.dnd_release_payload::<String>() {
                        if path.ends_with(".rail") {
                            app.scene.set_script(id, Some(&path));
                        }
                    }
                });
                ui.horizontal(|ui| {
                    let file = !s.starts_with("plugin:");
                    if ui.add_enabled(file, egui::Button::new(format!("{}  Edit Script", icons::RENAME))).on_hover_text("Open the script in the Script workspace.").clicked() {
                        app.open_script(s);
                    }
                    if ui.button(format!("{}  Detach", icons::DELETE)).on_hover_text("Remove the script from this node (the file stays).").clicked() {
                        app.scene.set_script(id, None);
                        app.log("Script detached.");
                    }
                });
                if !s.starts_with("plugin:") {
                    exports(app, ui, id, s);
                }
            }
            None => {
                ui.label(RichText::new("No script. A script makes the node do things while the game runs.").color(theme::text_dim()));
                let r = ui.add(egui::Button::new(format!("{}  Attach Script…", icons::ADD)).min_size(egui::vec2(150.0, 26.0))).on_hover_text("Create a script for this node from a template, or drop a .rail file from the FileSystem here.");
                if let Some(path) = r.dnd_release_payload::<String>() {
                    if path.ends_with(".rail") {
                        app.scene.set_script(id, Some(&path));
                    }
                } else if r.clicked() {
                    app.dialog = Some(crate::dialogs::Dialog::attach_script(app, id));
                }
                // The project's Rust code (native/): its plugins.
                if rail_editor_model::native::has_native(&app.scene.base) {
                    let names = rail_editor_model::native::plugin_names(&app.scene.base);
                    ui.horizontal(|ui| {
                        ui.label("Rust plugin").on_hover_text("A NodeScript from the project's Rust code (native/src), registered with host.register(\"Name\", ...). It runs when the game plays in a window.");
                        egui::ComboBox::from_id_salt("rust_plugin").selected_text("Attach…").width(140.0).show_ui(ui, |ui| {
                            if names.is_empty() {
                                ui.label("No host.register(\"Name\", ..) in native/src yet.");
                            }
                            for n in &names {
                                if ui.selectable_label(false, n.as_str()).clicked() {
                                    app.scene.set_plugin(id, n);
                                    app.log(format!("Rust plugin {n} attached. It runs when the game plays in a window (Play builds native/ with cargo)."));
                                }
                            }
                        });
                    });
                }
            }
        }
        if let Some(d) = &other_data {
            ui.add_space(4.0);
            ui.label(RichText::new("Game data").color(theme::text_dim())).on_hover_text("Extra data the game's code reads from this node.");
            let mut text = d.clone();
            ui.add(egui::TextEdit::multiline(&mut text).font(egui::TextStyle::Monospace).desired_rows(3).interactive(false));
        }
    });
}

fn num_of(v: &Value) -> Option<f64> {
    v.as_f32().map(|x| x as f64)
}

fn floats(v: &Value, n: usize) -> Option<Vec<f32>> {
    match v {
        Value::Tuple(_, items) if items.len() >= n => items.iter().take(n).map(|x| x.as_f32()).collect(),
        _ => None,
    }
}

/// The script's `@export` variables as properties.
fn exports(app: &mut EditorApp, ui: &mut egui::Ui, id: NodeId, script: &str) {
    let info = app.insp.script_info(&app.scene.base, script);
    if info.exports.is_empty() {
        return;
    }
    ui.add_space(4.0);
    ui.label(RichText::new("Exported variables").family(theme::bold())).on_hover_text("Variables the script marks with @export. Values you change here are saved in the scene.");
    let saved = app.scene.exports_of(id);
    let filter = app.insp.filter.clone();
    for ex in &info.exports {
        let current = saved.iter().find(|(n, _)| *n == ex.name).map(|(_, v)| v.clone()).unwrap_or_else(|| ex.default.clone());
        let changed = saved.iter().any(|(n, v)| *n == ex.name && *v != ex.default);
        let label = pretty(&ex.name);
        let tip = format!("@export var {}: {}. Script default: {}.", ex.name, ex.ty.name(), rail_assets::to_ron(&ex.default));
        let mut set: Option<(Option<Value>, u64, bool)> = None;
        if ex.ty == Ty::Color {
            let c = floats(&current, 3).map(|f| Rgba::new(f[0], f[1], f[2], f.get(3).copied().unwrap_or(1.0))).unwrap_or(Rgba::rgb(1.0, 1.0, 1.0));
            let d = floats(&ex.default, 3).map(|f| Rgba::new(f[0], f[1], f[2], f.get(3).copied().unwrap_or(1.0))).unwrap_or(Rgba::rgb(1.0, 1.0, 1.0));
            color_row(app, ui, ColorTarget::Export(id, ex.name.clone()), &label, &tip, c, d, true, &[]);
            continue;
        }
        let mut rows = Rows { filter: &filter, clip: &mut app.insp.clip };
        let pick_active = app.insp.pick_node.as_ref().is_some_and(|(n, v)| *n == id && *v == ex.name);
        let mut start_pick = false;
        let mut dropped_node: Option<NodeId> = None;
        let files: Vec<String> = app.files.iter().filter(|f| !f.is_dir()).map(|f| f.rel.clone()).collect();
        let value_for_copy = match ex.ty {
            Ty::Int | Ty::Float => num_of(&current).map(PropValue::Num),
            Ty::Bool => match current {
                Value::Bool(b) => Some(PropValue::Bool(b)),
                _ => None,
            },
            Ty::Vec2 => floats(&current, 2).map(|f| PropValue::Vec2([f[0], f[1]])),
            Ty::Vec3 => floats(&current, 3).map(|f| PropValue::Vec3([f[0], f[1], f[2]])),
            _ => current.as_str().map(|s| PropValue::Text(s.to_string())),
        };
        let a = rows.row(ui, &label, &tip, value_for_copy, changed, |ui| match ex.ty {
            Ty::Int | Ty::Float => {
                let mut v = num_of(&current).unwrap_or(0.0);
                let dec = if ex.ty == Ty::Int { 0 } else { 3 };
                let r = match ex.range {
                    Some((lo, hi, step)) => props::slider(ui, &mut v, NumSpec::new(Unit::None, 0.1).range(lo, hi).decimals(dec), step),
                    None => props::num_field(ui, &mut v, NumSpec::new(Unit::None, if ex.ty == Ty::Int { 0.2 } else { 0.05 }).decimals(dec), 110.0),
                };
                if r.changed() {
                    let v = if ex.ty == Ty::Int { v.round() } else { v };
                    set = Some((Some(Value::Num(v)), r.id.value(), false));
                }
            }
            Ty::Bool => {
                let mut b = matches!(current, Value::Bool(true));
                if ui.checkbox(&mut b, "").changed() {
                    set = Some((Some(Value::Bool(b)), 0, true));
                }
            }
            Ty::Vec2 | Ty::Vec3 => {
                let n = if ex.ty == Ty::Vec2 { 2 } else { 3 };
                let mut f = floats(&current, n).unwrap_or(vec![0.0; n]);
                if let Some(k) = props::vec_fields(ui, &mut f, NumSpec::new(Unit::None, 0.05), None) {
                    set = Some((Some(Value::Tuple(None, f.iter().map(|x| Value::Num(*x as f64)).collect())), k.value(), false));
                }
            }
            Ty::NodePath | Ty::Node => {
                let text = current.as_str().unwrap_or("").to_string();
                let r = ui.add(egui::Button::new(format!("{}  {}", icons::NODE_PATH, if text.is_empty() { "Pick a node…".to_string() } else { text.clone() })).selected(pick_active));
                if let Some(n) = r.dnd_release_payload::<NodeId>() {
                    dropped_node = Some(*n);
                }
                if r.on_hover_text("Click, then click a node in the Scene panel (or drag a node here). Esc cancels.").clicked() {
                    start_pick = true;
                }
            }
            _ => {
                let mut text = current.as_str().unwrap_or("").to_string();
                let multi = text.contains('\n') || ex.name.ends_with("_text");
                let r = if multi {
                    ui.add(egui::TextEdit::multiline(&mut text).desired_rows(3).desired_width(ui.available_width() - 30.0))
                } else {
                    ui.add(egui::TextEdit::singleline(&mut text).desired_width(ui.available_width() - 30.0))
                };
                if let Some(path) = r.dnd_release_payload::<String>() {
                    set = Some((Some(Value::str(&format!("res://{path}"))), 0, true));
                } else if r.changed() {
                    set = Some((Some(Value::str(&text)), r.id.value(), false));
                }
                ui.menu_button(icons::FOLDER, |ui| {
                    ui.label(RichText::new("Pick a project file").color(theme::text_dim()));
                    egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                        for f in &files {
                            if ui.button(f).clicked() {
                                set = Some((Some(Value::str(&format!("res://{f}"))), 0, true));
                                ui.close_menu();
                            }
                        }
                    });
                })
                .response
                .on_hover_text("Pick a file from the project (or drag one here from the FileSystem).");
            }
        });
        match a {
            RowAction::Reset => set = Some((None, 0, true)),
            RowAction::Paste(v) => {
                let val = match v {
                    PropValue::Num(x) => Value::Num(x),
                    PropValue::Bool(b) => Value::Bool(b),
                    PropValue::Vec2(f) => Value::Tuple(None, f.iter().map(|x| Value::Num(*x as f64)).collect()),
                    PropValue::Vec3(f) => Value::Tuple(None, f.iter().map(|x| Value::Num(*x as f64)).collect()),
                    PropValue::Text(t) => Value::str(&t),
                    PropValue::Color(_) => continue,
                };
                set = Some((Some(val), 0, true));
            }
            RowAction::None => {}
        }
        if let Some(n) = dropped_node {
            set = Some((Some(Value::str(&node_path(&app.scene, id, n))), 0, true));
        }
        if start_pick {
            app.insp.pick_node = if pick_active { None } else { Some((id, ex.name.clone())) };
        }
        if let Some((v, key, one_shot)) = set {
            let key = if key == 0 { app.scene.fresh_key() } else { key };
            app.scene.label_next(format!("Set {}", ex.name));
            app.scene.set_export(id, &ex.name, v, key);
            if one_shot {
                app.scene.end_change();
            }
        }
    }
}

/// "jump_height" -> "Jump Height" (like Godot).
pub fn pretty(name: &str) -> String {
    name.split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Path from node `from` to node `to`, like `../Wall` or `Child/Sub`.
pub fn node_path(scene: &rail_editor_model::EditScene, from: NodeId, to: NodeId) -> String {
    let chain = |mut n: NodeId| {
        let mut v = vec![n];
        while let Some(p) = scene.parent_of(n) {
            v.push(p);
            n = p;
        }
        v.reverse();
        v
    };
    let (a, b) = (chain(from), chain(to));
    let common = a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count();
    let mut parts: Vec<String> = std::iter::repeat_n("..".to_string(), a.len() - common).collect();
    parts.extend(b[common..].iter().map(|n| scene.name_of(*n).to_string()));
    if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    }
}

// ------------------------------------------------------------------ Node tab

fn node_tab(app: &mut EditorApp, ui: &mut egui::Ui, id: NodeId, kind: &NodeKind) {
    let filter = app.insp.filter.clone();
    section(ui, "node_tab", "signals", &format!("{}  Signals", icons::SIGNAL), &filter, |ui| {
        let mut list: Vec<(String, String)> = Vec::new();
        if matches!(kind, NodeKind::Area { .. } | NodeKind::Area2D { .. }) {
            list.push(("body_entered".into(), "body: Node".into()));
            list.push(("body_exited".into(), "body: Node".into()));
        }
        if let Some(s) = app.scene.script_of(id).filter(|s| !s.starts_with("plugin:")) {
            let info = app.insp.script_info(&app.scene.base, &s);
            for (name, params) in info.signals {
                list.push((name, params.iter().map(|(n, t)| format!("{n}: {}", t.name())).collect::<Vec<_>>().join(", ")));
            }
        }
        if list.is_empty() {
            ui.label(RichText::new("This node has no signals. Declare one in its script: signal hit(damage: int)").color(theme::text_dim()));
        }
        let me = app.scene.name_of(id).to_string();
        for (name, params) in list {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{}  {name}({params})", icons::SIGNAL)).monospace());
                let code = format!("get_node(\"{}\").connect(\"{name}\", self, \"_on_{}_{name}\")", "PATH_TO_".to_string() + &me, me.to_lowercase());
                if ui.small_button(format!("{}  Copy connect code", icons::COPY)).on_hover_text(format!("Copies this line for the script that should react:\n{code}")).clicked() {
                    ui.ctx().copy_text(code);
                    app.log(format!("Copied the connect code for signal “{name}”."));
                }
            });
        }
    });
    section(ui, "node_tab", "groups", &format!("{}  Groups", icons::GROUP), &filter, |ui| {
        let groups = app.scene.groups_of(id);
        let mut remove = None;
        if groups.is_empty() {
            ui.label(RichText::new("Not in any group. Scripts find nodes by group with get_tree_group(\"name\").").color(theme::text_dim()));
        }
        ui.horizontal_wrapped(|ui| {
            for (i, g) in groups.iter().enumerate() {
                if ui.button(format!("{g}  {}", icons::CLEAR)).on_hover_text("Click to remove the node from this group.").clicked() {
                    remove = Some(i);
                }
            }
        });
        let mut add = None;
        ui.horizontal(|ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut app.insp.new_group).hint_text("Group name").desired_width(140.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.button(format!("{}  Add", icons::ADD)).on_hover_text("Put the node in this group.").clicked() || enter) && !app.insp.new_group.trim().is_empty() {
                add = Some(app.insp.new_group.trim().to_string());
            }
        });
        if let Some(i) = remove {
            let mut g = groups.clone();
            g.remove(i);
            let key = app.scene.fresh_key();
            app.scene.label_next("Remove from Group");
            app.scene.set_groups(id, &g, key);
            app.scene.end_change();
        }
        if let Some(name) = add {
            let mut g = groups.clone();
            g.push(name);
            let key = app.scene.fresh_key();
            app.scene.label_next("Add to Group");
            app.scene.set_groups(id, &g, key);
            app.scene.end_change();
            app.insp.new_group.clear();
        }
    });
}

/// The Root Motion rows of an Animator or AnimationTree: the bone (from
/// the parent model's skeleton, or typed in) and whether the engine moves
/// the character by it.
fn root_motion_rows(ui: &mut egui::Ui, rows: &mut Rows, rm: &mut rail_scene::RootMotionSetting, bones: &[String], k: &mut Option<u64>) {
    let cur = rm.bone.as_str().to_string();
    let a = rows.row(
        ui,
        "Root Motion",
        "A bone (usually the hips) whose forward, sideways and turning movement moves the character instead of the model: the nearest KinematicBody3D above it (stopping at walls, climbing slopes and steps), else the model itself. The bone's up and down movement stays in the animation. (off): the animation plays in place as it is.",
        Some(PropValue::Text(cur.clone())),
        !cur.is_empty(),
        |ui| {
            if bones.is_empty() {
                let mut s = cur.clone();
                let r = ui.add(egui::TextEdit::singleline(&mut s).desired_width(140.0).hint_text("bone or track name"));
                if r.changed() {
                    rm.bone = Name::new(s.trim());
                    *k = Some(r.id.value());
                }
            } else {
                let text = if cur.is_empty() { "(off)".to_string() } else { cur.clone() };
                egui::ComboBox::from_id_salt("root_motion_bone").width(140.0).selected_text(text).show_ui(ui, |ui| {
                    let r = ui.selectable_label(cur.is_empty(), "(off)");
                    if r.clicked() {
                        rm.bone = Name::new("");
                        *k = Some(r.id.value());
                    }
                    for b in bones {
                        let r = ui.selectable_label(cur == *b, b.as_str());
                        if r.clicked() {
                            rm.bone = Name::new(b);
                            *k = Some(r.id.value());
                        }
                    }
                });
            }
        },
    );
    if a == RowAction::Reset {
        rm.bone = Name::new("");
        *k = Some(1);
    }
    if rm.bone().is_some() {
        let a = rows.row(ui, "Move Character", "On: the engine moves the character by the root motion. Off: it only measures it; scripts read it with get_root_motion() and get_root_rotation() and move the character themselves.", None, !rm.apply, |ui| {
            let r = ui.checkbox(&mut rm.apply, "");
            if r.changed() {
                *k = Some(r.id.value());
            }
        });
        if a == RowAction::Reset {
            rm.apply = true;
            *k = Some(1);
        }
    }
}
