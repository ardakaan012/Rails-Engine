//! The engine side of Rail Script: node properties, node lookup, groups,
//! signals, simple collision (boxes of mesh nodes) and requests the game
//! handles at the end of the frame (spawn, free, change scene, sound).

use super::value::Val;
use super::vm::Api;
use crate::ScriptCtx;
use rail_math::{Quat, Vec2, Vec3};
use rail_scene::{collide, NodeId, NodeKind, SceneTree, Transform, UiRect, Widget};
use std::rc::Rc;

/// Something the game does after the scripts ran this frame.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    Free(NodeId),
    /// A script changed a TileMap2D's cells: its collisions are made again.
    TilesChanged(NodeId),
    Spawn { path: String, parent: NodeId },
    ChangeScene(String),
    Sound(String),
    /// play_animation(name) / play(name): the node's Animator (or
    /// the node itself, if it is one) plays `name`.
    Animation(NodeId, String),
    /// play(name, fade): cross-fade to `name` over `fade` seconds.
    AnimationFade(NodeId, String, f32),
    /// queue(name): play `name` when the current animation ends.
    AnimationQueue(NodeId, String),
    /// stop(): stop the Animator (the pose stays).
    AnimationStop(NodeId),
    /// Input.set_mouse_mode("captured"/"visible"): hide and lock the cursor
    /// (mouse look) or give it back.
    MouseMode(bool),
    /// seek(seconds): jump to a time in the current animation.
    AnimationSeek(NodeId, f32),
    /// set_speed(x): the Animator plays x times as fast (0: frozen).
    AnimationSpeed(NodeId, f32),
    /// set_param(name, value) on an AnimationTree (or its parent).
    TreeParam(NodeId, String, f32),
    /// travel(state) on an AnimationTree (or its parent).
    TreeTravel(NodeId, String),
    /// grab_focus() on a Button: keyboard focus (Enter presses it).
    UiFocus(NodeId),
    /// Push a RigidBody: an impulse (mass × velocity change).
    Impulse(NodeId, Vec3),
    /// Set a RigidBody's velocity.
    Velocity(NodeId, Vec3),
    /// play(from) on an AudioSource: start (again) `from` seconds in.
    AudioPlay(NodeId, f32),
    /// stop() on an AudioSource.
    AudioStop(NodeId),
    /// Audio.set_bus_volume_db(bus, db) / Audio.set_bus_mute(bus, on).
    BusVolume(String, f32),
    BusMute(String, bool),
    /// restart() on a Particles3D: clear its particles, start again.
    ParticlesRestart(NodeId),
    /// emit_burst(n) on a Particles3D: send out n particles at once.
    ParticlesBurst(NodeId, u32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Connection {
    pub from: NodeId,
    pub signal: Rc<str>,
    pub to: NodeId,
    pub method: Rc<str>,
}

/// An Animator that is playing: its node, the animation, how far it is
/// and how long it is (seconds).
#[derive(Clone, Debug, PartialEq)]
pub struct PlayingAnim {
    pub node: NodeId,
    pub name: Rc<str>,
    pub time: f32,
    pub length: f32,
}

/// State shared by all scripts of a scene.
#[derive(Debug)]
pub struct Bus {
    /// Signals emitted this frame, with their arguments.
    pub signals: Vec<(NodeId, Rc<str>, Vec<Val>)>,
    pub connections: Vec<Connection>,
    pub requests: Vec<Request>,
    pub groups: Vec<(NodeId, Rc<str>)>,
    /// Signals the engine sends (area body_entered / body_exited); they are
    /// delivered at the next update, like signals scripts emit.
    pub incoming: Vec<(NodeId, Rc<str>, Vec<Val>)>,
    /// Bodies that touched a floor in their last move_and_slide.
    pub on_floor: Vec<NodeId>,
    /// ... a wall, a ceiling.
    pub on_wall: Vec<NodeId>,
    pub on_ceiling: Vec<NodeId>,
    /// Root motion of the last animation update: (node, world movement,
    /// turn in radians) for each Animator / AnimationTree with a root
    /// motion bone and the character it moves (set by the engine).
    pub root_motions: Vec<(NodeId, Vec3, f32)>,
    /// Static bodies' Mesh shapes as triangles (set by the engine), for
    /// moves and rays.
    pub meshes: Vec<collide::MeshCollider>,
    /// Frame time of the current update (move_and_slide uses it).
    pub dt: f32,
    /// Function calls the engine asks for (animation events): (node,
    /// function, arguments), made at the next update.
    pub calls: Vec<(NodeId, Rc<str>, Vec<Val>)>,
    /// Animators that are playing (kept up to date by the engine).
    pub playing: Vec<PlayingAnim>,
    /// Size of the game view in pixels (kept up to date by the engine).
    pub screen: rail_math::Vec2,
    /// The cursor is captured (Input.set_mouse_mode("captured")).
    pub mouse_captured: bool,
    /// Current state of every AnimationTree (kept up to date by the engine).
    pub tree_states: Vec<(NodeId, Rc<str>)>,
    /// The UI control with the keyboard focus (kept up to date by the engine).
    pub ui_focus: Option<NodeId>,
    /// AudioSources that are playing (kept up to date by the engine).
    pub audio_playing: Vec<NodeId>,
    /// The mixer's buses: (name, volume dB, muted) (kept up to date by the
    /// engine; changes made by scripts show at once).
    pub audio_buses: Vec<(Rc<str>, f32, bool)>,
    /// Where `user://` (saves) and `res://` (the game's files) are; set by
    /// the engine from the project. Rust plugins use it too:
    /// `ctx.bus.storage.write_val("user://save.ron", &v)`.
    pub storage: crate::storage::Storage,
    /// The scene's navigation: baked NavigationRegion3D floors and the
    /// agents' paths (set up by the engine when the scene loads).
    pub nav: rail_scene::SceneNav,
    /// AnimatedSprite2D animation files, by handle (set by the engine).
    pub sprite_frames: Vec<std::sync::Arc<rail_scene::SpriteFrames>>,
    /// Where the 2D view is (the active Camera2D, set by the engine).
    pub view2d: rail_scene::View2D,
    /// TileMap2D cells, by handle (set by the engine; scripts change them).
    pub tile_cells: Vec<std::sync::Arc<rail_scene::TileCells>>,
    rng: u64,
}

impl Default for Bus {
    fn default() -> Self {
        Bus { signals: Vec::new(), connections: Vec::new(), requests: Vec::new(), groups: Vec::new(), incoming: Vec::new(), on_floor: Vec::new(), on_wall: Vec::new(), on_ceiling: Vec::new(), root_motions: Vec::new(), meshes: Vec::new(), dt: 0.0, calls: Vec::new(), playing: Vec::new(), screen: rail_math::Vec2::new(1280.0, 720.0), mouse_captured: false, tree_states: Vec::new(), ui_focus: None, audio_playing: Vec::new(), audio_buses: Vec::new(), storage: crate::storage::Storage::default(), nav: rail_scene::SceneNav::default(), sprite_frames: Vec::new(), view2d: rail_scene::View2D::FIXED, tile_cells: Vec::new(), rng: 0x9E37_79B9_7F4A_7C15 }
    }
}

impl Bus {
    pub fn next_random(&mut self) -> f64 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        (x >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn parent_of(tree: &SceneTree, n: NodeId) -> Option<NodeId> {
    tree.get(n).and_then(|x| x.parent())
}

fn is_2d(kind: &NodeKind) -> bool {
    match kind {
        NodeKind::Node2D | NodeKind::Sprite2D { .. } | NodeKind::AnimatedSprite2D { .. } | NodeKind::Camera2D { .. } | NodeKind::TileMap2D { .. } | NodeKind::Particles2D { .. } | NodeKind::Area2D { .. } | NodeKind::Control { .. } => true,
        NodeKind::AudioSource { space, .. } => *space == rail_scene::AudioSpace::TwoD,
        NodeKind::StaticBody { body } | NodeKind::RigidBody { body } | NodeKind::KinematicBody { body } => body.flat,
        NodeKind::CollisionShape { flat, .. } | NodeKind::Joint { flat, .. } => *flat,
        _ => false,
    }
}

/// YXZ Euler angles (radians) of a rotation, like the editor shows them.
pub fn to_euler(q: Quat) -> Vec3 {
    let axes = [q.rotate(Vec3::X), q.rotate(Vec3::Y), q.rotate(Vec3::Z)];
    let c = |r: usize, k: usize| axes[k].get(r);
    let x = (-c(1, 2)).clamp(-1.0, 1.0).asin();
    let (y, z) = if c(1, 2).abs() < 0.9999 { (c(0, 2).atan2(c(2, 2)), c(1, 0).atan2(c(1, 1))) } else { ((-c(2, 0)).atan2(c(0, 0)), 0.0) };
    Vec3::new(x, y, z)
}

pub fn from_euler(e: Vec3) -> Quat {
    Quat::from_axis_angle(Vec3::Y, e.y) * Quat::from_axis_angle(Vec3::X, e.x) * Quat::from_axis_angle(Vec3::Z, e.z)
}

fn kind_label(k: &NodeKind) -> &'static str {
    match k {
        NodeKind::Control { widget, .. } => widget.type_name(),
        _ => "not a UI control",
    }
}

/// Where a NavigationAgent3D is: its parent's position (the character
/// it steers), or its own when it has no parent.
fn agent_position(tree: &SceneTree, n: NodeId) -> Vec3 {
    let p = parent_of(tree, n).filter(|p| tree.get(*p).is_some_and(|x| x.parent().is_some())).unwrap_or(n);
    tree.global(p).map_or(Vec3::ZERO, |m| m.transform_point(Vec3::ZERO))
}

fn path_val(points: &[Vec3]) -> Val {
    Val::array(points.iter().map(|p| Val::Vec3(*p)).collect())
}

/// Particles3D properties scripts can read (Godot's names where it has them).
fn particle_prop(p: &rail_scene::EmitterParams, name: &str) -> Option<Val> {
    let f = |x: f32| Val::Float(x as f64);
    let c = |v: Vec3| Val::Color([v.x, v.y, v.z, 1.0]);
    Some(match name {
        "emitting" => Val::Bool(p.emitting),
        "amount" => Val::Int(p.amount as i64),
        "lifetime" => f(p.lifetime),
        "one_shot" => Val::Bool(p.one_shot),
        "explosiveness" => f(p.explosiveness),
        "randomness" => f(p.randomness),
        "direction" => Val::Vec3(p.direction),
        "spread" => f(p.spread),
        "speed_min" | "initial_velocity_min" => f(p.speed_min),
        "speed_max" | "initial_velocity_max" => f(p.speed_max),
        "gravity" => Val::Vec3(p.gravity),
        "damping" => f(p.damping),
        "size" => f(p.size),
        "size_end" => f(p.size_end),
        "color" => c(p.color),
        "color_end" => c(p.color_end),
        "opacity" => f(p.opacity),
        "opacity_end" => f(p.opacity_end),
        "soft" => Val::Bool(p.soft),
        "local_coords" => Val::Bool(p.local_coords),
        _ => return None,
    })
}

/// Set a Particles3D property; false when it is not one of them.
fn set_particle_prop(p: &mut rail_scene::EmitterParams, name: &str, v: &Val) -> Result<bool, String> {
    let num = |v: &Val| v.as_f64().map(|x| x as f32).ok_or_else(|| format!("'{name}' must be a number, not {}", v.ty().name()));
    let col = |v: &Val| match v {
        Val::Color(c) => Ok(Vec3::new(c[0], c[1], c[2])),
        o => Err(format!("'{name}' must be a Color, not {}", o.ty().name())),
    };
    match name {
        "emitting" => p.emitting = v.truthy(),
        "amount" => p.amount = num(v)?.round().max(1.0) as u32,
        "lifetime" => p.lifetime = num(v)?,
        "one_shot" => p.one_shot = v.truthy(),
        "explosiveness" => p.explosiveness = num(v)?,
        "randomness" => p.randomness = num(v)?,
        "direction" => p.direction = vec3_of(v, "direction")?,
        "spread" => p.spread = num(v)?,
        "speed_min" | "initial_velocity_min" => p.speed_min = num(v)?,
        "speed_max" | "initial_velocity_max" => p.speed_max = num(v)?,
        "gravity" => p.gravity = vec3_of(v, "gravity")?,
        "damping" => p.damping = num(v)?,
        "size" => p.size = num(v)?,
        "size_end" => p.size_end = num(v)?,
        "color" => p.color = col(v)?,
        "color_end" => p.color_end = col(v)?,
        "opacity" => p.opacity = num(v)?,
        "opacity_end" => p.opacity_end = num(v)?,
        "soft" => p.soft = v.truthy(),
        "local_coords" => p.local_coords = v.truthy(),
        _ => return Ok(false),
    }
    // speed_max follows speed_min up rather than refusing.
    if name == "speed_min" || name == "initial_velocity_min" {
        p.speed_max = p.speed_max.max(p.speed_min);
    }
    *p = p.sanitized();
    Ok(true)
}

/// Make the Camera2D `n` the one that shows the game (the others stop
/// being current).
fn make_camera_2d_current(tree: &mut SceneTree, n: NodeId) {
    let ids: Vec<NodeId> = tree.iter().filter(|(_, x)| matches!(x.kind, NodeKind::Camera2D { .. })).map(|(id, _)| id).collect();
    for id in ids {
        if let Some(NodeKind::Camera2D { cam }) = tree.get_mut(id).map(|x| &mut x.kind) {
            cam.current = id == n;
        }
    }
}

/// Sprite2D properties scripts can read (Godot's names).
fn sprite_prop(sh: &rail_scene::SpriteSheet, name: &str) -> Option<Val> {
    Some(match name {
        "frame" => Val::Int(sh.frame as i64),
        "hframes" => Val::Int(sh.hframes as i64),
        "vframes" => Val::Int(sh.vframes as i64),
        "flip_h" => Val::Bool(sh.flip_h),
        "flip_v" => Val::Bool(sh.flip_v),
        "opacity" => Val::Float(sh.opacity as f64),
        _ => return None,
    })
}

/// Set a Sprite2D property; false when it is not one of them. A frame past
/// the last wraps around (frame += 1 loops through the sheet).
fn set_sprite_prop(sh: &mut rail_scene::SpriteSheet, name: &str, v: &Val) -> Result<bool, String> {
    let int = |v: &Val| v.as_f64().map(|x| x.round() as i64).ok_or_else(|| format!("'{name}' must be a number, not {}", v.ty().name()));
    match name {
        "frame" => sh.frame = int(v)?.rem_euclid(sh.frames() as i64) as u16,
        "hframes" => sh.hframes = int(v)?.clamp(1, 256) as u16,
        "vframes" => sh.vframes = int(v)?.clamp(1, 256) as u16,
        "flip_h" => sh.flip_h = v.truthy(),
        "flip_v" => sh.flip_v = v.truthy(),
        "opacity" => sh.opacity = v.as_f64().ok_or_else(|| format!("'opacity' must be a number, not {}", v.ty().name()))?.clamp(0.0, 1.0) as f32,
        _ => return Ok(false),
    }
    sh.frame = sh.frame.min(sh.frames() - 1);
    Ok(true)
}

fn color_val(c: rail_math::Vec4) -> Val {
    Val::Color([c.x, c.y, c.z, c.w])
}

/// UI control properties scripts can read.
fn control_prop(rect: &UiRect, w: &Widget, name: &str) -> Option<Val> {
    Some(match (name, *w) {
        ("position", _) => Val::Vec2(Vec2::new(rect.offset[0], rect.offset[1])),
        ("size", _) => Val::Vec2(Vec2::new(rect.offset[2] - rect.offset[0], rect.offset[3] - rect.offset[1])),
        ("value", Widget::ProgressBar { value, .. }) => Val::Float(value as f64),
        ("max_value", Widget::ProgressBar { max, .. }) => Val::Float(max as f64),
        ("disabled", Widget::Button { disabled, .. }) => Val::Bool(disabled),
        ("color", Widget::Panel { color, .. } | Widget::Label { color, .. } | Widget::Button { color, .. }) => color_val(color),
        ("color", Widget::ProgressBar { fill, .. }) => color_val(fill),
        ("color", Widget::TextureRect { tint, .. }) => color_val(tint),
        _ => return None,
    })
}

/// A UI control with a property changed (None: not one of its properties).
fn set_control_prop(mut rect: UiRect, mut w: Widget, name: &str, v: &Val) -> Result<Option<NodeKind>, String> {
    let num = |v: &Val| v.as_f64().map(|x| x as f32).ok_or_else(|| format!("'{name}' must be a number, not {}", v.ty().name()));
    let v2 = |v: &Val| match v {
        Val::Vec2(p) => Ok(*p),
        other => Err(format!("'{name}' must be a Vector2, not {}", other.ty().name())),
    };
    let col = |v: &Val| match v {
        Val::Color(c) => Ok(rail_math::Vec4::new(c[0], c[1], c[2], c[3])),
        other => Err(format!("'{name}' must be a Color, not {}", other.ty().name())),
    };
    match (name, &mut w) {
        ("position", _) => {
            let p = v2(v)?;
            let (dx, dy) = (p.x - rect.offset[0], p.y - rect.offset[1]);
            rect.offset = [rect.offset[0] + dx, rect.offset[1] + dy, rect.offset[2] + dx, rect.offset[3] + dy];
        }
        ("size", _) => {
            let s = v2(v)?;
            rect.offset[2] = rect.offset[0] + s.x;
            rect.offset[3] = rect.offset[1] + s.y;
        }
        ("value", Widget::ProgressBar { value, .. }) => *value = num(v)?,
        ("max_value", Widget::ProgressBar { max, .. }) => *max = num(v)?,
        ("disabled", Widget::Button { disabled, .. }) => *disabled = v.truthy(),
        ("color", Widget::Panel { color, .. } | Widget::Label { color, .. } | Widget::Button { color, .. }) => *color = col(v)?,
        ("color", Widget::ProgressBar { fill, .. }) => *fill = col(v)?,
        ("color", Widget::TextureRect { tint, .. }) => *tint = col(v)?,
        _ => return Ok(None),
    }
    Ok(Some(NodeKind::Control { rect, widget: w }))
}

/// The scene as scripts see it.
pub struct SceneApi<'c, 'a> {
    pub ctx: &'c mut ScriptCtx<'a>,
}

fn vec3_of(v: &Val, what: &str) -> Result<Vec3, String> {
    match v {
        Val::Vec3(x) => Ok(*x),
        Val::Vec2(x) => Ok(Vec3::new(x.x, x.y, 0.0)),
        o => Err(format!("{what} must be a Vec3, not {}", o.ty().name())),
    }
}

/// World-space box of a node that collides: collision shapes, areas and
/// (for scenes without physics nodes) mesh nodes as 1 m boxes.
fn node_box(tree: &SceneTree, n: NodeId) -> Option<(Vec3, Vec3)> {
    let node = tree.get(n)?;
    let half = match node.kind {
        NodeKind::MeshInstance { .. } => Vec3::splat(0.5),
        NodeKind::Area { half, .. } => half,
        NodeKind::Area2D { .. } => return collide::area_box(tree, n),
        NodeKind::CollisionShape { .. } => return collide::shape_box(tree, n),
        _ => return None,
    };
    if !node.visible_in_tree() {
        return None;
    }
    let m = tree.global(n)?;
    let mut lo = Vec3::splat(f32::MAX);
    let mut hi = Vec3::splat(f32::MIN);
    for i in 0..8 {
        let c = Vec3::new(if i & 1 == 0 { -half.x } else { half.x }, if i & 2 == 0 { -half.y } else { half.y }, if i & 4 == 0 { -half.z } else { half.z });
        let p = m.transform_point(c);
        lo = Vec3::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
        hi = Vec3::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
    }
    Some((lo, hi))
}

/// Root motion (used by the engine): move body `n` by world `motion`
/// like `move_and_slide`, without changing its floor / wall state.
pub fn slide_by(tree: &mut SceneTree, bus: &mut Bus, n: NodeId, motion: Vec3) -> Result<(), String> {
    let (mut emitted, mut log) = (Vec::new(), Vec::new());
    let mut ctx = crate::ScriptCtx { tree, node: n, time: 0.0, input: None, emitted: &mut emitted, log: &mut log, bus };
    SceneApi { ctx: &mut ctx }.slide_by(n, motion)
}

/// Surfaces facing up within 45° are floors.
const FLOOR_DOT: f32 = 0.7;
/// Steps up to this high (m) are climbed by `move_and_slide` (3D).
pub const STEP_HEIGHT: f32 = 0.35;
/// Overlap allowed before a move counts as blocked (m).
const PUSH_SLOP: f32 = 1e-3;

/// What a moving node can hit (near its move).
struct Obstacles {
    shapes: Vec<collide::Placed>,
    meshes: Vec<std::sync::Arc<collide::TriMesh>>,
}

impl Obstacles {
    /// The deepest contact of `mine`, moved by `d`, with any obstacle.
    fn deepest(&self, mine: &[collide::Placed], d: Vec3) -> Option<collide::Contact> {
        let mut m = collide::Manifold::default();
        let mut best: Option<collide::Contact> = None;
        let mut keep = |m: &collide::Manifold| {
            if let Some(c) = m.deepest().filter(|c| best.is_none_or(|x| c.depth > x.depth)) {
                best = Some(c);
            }
        };
        for s in mine {
            let s = s.moved(d);
            let b = s.aabb();
            for o in &self.shapes {
                if o.aabb().overlaps(&b) && collide::contact(&s, o, &mut m) {
                    keep(&m);
                }
            }
            for t in &self.meshes {
                if t.contacts(&s, &mut m) {
                    keep(&m);
                }
            }
        }
        best
    }
}

/// An axis-aligned box from its corners.
fn box_at(lo: Vec3, hi: Vec3) -> collide::Placed {
    collide::Placed::new(collide::Geom::Box { half: ((hi - lo) * 0.5).max(Vec3::splat(1e-4)) }, (lo + hi) * 0.5, Quat::IDENTITY)
}

/// A node directly under a body or an area (its parts, not obstacles of their own).
fn in_body(tree: &SceneTree, n: NodeId) -> bool {
    parent_of(tree, n).and_then(|p| tree.get(p)).is_some_and(|p| {
        matches!(p.kind, NodeKind::StaticBody { .. } | NodeKind::RigidBody { .. } | NodeKind::KinematicBody { .. } | NodeKind::Area { .. } | NodeKind::Area2D { .. })
    })
}

fn all_nodes(tree: &SceneTree) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![tree.root()];
    while let Some(n) = stack.pop() {
        out.push(n);
        stack.extend(tree.children(n));
    }
    out
}

fn is_inside(tree: &SceneTree, n: NodeId, ancestor: NodeId) -> bool {
    let mut cur = Some(n);
    while let Some(c) = cur {
        if c == ancestor {
            return true;
        }
        cur = parent_of(tree, c);
    }
    false
}

/// First thing hit by the segment from `a` to `b`: (node, point, distance 0..1).
pub fn raycast(tree: &SceneTree, a: Vec3, b: Vec3, skip: Option<NodeId>) -> Option<(NodeId, Vec3, f32)> {
    raycast_with(tree, &[], a, b, skip).map(|(n, p, t, _)| (n, p, t))
}

/// First thing hit by the segment from `a` to `b`: (node, point, distance
/// 0..1, surface normal). Collision shapes give their body (as in Godot);
/// areas and mesh nodes outside bodies are hit by their boxes; Mesh shapes
/// by their triangles (`meshes`).
pub fn raycast_with(tree: &SceneTree, meshes: &[collide::MeshCollider], a: Vec3, b: Vec3, skip: Option<NodeId>) -> Option<(NodeId, Vec3, f32, Vec3)> {
    let d = b - a;
    let len = d.length();
    if len < 1e-9 {
        return None;
    }
    let dir = d * (1.0 / len);
    let mut best: Option<(NodeId, f32, Vec3)> = None;
    let mut keep = |n: NodeId, hit: Option<(f32, Vec3)>| {
        if let Some((t, normal)) = hit {
            if best.is_none_or(|(_, bt, _)| t < bt) {
                best = Some((n, t, normal));
            }
        }
    };
    for n in all_nodes(tree) {
        if skip.is_some_and(|s| is_inside(tree, n, s)) {
            continue;
        }
        let Some(node) = tree.get(n) else { continue };
        match node.kind {
            NodeKind::CollisionShape { .. } => {
                let owner = collide::owner_of(tree, n).unwrap_or(n);
                keep(owner, collide::placed_shape(tree, n).and_then(|p| collide::ray_placed(a, dir, len, &p)));
            }
            NodeKind::MeshInstance { .. } if in_body(tree, n) => {}
            _ => {
                if let Some((lo, hi)) = node_box(tree, n) {
                    keep(n, collide::ray_placed(a, dir, len, &box_at(lo, hi)));
                }
            }
        }
    }
    for (body, m) in meshes {
        if !skip.is_some_and(|s| is_inside(tree, *body, s)) {
            keep(*body, m.raycast(a, dir, len));
        }
    }
    best.map(|(n, t, normal)| (n, a + dir * t, t / len, normal))
}

impl SceneApi<'_, '_> {
    fn tree(&mut self) -> &mut SceneTree {
        self.ctx.tree
    }

    fn find(&self, from: NodeId, path: &str) -> Option<NodeId> {
        let tree = &*self.ctx.tree;
        let mut cur = if path.starts_with('/') { tree.root() } else { from };
        for part in path.split('/').filter(|p| !p.is_empty()) {
            cur = match part {
                "." => cur,
                ".." => parent_of(tree, cur)?,
                name => tree.children(cur).into_iter().find(|c| tree.get(*c).is_some_and(|n| n.name.as_str() == name))?,
            };
        }
        Some(cur)
    }

    /// The animation playing on `n` (an Animator) or on its
    /// Animator child.
    fn playing_on(&self, n: NodeId) -> Option<Rc<str>> {
        self.playing_info(n).map(|p| p.name.clone())
    }

    /// The node's Animator (the node itself, or its first Animator child).
    fn animator_of(&self, n: NodeId) -> Option<NodeId> {
        let tree = &*self.ctx.tree;
        match tree.get(n)?.kind {
            NodeKind::Animator { .. } => Some(n),
            _ => tree.children(n).find(|c| tree.get(*c).is_some_and(|x| matches!(x.kind, NodeKind::Animator { .. }))),
        }
    }

    fn playing_info(&self, n: NodeId) -> Option<&PlayingAnim> {
        let anim = self.animator_of(n)?;
        self.ctx.bus.playing.iter().find(|p| p.node == anim)
    }

    fn in_group(&self, n: NodeId, g: &str) -> bool {
        self.ctx.bus.groups.iter().any(|(x, y)| *x == n && &**y == g)
    }

    /// Move node `n` by `motion` until it touches something solid. Returns
    /// the surface normal when it was stopped. Solid: collision shapes of
    /// static and kinematic bodies on a layer in the mover's mask, and mesh
    /// nodes; areas never block, rigid bodies are pushed by the physics. The mover is the box around its own shapes (or its mesh).
    /// The shapes `n` moves with (its collision shapes; else a box around it).
    fn mover_shapes(&self, n: NodeId) -> Vec<collide::Placed> {
        let tree = &*self.ctx.tree;
        let mine: Vec<collide::Placed> = tree.children(n).filter_map(|c| collide::placed_shape(tree, c)).collect();
        if !mine.is_empty() {
            return mine;
        }
        let (lo, hi) = node_box(tree, n).unwrap_or_else(|| {
            let p = tree.global(n).map(|m| m.transform_point(Vec3::ZERO)).unwrap_or(Vec3::ZERO);
            (p - Vec3::splat(0.25), p + Vec3::splat(0.25))
        });
        vec![box_at(lo, hi)]
    }

    /// What blocks `n` near `reach`: shapes of bodies on layers its mask
    /// has (areas never block; rigid bodies are pushed by the physics
    /// instead), mesh nodes outside bodies (scenes without physics: their
    /// boxes), and Mesh shapes' triangles.
    fn obstacles(&self, n: NodeId, reach: &collide::Aabb3) -> Obstacles {
        let tree = &*self.ctx.tree;
        let mask = collide::mask_of(tree, n);
        let mut shapes = Vec::new();
        for o in all_nodes(tree) {
            if is_inside(tree, o, n) || is_inside(tree, n, o) {
                continue;
            }
            let Some(node) = tree.get(o) else { continue };
            let placed = match node.kind {
                NodeKind::CollisionShape { .. } => {
                    let Some(owner) = collide::owner_of(tree, o) else { continue };
                    if tree.get(owner).is_some_and(|x| collide::is_area(&x.kind) || matches!(x.kind, NodeKind::RigidBody { .. })) || mask & collide::layer_of(tree, owner) == 0 {
                        continue;
                    }
                    collide::placed_shape(tree, o)
                }
                NodeKind::MeshInstance { .. } if !in_body(tree, o) => node_box(tree, o).map(|(lo, hi)| box_at(lo, hi)),
                _ => None,
            };
            if let Some(p) = placed.filter(|p| p.aabb().overlaps(reach)) {
                shapes.push(p);
            }
        }
        let meshes = self.ctx.bus.meshes.iter().filter(|(b, m)| *b != n && !is_inside(tree, n, *b) && mask & collide::layer_of(tree, *b) != 0 && m.bounds().is_some_and(|x| x.overlaps(reach))).map(|(_, m)| m.clone()).collect();
        Obstacles { shapes, meshes }
    }

    /// Move `n` by `motion` until it touches something; the surface's
    /// normal when it did. Starting inside something, it is pushed out first.
    fn sweep(&mut self, n: NodeId, motion: Vec3) -> Result<Option<Vec3>, String> {
        let local = self.ctx.tree.local(n).ok_or("node was removed")?;
        let mine = self.mover_shapes(n);
        let near = mine.iter().map(|p| p.aabb()).reduce(|a, b| a.union(&b)).ok_or("no shape")?;
        let moved = collide::Aabb3 { min: near.min + motion, max: near.max + motion };
        let near = near.union(&moved);
        let reach = collide::Aabb3 { min: near.min - Vec3::splat(0.5), max: near.max + Vec3::splat(0.5) };
        let obs = self.obstacles(n, &reach);
        // Pushed out of what it is already inside (moved, spawned there).
        let mut start = Vec3::ZERO;
        for _ in 0..4 {
            match obs.deepest(&mine, start) {
                Some(c) if c.depth > PUSH_SLOP => start += c.normal * (c.depth - PUSH_SLOP * 0.5),
                _ => break,
            }
        }
        let blocked = |d: Vec3| obs.deepest(&mine, start + d).is_some_and(|c| c.depth > PUSH_SLOP);
        // Step along the motion in pieces smaller than the shape, so a fast
        // move cannot jump through a thin wall.
        let size = mine
            .iter()
            .map(|p| {
                let b = p.aabb();
                let e = b.max - b.min;
                e.x.min(e.y).min(e.z)
            })
            .fold(f32::MAX, f32::min)
            .max(0.05);
        let steps = ((motion.length() / (size * 0.5)).ceil() as usize).clamp(1, 256);
        let first = (1..=steps).map(|i| i as f32 / steps as f32).find(|t| blocked(motion * *t));
        let (moved_by, normal) = match first {
            None => (start + motion, None),
            Some(hit_t) => {
                let (mut lo, mut hi) = (hit_t - 1.0 / steps as f32, hit_t);
                for _ in 0..14 {
                    let mid = (lo + hi) * 0.5;
                    if blocked(motion * mid) {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                let normal = obs.deepest(&mine, start + motion * hi).map(|c| c.normal).unwrap_or(-motion.normalize_or_zero());
                // Rest a little off the surface (half the slop), so the next
                // move along it is not blocked by rounding.
                let mut at = start + motion * lo;
                if let Some(c) = obs.deepest(&mine, at).filter(|c| c.depth > PUSH_SLOP * 0.5) {
                    at += c.normal * (c.depth - PUSH_SLOP * 0.5);
                }
                (at, Some(normal))
            }
        };
        // World offset into the parent's space.
        let tree = &mut *self.ctx.tree;
        let d = match parent_of(tree, n).and_then(|p| tree.global(p)) {
            Some(m) => m.inverse().transform_vector(moved_by),
            None => moved_by,
        };
        tree.set_local(n, Transform { pos: local.pos + d, ..local });
        tree.update_transforms();
        Ok(normal)
    }

    /// Climb a step in the way (3D): up, along, then down onto it.
    /// Root motion: move `n` by `motion` (world, horizontal) like
    /// move_and_slide — along walls, up slopes, up steps when on a floor —
    /// without changing what is_on_floor() and the like say.
    fn slide_by(&mut self, n: NodeId, motion: Vec3) -> Result<(), String> {
        let up = Vec3::Y;
        let on_floor = self.ctx.bus.on_floor.contains(&n);
        let mut motion = motion;
        for _ in 0..4 {
            if motion.length() < 1e-6 {
                break;
            }
            let at = |me: &Self| me.ctx.tree.global(n).map(|g| g.transform_point(Vec3::ZERO)).unwrap_or(Vec3::ZERO);
            let before = at(self);
            let Some(normal) = self.sweep(n, motion)? else { break };
            let rest = motion - (at(self) - before);
            let facing = normal.dot(up);
            let h = rest - up * rest.dot(up);
            if facing > FLOOR_DOT {
                motion = h - up * (h.dot(normal) / facing);
            } else if facing >= -FLOOR_DOT && on_floor && self.try_step(n, h, up)? {
                break;
            } else {
                motion = rest - normal * rest.dot(normal);
            }
        }
        Ok(())
    }

    fn try_step(&mut self, n: NodeId, along: Vec3, up: Vec3) -> Result<bool, String> {
        if along.length() < 1e-4 {
            return Ok(false);
        }
        let saved = self.ctx.tree.local(n).ok_or("node was removed")?;
        let at = |me: &Self| me.ctx.tree.global(n).map(|g| g.transform_point(Vec3::ZERO)).unwrap_or(Vec3::ZERO);
        let p0 = at(self);
        self.sweep(n, up * STEP_HEIGHT)?;
        let rise = (at(self) - p0).dot(up);
        let before = at(self);
        self.sweep(n, along)?;
        let went = at(self) - before;
        let landed = self.sweep(n, -up * (rise + 0.05))?;
        let ok = rise > 0.02 && went.length() > along.length() * 0.5 && landed.is_some_and(|nn| nn.dot(up) > FLOOR_DOT);
        if !ok {
            self.ctx.tree.set_local(n, saved);
            self.ctx.tree.update_transforms();
        }
        Ok(ok)
    }

    fn move_and_collide(&mut self, n: NodeId, motion: Vec3) -> Result<bool, String> {
        Ok(self.sweep(n, motion)?.is_some())
    }

    /// Move with `velocity` for this frame, sliding along what it touches.
    /// Returns the velocity left after the hits (into-wall parts removed).
    /// A floor faces up (+Y in 3D, -Y in 2D where y points down) within 45°:
    /// on a floor it does not slide down the slope, and in 3D it climbs
    /// steps up to `STEP_HEIGHT`.
    fn move_and_slide(&mut self, n: NodeId, velocity: Vec3, flat: bool) -> Result<Vec3, String> {
        let dt = self.ctx.bus.dt;
        let up = if flat { -Vec3::Y } else { Vec3::Y };
        let was_on_floor = self.ctx.bus.on_floor.contains(&n);
        let mut vel = velocity;
        let mut motion = velocity * dt;
        let (mut floor, mut wall, mut ceiling): (Option<Vec3>, bool, bool) = (None, false, false);
        for _ in 0..4 {
            if motion.length() < 1e-6 {
                break;
            }
            let before = self.ctx.tree.global(n).map(|g| g.transform_point(Vec3::ZERO)).ok_or("node was removed")?;
            let Some(normal) = self.sweep(n, motion)? else { break };
            let moved = self.ctx.tree.global(n).map(|g| g.transform_point(Vec3::ZERO)).unwrap_or(before) - before;
            let rest = motion - moved;
            let facing = normal.dot(up);
            if facing > FLOOR_DOT {
                floor = Some(normal);
                // Keep going along the ground (not down the slope).
                let h = rest - up * rest.dot(up);
                motion = h - up * (h.dot(normal) / facing);
            } else {
                if facing < -FLOOR_DOT {
                    ceiling = true;
                } else {
                    wall = true;
                    let h = rest - up * rest.dot(up);
                    if !flat && (was_on_floor || floor.is_some()) && self.try_step(n, h, up)? {
                        floor = floor.or(Some(up));
                        motion = up * rest.dot(up).min(0.0);
                        continue;
                    }
                }
                motion = rest - normal * rest.dot(normal);
            }
            let vn = vel.dot(normal);
            if vn < 0.0 {
                vel -= normal * vn;
            }
        }
        if let Some(nf) = floor {
            // Standing still on a slope stays still: no slide from gravity.
            if vel.dot(up) <= 0.0 {
                let h = vel - up * vel.dot(up);
                vel = h - up * (h.dot(nf) / nf.dot(up));
            }
        }
        let bus = &mut *self.ctx.bus;
        for (list, on) in [(&mut bus.on_floor, floor.is_some()), (&mut bus.on_wall, wall), (&mut bus.on_ceiling, ceiling)] {
            list.retain(|x| *x != n);
            if on {
                list.push(n);
            }
        }
        Ok(vel)
    }
}

impl Api for SceneApi<'_, '_> {
    fn get_prop(&mut self, n: NodeId, name: &str) -> Result<Val, String> {
        let tree = &*self.ctx.tree;
        let node = tree.get(n).ok_or("this node was removed")?;
        if name == "text" {
            return Ok(Val::str(tree.text(n)));
        }
        if let NodeKind::Control { rect, widget } = node.kind {
            if let Some(v) = control_prop(&rect, &widget, name) {
                return Ok(v);
            }
        }
        if let NodeKind::Particles3D { params } | NodeKind::Particles2D { params } = node.kind {
            if let Some(v) = particle_prop(&params, name) {
                return Ok(v);
            }
        }
        if let NodeKind::BoneIK { ik } = node.kind {
            if name == "influence" {
                return Ok(Val::Float(ik.influence as f64));
            }
        }
        if let NodeKind::Camera2D { cam } = node.kind {
            match name {
                "zoom" => return Ok(Val::Float(cam.zoom as f64)),
                "offset" => return Ok(Val::Vec2(cam.offset)),
                "position_smoothing_speed" => return Ok(Val::Float(cam.smoothing as f64)),
                "limit_left" => return Ok(Val::Float(cam.limits[0] as f64)),
                "limit_top" => return Ok(Val::Float(cam.limits[1] as f64)),
                "limit_right" => return Ok(Val::Float(cam.limits[2] as f64)),
                "limit_bottom" => return Ok(Val::Float(cam.limits[3] as f64)),
                "current" => return Ok(Val::Bool(self.ctx.bus.view2d.camera == Some(n))),
                _ => {}
            }
        }
        if let NodeKind::AnimatedSprite2D { frames, playback, .. } = node.kind {
            let anim = self.ctx.bus.sprite_frames.get(frames.0 as usize).and_then(|f| f.anims.get(playback.current as usize));
            match name {
                "animation" => return Ok(Val::str(anim.map(|a| a.name.as_str()).unwrap_or(""))),
                "speed_scale" => return Ok(Val::Float(playback.speed as f64)),
                "autoplay" => return Ok(Val::str(playback.autoplay.as_str())),
                // In an animation, frame counts its frames (like Godot).
                "frame" if anim.is_some() => return Ok(Val::Int(playback.step as i64)),
                _ => {}
            }
        }
        if let Some((_, _, _, sheet)) = node.kind.sprite() {
            if let Some(v) = sprite_prop(&sheet, name) {
                return Ok(v);
            }
        }
        if let NodeKind::NavAgent { agent } = node.kind {
            match name {
                "target_position" => return Ok(Val::Vec3(self.ctx.bus.nav.target(n).unwrap_or_else(|| agent_position(tree, n)))),
                "path_desired_distance" => return Ok(Val::Float(agent.path_distance as f64)),
                "target_desired_distance" => return Ok(Val::Float(agent.target_distance as f64)),
                _ => {}
            }
        }
        if let NodeKind::AudioSource { volume_db, pitch, bus, .. } = node.kind {
            match name {
                "volume_db" => return Ok(Val::Float(volume_db as f64)),
                "pitch_scale" => return Ok(Val::Float(pitch as f64)),
                "bus" => return Ok(Val::str(bus.as_str())),
                "playing" => return Ok(Val::Bool(self.ctx.bus.audio_playing.contains(&n))),
                _ => {}
            }
        }
        if matches!(name, "value" | "max_value" | "disabled" | "size" | "volume_db" | "pitch_scale" | "bus" | "playing") {
            return Err(format!("'{}' ({}) has no property '{name}'", node.name.as_str(), kind_label(&node.kind)));
        }
        let two = is_2d(&node.kind);
        let t = tree.local(n).ok_or("this node was removed")?;
        Ok(match name {
            "position" => {
                if two {
                    Val::Vec2(Vec2::new(t.pos.x, t.pos.y))
                } else {
                    Val::Vec3(t.pos)
                }
            }
            "rotation" | "rotation_degrees" => {
                let e = to_euler(t.rot);
                let k = if name == "rotation" { 1.0 } else { 180.0 / std::f32::consts::PI };
                if two {
                    Val::Float((e.z * k) as f64)
                } else {
                    Val::Vec3(e * k)
                }
            }
            "scale" => {
                if two {
                    Val::Vec2(Vec2::new(t.scale.x, t.scale.y))
                } else {
                    Val::Vec3(t.scale)
                }
            }
            "global_position" => {
                let p = tree.global(n).map(|m| m.transform_point(Vec3::ZERO)).unwrap_or(t.pos);
                if two {
                    Val::Vec2(Vec2::new(p.x, p.y))
                } else {
                    Val::Vec3(p)
                }
            }
            "visible" => Val::Bool(node.visible),
            "name" => Val::str(node.name.as_str()),
            "color" => match node.kind {
                NodeKind::MeshInstance { tint, .. } => Val::Color([tint.x, tint.y, tint.z, 1.0]),
                NodeKind::Sprite2D { color, sheet, .. } | NodeKind::AnimatedSprite2D { color, sheet, .. } => Val::Color([color.x, color.y, color.z, sheet.opacity]),
                NodeKind::Light { color, .. } => Val::Color([color.x, color.y, color.z, 1.0]),
                _ => return Err(format!("'{}' has no color", node.name.as_str())),
            },
            other => return Err(format!("a node has no property '{other}'")),
        })
    }

    fn set_prop(&mut self, n: NodeId, name: &str, v: &Val) -> Result<(), String> {
        let sprite_frames = match self.ctx.tree.get(n).map(|x| x.kind) {
            Some(NodeKind::AnimatedSprite2D { frames, .. }) => self.ctx.bus.sprite_frames.get(frames.0 as usize).cloned(),
            _ => None,
        };
        let tree = self.tree();
        let node = *tree.get(n).ok_or("this node was removed")?;
        if name == "text" {
            let t = match v {
                Val::Str(s) => s.to_string(),
                other => other.to_string(),
            };
            tree.set_text(n, &t);
            return Ok(());
        }
        if let NodeKind::Control { rect, widget } = node.kind {
            if let Some(kind) = set_control_prop(rect, widget, name, v)? {
                if let Some(m) = tree.get_mut(n) {
                    m.kind = kind;
                }
                return Ok(());
            }
        }
        if let NodeKind::NavAgent { mut agent } = node.kind {
            let num = |v: &Val| v.as_f64().map(|x| x as f32).ok_or_else(|| format!("'{name}' must be a number, not {}", v.ty().name()));
            match name {
                "target_position" => {
                    let t = vec3_of(v, "target_position")?;
                    self.ctx.bus.nav.set_target(n, t);
                    return Ok(());
                }
                "path_desired_distance" | "target_desired_distance" => {
                    let x = num(v)?.max(0.01);
                    if name == "path_desired_distance" {
                        agent.path_distance = x;
                    } else {
                        agent.target_distance = x;
                    }
                    if let Some(m) = self.tree().get_mut(n) {
                        m.kind = NodeKind::NavAgent { agent };
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
        if let NodeKind::Particles3D { mut params } | NodeKind::Particles2D { mut params } = node.kind {
            if set_particle_prop(&mut params, name, v)? {
                if let Some(m) = tree.get_mut(n) {
                    if let NodeKind::Particles3D { params: p } | NodeKind::Particles2D { params: p } = &mut m.kind {
                        *p = params;
                    }
                }
                return Ok(());
            }
        }
        if let NodeKind::BoneIK { mut ik } = node.kind {
            if name == "influence" {
                ik.influence = v.as_f64().ok_or_else(|| format!("'influence' must be a number, not {}", v.ty().name()))?.clamp(0.0, 1.0) as f32;
                if let Some(m) = self.tree().get_mut(n) {
                    m.kind = NodeKind::BoneIK { ik };
                }
                return Ok(());
            }
        }
        if let NodeKind::Camera2D { mut cam } = node.kind {
            let num = |v: &Val| v.as_f64().map(|x| x as f32).ok_or_else(|| format!("'{name}' must be a number, not {}", v.ty().name()));
            let mut handled = true;
            match name {
                "zoom" => cam.zoom = match v {
                    Val::Vec2(z) => z.x,
                    other => num(other)?,
                }
                .clamp(0.01, 100.0),
                "offset" => match v {
                    Val::Vec2(o) => cam.offset = *o,
                    other => return Err(format!("'offset' must be a Vec2, not {}", other.ty().name())),
                },
                "position_smoothing_speed" => cam.smoothing = num(v)?.max(0.0),
                "limit_left" => cam.limits[0] = num(v)?,
                "limit_top" => cam.limits[1] = num(v)?,
                "limit_right" => cam.limits[2] = num(v)?,
                "limit_bottom" => cam.limits[3] = num(v)?,
                "current" => {
                    let on = v.truthy();
                    if on {
                        make_camera_2d_current(tree, n);
                    }
                    cam.current = on;
                }
                _ => handled = false,
            }
            if handled {
                if let Some(m) = tree.get_mut(n) {
                    m.kind = NodeKind::Camera2D { cam };
                }
                return Ok(());
            }
        }
        if let NodeKind::AnimatedSprite2D { mut playback, .. } = node.kind {
            let f = sprite_frames;
            let mut handled = true;
            match name {
                "animation" => {
                    let f = f.as_ref().ok_or("this AnimatedSprite2D has no animations file")?;
                    let name = match v {
                        Val::Str(s) => s.to_string(),
                        other => return Err(format!("'animation' must be a String, not {}", other.ty().name())),
                    };
                    let was = playback.playing;
                    rail_scene::sprite_anim::play(&mut playback, f, &name)?;
                    playback.playing = was;
                }
                "speed_scale" => playback.speed = v.as_f64().ok_or("'speed_scale' must be a number")?.clamp(0.0, 100.0) as f32,
                "frame" if f.as_ref().is_some_and(|f| f.anims.get(playback.current as usize).is_some()) => {
                    let len = f.as_ref().and_then(|f| f.anims.get(playback.current as usize)).map(|a| a.frames.len()).unwrap_or(1).max(1);
                    playback.step = (v.as_f64().ok_or("'frame' must be a number")?.round() as i64).rem_euclid(len as i64) as u16;
                    playback.time = 0.0;
                }
                _ => handled = false,
            }
            if handled {
                if let Some(NodeKind::AnimatedSprite2D { sheet, playback: p, .. }) = tree.get_mut(n).map(|m| &mut m.kind) {
                    *p = playback;
                    if let Some(fr) = f.as_ref().and_then(|f| rail_scene::sprite_anim::shown_frame(&playback, f)) {
                        sheet.frame = fr.min(sheet.frames() - 1);
                    }
                }
                return Ok(());
            }
        }
        if let Some((_, _, _, mut sheet)) = node.kind.sprite() {
            if set_sprite_prop(&mut sheet, name, v)? {
                if let Some((_, _, _, s)) = tree.get_mut(n).and_then(|m| m.kind.sprite_mut()) {
                    *s = sheet;
                }
                return Ok(());
            }
        }
        if let NodeKind::AudioSource { stream, space, mut volume_db, mut pitch, autoplay, looping, mut bus, unit_size, max_distance } = node.kind {
            let num = |v: &Val| v.as_f64().map(|x| x as f32).ok_or_else(|| format!("'{name}' must be a number, not {}", v.ty().name()));
            match name {
                "volume_db" => volume_db = num(v)?.clamp(-80.0, 24.0),
                "pitch_scale" => pitch = num(v)?.clamp(0.01, 16.0),
                "bus" => bus = rail_scene::Name::new(v.as_str().ok_or("'bus' is the name of a bus, like \"Music\"")?),
                "playing" => return Err("'playing' can only be read: call play() or stop()".into()),
                _ => {}
            }
            if matches!(name, "volume_db" | "pitch_scale" | "bus") {
                if let Some(m) = tree.get_mut(n) {
                    m.kind = NodeKind::AudioSource { stream, space, volume_db, pitch, autoplay, looping, bus, unit_size, max_distance };
                }
                return Ok(());
            }
        }
        if matches!(name, "value" | "max_value" | "disabled" | "size" | "volume_db" | "pitch_scale" | "bus" | "playing") {
            return Err(format!("'{}' ({}) has no property '{name}'", node.name.as_str(), kind_label(&node.kind)));
        }
        let mut t = tree.local(n).ok_or("this node was removed")?;
        let two = is_2d(&node.kind);
        let num = |v: &Val| v.as_f64().map(|x| x as f32).ok_or_else(|| format!("'{name}' must be a number, not {}", v.ty().name()));
        match name {
            "position" => {
                let p = vec3_of(v, "position")?;
                t.pos = if two { Vec3::new(p.x, p.y, t.pos.z) } else { p };
            }
            "rotation" | "rotation_degrees" => {
                let k = if name == "rotation" { 1.0 } else { std::f32::consts::PI / 180.0 };
                t.rot = if two { Quat::from_axis_angle(Vec3::Z, num(v)? * k) } else { from_euler(vec3_of(v, name)? * k) };
            }
            "scale" => {
                let s = vec3_of(v, "scale")?;
                t.scale = if two { Vec3::new(s.x, s.y, t.scale.z) } else { s };
            }
            "visible" => {
                tree.set_visible(n, v.truthy());
                return Ok(());
            }
            "name" => return Err("'name' can only be read while the game runs".into()),
            "global_position" => return Err("'global_position' can only be read; set 'position' instead".into()),
            "color" => {
                let Val::Color(c) = v else { return Err(format!("'color' must be a Color, not {}", v.ty().name())) };
                let rgb = Vec3::new(c[0], c[1], c[2]);
                let kind = match node.kind {
                    NodeKind::MeshInstance { mesh, shading, material, .. } => NodeKind::MeshInstance { mesh, tint: rgb, shading, material },
                    // A sprite's alpha is its opacity.
                    NodeKind::Sprite2D { texture, size, mut sheet, .. } => {
                        sheet.opacity = c[3].clamp(0.0, 1.0);
                        NodeKind::Sprite2D { texture, size, color: rgb, sheet }
                    }
                    NodeKind::AnimatedSprite2D { texture, size, mut sheet, frames, playback, .. } => {
                        sheet.opacity = c[3].clamp(0.0, 1.0);
                        NodeKind::AnimatedSprite2D { texture, size, color: rgb, sheet, frames, playback }
                    }
                    NodeKind::Light { intensity, range, shadow, .. } => NodeKind::Light { color: rgb, intensity, range, shadow },
                    _ => return Err(format!("'{}' has no color", node.name.as_str())),
                };
                if let Some(m) = tree.get_mut(n) {
                    m.kind = kind;
                }
                return Ok(());
            }
            other => return Err(format!("a node has no property '{other}'")),
        }
        tree.set_local(n, t);
        tree.update_transforms();
        Ok(())
    }

    fn node_call(&mut self, n: NodeId, m: &str, a: &[Val]) -> Result<Val, String> {
        let text = |i: usize| a.get(i).and_then(|v| v.as_str()).map(str::to_string).ok_or_else(|| format!("{m}() needs text as argument {}", i + 1));
        if !self.ctx.tree.contains(n) {
            return Err(format!("cannot call {m}() on a node that was removed"));
        }
        Ok(match m {
            "get_node" => {
                let p = text(0)?;
                match self.find(n, &p) {
                    Some(x) => Val::Node(x),
                    None => {
                        let from = self.ctx.tree.get(n).map(|x| x.name.as_str().to_string()).unwrap_or_default();
                        return Err(format!("no node at '{p}' (looking from '{from}')"));
                    }
                }
            }
            "get_parent" => parent_of(self.ctx.tree, n).map(Val::Node).unwrap_or_default(),
            "get_children" => Val::array(self.ctx.tree.children(n).map(Val::Node).collect()),
            "queue_free" => {
                self.ctx.bus.requests.push(Request::Free(n));
                Val::Null
            }
            "emit" => {
                let name: Rc<str> = text(0)?.into();
                self.ctx.emitted.push((n, name.clone()));
                self.ctx.bus.signals.push((n, name, a[1..].to_vec()));
                Val::Null
            }
            "connect" => {
                let signal: Rc<str> = text(0)?.into();
                let Some(Val::Node(to)) = a.get(1) else { return Err("connect(signal, node, method) needs a node as the second argument".into()) };
                let method: Rc<str> = text(2)?.into();
                let c = Connection { from: n, signal, to: *to, method };
                if !self.ctx.bus.connections.contains(&c) {
                    self.ctx.bus.connections.push(c);
                }
                Val::Null
            }
            "add_to_group" => {
                let g = text(0)?;
                if !self.in_group(n, &g) {
                    self.ctx.bus.groups.push((n, g.into()));
                }
                Val::Null
            }
            "remove_from_group" => {
                let g = text(0)?;
                self.ctx.bus.groups.retain(|(x, y)| !(*x == n && **y == *g));
                Val::Null
            }
            "is_in_group" => Val::Bool(self.in_group(n, &text(0)?)),
            "get_tree_group" => {
                let g = text(0)?;
                let tree = &*self.ctx.tree;
                Val::array(self.ctx.bus.groups.iter().filter(|(x, y)| **y == *g && tree.contains(*x)).map(|(x, _)| Val::Node(*x)).collect())
            }
            "move_and_collide" => Val::Bool(self.move_and_collide(n, vec3_of(a.first().unwrap_or(&Val::Null), "the motion")?)?),
            "move_and_slide" => {
                let v = a.first().unwrap_or(&Val::Null);
                let flat = matches!(v, Val::Vec2(_)) || self.ctx.tree.get(n).is_some_and(|x| is_2d(&x.kind));
                let out = self.move_and_slide(n, vec3_of(v, "the velocity")?, flat)?;
                if flat {
                    Val::Vec2(Vec2::new(out.x, out.y))
                } else {
                    Val::Vec3(out)
                }
            }
            "is_on_floor" => Val::Bool(self.ctx.bus.on_floor.contains(&n)),
            "is_on_wall" => Val::Bool(self.ctx.bus.on_wall.contains(&n)),
            "is_on_ceiling" => Val::Bool(self.ctx.bus.on_ceiling.contains(&n)),
            "get_root_motion" => Val::Vec3(self.ctx.bus.root_motions.iter().find(|r| r.0 == n).map_or(Vec3::ZERO, |r| r.1)),
            "get_root_rotation" => Val::Float(self.ctx.bus.root_motions.iter().find(|r| r.0 == n).map_or(0.0, |r| r.2) as f64),
            "apply_impulse" => {
                let v = vec3_of(a.first().unwrap_or(&Val::Null), "the impulse")?;
                self.ctx.bus.requests.push(Request::Impulse(n, v));
                Val::Null
            }
            "set_linear_velocity" => {
                let v = vec3_of(a.first().unwrap_or(&Val::Null), "the velocity")?;
                self.ctx.bus.requests.push(Request::Velocity(n, v));
                Val::Null
            }
            "raycast" => {
                let from = vec3_of(a.first().unwrap_or(&Val::Null), "the start")?;
                let to = vec3_of(a.get(1).unwrap_or(&Val::Null), "the end")?;
                match raycast_with(self.ctx.tree, &self.ctx.bus.meshes, from, to, Some(n)) {
                    Some((hit, p, _, normal)) => Val::dict(vec![(Val::str("node"), Val::Node(hit)), (Val::str("position"), Val::Vec3(p)), (Val::str("normal"), Val::Vec3(normal))]),
                    None => Val::dict(Vec::new()),
                }
            }
            "spawn_scene" => {
                let parent = parent_of(self.ctx.tree, n).unwrap_or(n);
                self.ctx.bus.requests.push(Request::Spawn { path: text(0)?, parent });
                Val::Null
            }
            "change_scene" => {
                self.ctx.bus.requests.push(Request::ChangeScene(text(0)?));
                Val::Null
            }
            "play_sound" => {
                self.ctx.bus.requests.push(Request::Sound(text(0)?));
                Val::Null
            }
            "play_animation" => {
                self.ctx.bus.requests.push(Request::Animation(n, text(0)?));
                Val::Null
            }
            "play" | "stop" | "is_playing" if self.ctx.tree.get(n).is_some_and(|x| matches!(x.kind, NodeKind::AudioSource { .. })) => match m {
                "play" => {
                    let from = match a.first() {
                        None => 0.0,
                        Some(f) => f.as_f64().ok_or("play(from): on an AudioSource, the start is a time in seconds")? as f32,
                    };
                    self.ctx.bus.requests.push(Request::AudioPlay(n, from.max(0.0)));
                    // Playing from now on (a script asking right away sees it).
                    if !self.ctx.bus.audio_playing.contains(&n) {
                        self.ctx.bus.audio_playing.push(n);
                    }
                    Val::Null
                }
                "stop" => {
                    self.ctx.bus.requests.push(Request::AudioStop(n));
                    self.ctx.bus.audio_playing.retain(|x| *x != n);
                    Val::Null
                }
                _ => Val::Bool(self.ctx.bus.audio_playing.contains(&n)),
            },
            "set_cell" | "erase_cell" | "get_cell" | "local_to_map" | "map_to_local" | "clear" | "get_used_cells" if self.ctx.tree.get(n).is_some_and(|x| matches!(x.kind, NodeKind::TileMap2D { .. })) => {
                let Some(NodeKind::TileMap2D { tile_size, cells, .. }) = self.ctx.tree.get(n).map(|x| x.kind) else { unreachable!() };
                let cell = |v: Option<&Val>| -> Result<(i32, i32), String> {
                    match v {
                        Some(Val::Vec2(c)) => Ok((c.x.round() as i32, c.y.round() as i32)),
                        _ => Err(format!("{m}(cell): the cell is a Vec2, like Vec2(3, 5)")),
                    }
                };
                let ts = tile_size.max(1) as f32;
                match m {
                    "local_to_map" => {
                        let Some(Val::Vec2(p)) = a.first() else { return Err("local_to_map(position): the position is a Vec2 in the map's pixels".into()) };
                        return Ok(Val::Vec2(rail_math::Vec2::new((p.x / ts).floor(), (p.y / ts).floor())));
                    }
                    "map_to_local" => {
                        let (x, y) = cell(a.first())?;
                        return Ok(Val::Vec2(rail_math::Vec2::new((x as f32 + 0.5) * ts, (y as f32 + 0.5) * ts)));
                    }
                    "get_cell" => {
                        let (x, y) = cell(a.first())?;
                        let t = self.ctx.bus.tile_cells.get(cells.0 as usize).and_then(|c| c.get(x, y));
                        return Ok(Val::Int(t.map_or(-1, |t| t as i64)));
                    }
                    "get_used_cells" => {
                        let list = self.ctx.bus.tile_cells.get(cells.0 as usize).map(|c| c.cells().map(|(x, y, _)| Val::Vec2(rail_math::Vec2::new(x as f32, y as f32))).collect()).unwrap_or_default();
                        return Ok(Val::array(list));
                    }
                    _ => {}
                }
                let Some(c) = self.ctx.bus.tile_cells.get_mut(cells.0 as usize).map(std::sync::Arc::make_mut) else { return Err("this TileMap2D has no cells".into()) };
                let changed = match m {
                    "clear" => {
                        let had = c.count() > 0;
                        c.clear();
                        had
                    }
                    "erase_cell" => {
                        let (x, y) = cell(a.first())?;
                        c.set(x, y, None)
                    }
                    _ => {
                        let (x, y) = cell(a.first())?;
                        let t = a.get(1).and_then(|t| t.as_f64()).ok_or("set_cell(cell, tile): the tile is a number (-1 erases)")?;
                        c.set(x, y, if t < 0.0 { None } else { Some(t.min(65534.0) as u16) })
                    }
                };
                if changed {
                    self.ctx.bus.requests.push(Request::TilesChanged(n));
                }
                Val::Null
            }
            "make_current" if self.ctx.tree.get(n).is_some_and(|x| matches!(x.kind, NodeKind::Camera2D { .. })) => {
                make_camera_2d_current(self.ctx.tree, n);
                self.ctx.bus.view2d.follow(self.ctx.tree, 0.0);
                Val::Null
            }
            "get_screen_center_position" => Val::Vec2(self.ctx.bus.view2d.center),
            "get_global_mouse_position" => {
                let s = self.ctx.bus.screen;
                let (mx, my) = self.ctx.input.map_or((0.5, 0.5), |(_, st)| (st.mouse_x, st.mouse_y));
                Val::Vec2(self.ctx.bus.view2d.screen_to_world(rail_math::Vec2::new(mx * s.x, my * s.y), s.x, s.y))
            }
            "play" | "stop" | "pause" | "is_playing" if self.ctx.tree.get(n).is_some_and(|x| matches!(x.kind, NodeKind::AnimatedSprite2D { .. })) => {
                let Some(NodeKind::AnimatedSprite2D { frames, mut playback, .. }) = self.ctx.tree.get(n).map(|x| x.kind) else { unreachable!() };
                if m == "is_playing" {
                    return Ok(Val::Bool(playback.playing));
                }
                let f = self.ctx.bus.sprite_frames.get(frames.0 as usize).cloned();
                match m {
                    "play" => {
                        let f = f.as_ref().ok_or("this AnimatedSprite2D has no animations file")?;
                        let name = match a.first() {
                            None => String::new(),
                            Some(Val::Str(s)) => s.to_string(),
                            Some(other) => return Err(format!("play(name): the name is a String, not {}", other.ty().name())),
                        };
                        rail_scene::sprite_anim::play(&mut playback, f, &name)?;
                    }
                    "stop" => {
                        playback.playing = false;
                        playback.step = 0;
                        playback.time = 0.0;
                    }
                    _ => playback.playing = false,
                }
                if let Some(NodeKind::AnimatedSprite2D { sheet, playback: p, .. }) = self.ctx.tree.get_mut(n).map(|x| &mut x.kind) {
                    *p = playback;
                    if let Some(fr) = f.as_ref().and_then(|f| rail_scene::sprite_anim::shown_frame(&playback, f)) {
                        sheet.frame = fr.min(sheet.frames() - 1);
                    }
                }
                Val::Null
            }
            "play" if a.is_empty() => return Err("play(name): which animation? (play() with nothing is for an AudioSource)".into()),
            "restart" | "emit_burst" if self.ctx.tree.get(n).is_some_and(|x| matches!(x.kind, NodeKind::Particles3D { .. } | NodeKind::Particles2D { .. })) => {
                if m == "restart" {
                    // Like Godot: restart() also turns emitting on.
                    if let Some(NodeKind::Particles3D { params } | NodeKind::Particles2D { params }) = self.ctx.tree.get_mut(n).map(|x| &mut x.kind) {
                        params.emitting = true;
                    }
                    self.ctx.bus.requests.push(Request::ParticlesRestart(n));
                } else {
                    let count = a.first().and_then(|v| v.as_f64()).ok_or("emit_burst(count): how many particles to send out")?;
                    self.ctx.bus.requests.push(Request::ParticlesBurst(n, count.clamp(0.0, 4096.0) as u32));
                }
                Val::Null
            }
            "restart" | "emit_burst" => return Err(format!("{m}() is for a particles node (CPUParticles3D)")),
            "get_next_path_position" | "is_navigation_finished" | "is_target_reachable" | "distance_to_target" | "get_current_path" => {
                let Some(NodeKind::NavAgent { agent }) = self.ctx.tree.get(n).map(|x| x.kind) else {
                    return Err(format!("{m}() is for a NavigationAgent3D (put one under the character and call it there: $NavigationAgent3D.{m}())"));
                };
                let pos = agent_position(self.ctx.tree, n);
                match m {
                    "get_next_path_position" | "is_navigation_finished" => {
                        let st = self.ctx.bus.nav.next_position(n, pos, agent);
                        if st.just_finished {
                            self.ctx.bus.incoming.push((n, "navigation_finished".into(), Vec::new()));
                        }
                        if m == "get_next_path_position" {
                            Val::Vec3(st.next)
                        } else {
                            Val::Bool(st.finished)
                        }
                    }
                    "is_target_reachable" => Val::Bool(self.ctx.bus.nav.is_reachable(n)),
                    "distance_to_target" => Val::Float(self.ctx.bus.nav.distance_left(n, pos) as f64),
                    _ => path_val(self.ctx.bus.nav.current_path(n)),
                }
            }
            "Navigation.get_path" => {
                let from = vec3_of(a.first().unwrap_or(&Val::Null), "the start")?;
                let to = vec3_of(a.get(1).unwrap_or(&Val::Null), "the end")?;
                if self.ctx.bus.nav.is_empty() {
                    self.ctx.log.push("WARNING: Navigation.get_path(): the scene has no NavigationRegion3D".into());
                }
                path_val(&self.ctx.bus.nav.get_path(from, to).0)
            }
            "Navigation.get_closest_point" => {
                let p = vec3_of(a.first().unwrap_or(&Val::Null), "the point")?;
                Val::Vec3(self.ctx.bus.nav.closest_point(p).unwrap_or(p))
            }
            "Input.get_mouse_position" | "Input.get_mouse_motion" | "Input.get_mouse_wheel" => {
                let st = self.ctx.input.map(|(_, st)| st);
                let (mx, my, dx, dy, wheel) = st.map_or((0.0, 0.0, 0.0, 0.0, 0.0), |s| (s.mouse_x, s.mouse_y, s.mouse_dx, s.mouse_dy, s.wheel));
                match m {
                    "Input.get_mouse_position" => Val::Vec2(rail_math::Vec2::new(mx * self.ctx.bus.screen.x, my * self.ctx.bus.screen.y)),
                    "Input.get_mouse_motion" => Val::Vec2(rail_math::Vec2::new(dx, dy)),
                    _ => Val::Float(wheel as f64),
                }
            }
            "Input.set_mouse_mode" => {
                let captured = match text(0)?.as_str() {
                    "captured" => true,
                    "visible" => false,
                    other => return Err(format!("set_mouse_mode(\"{other}\"): the mode is \"captured\" (hidden, for mouse look) or \"visible\"")),
                };
                self.ctx.bus.mouse_captured = captured;
                self.ctx.bus.requests.push(Request::MouseMode(captured));
                Val::Null
            }
            "Input.is_mouse_captured" => Val::Bool(self.ctx.bus.mouse_captured),
            // Saving and loading (user:// and res://; see crate::storage).
            "Save.write" => {
                let path = text(0)?;
                let v = a.get(1).cloned().unwrap_or(Val::Null);
                match self.ctx.bus.storage.write_val(&path, &v) {
                    Ok(()) => Val::Bool(true),
                    Err(e) => {
                        self.ctx.log.push(format!("WARNING: Save.write: {e}"));
                        Val::Bool(false)
                    }
                }
            }
            "Save.read" => {
                let path = text(0)?;
                let default = a.get(1).cloned().unwrap_or(Val::Null);
                match self.ctx.bus.storage.read_val(&path) {
                    Ok(Some(v)) => v,
                    Ok(None) => default,
                    Err(e) => {
                        self.ctx.log.push(format!("WARNING: Save.read: {e} (using the default)"));
                        default
                    }
                }
            }
            "Save.exists" => Val::Bool(self.ctx.bus.storage.exists(&text(0)?)?),
            "Save.remove" => Val::Bool(self.ctx.bus.storage.remove(&text(0)?)?),
            "Save.list" => Val::array(self.ctx.bus.storage.list(&text(0)?)?.iter().map(|n| Val::str(n)).collect()),
            "Audio.set_bus_volume_db" | "Audio.set_bus_mute" => {
                let bus = text(0)?;
                let i = self.ctx.bus.audio_buses.iter().position(|b| *b.0 == *bus).ok_or_else(|| {
                    let names: Vec<&str> = self.ctx.bus.audio_buses.iter().map(|b| &*b.0).collect();
                    format!("there is no bus '{bus}' (buses: {})", names.join(", "))
                })?;
                if m == "Audio.set_bus_mute" {
                    let on = a.get(1).is_some_and(|v| v.truthy());
                    self.ctx.bus.audio_buses[i].2 = on;
                    self.ctx.bus.requests.push(Request::BusMute(bus, on));
                } else {
                    let db = a.get(1).and_then(|v| v.as_f64()).ok_or("Audio.set_bus_volume_db(bus, db): the volume is a number of dB (0: full, -6: half, -80: silent)")? as f32;
                    let db = db.clamp(-80.0, 24.0);
                    self.ctx.bus.audio_buses[i].1 = db;
                    self.ctx.bus.requests.push(Request::BusVolume(bus, db));
                }
                Val::Null
            }
            "Audio.get_bus_volume_db" | "Audio.is_bus_mute" => {
                let bus = text(0)?;
                let b = self.ctx.bus.audio_buses.iter().find(|b| *b.0 == *bus).ok_or_else(|| format!("there is no bus '{bus}'"))?;
                if m == "Audio.is_bus_mute" {
                    Val::Bool(b.2)
                } else {
                    Val::Float(b.1 as f64)
                }
            }
            "play" => {
                let name = text(0)?;
                match a.get(1) {
                    None => self.ctx.bus.requests.push(Request::Animation(n, name)),
                    Some(f) => {
                        let fade = f.as_f64().ok_or("play(name, fade): the fade is a time in seconds")? as f32;
                        self.ctx.bus.requests.push(Request::AnimationFade(n, name, fade.max(0.0)));
                    }
                }
                Val::Null
            }
            "queue" => {
                self.ctx.bus.requests.push(Request::AnimationQueue(n, text(0)?));
                Val::Null
            }
            "stop" => {
                self.ctx.bus.requests.push(Request::AnimationStop(n));
                Val::Null
            }
            "set_param" => {
                let name = text(0)?;
                let v = match a.get(1) {
                    Some(Val::Bool(b)) => {
                        if *b {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    Some(x) => x.as_f64().ok_or("set_param(name, value): the value is a number or true/false")? as f32,
                    None => return Err("set_param(name, value) needs a value".into()),
                };
                self.ctx.bus.requests.push(Request::TreeParam(n, name, v));
                Val::Null
            }
            "travel" => {
                self.ctx.bus.requests.push(Request::TreeTravel(n, text(0)?));
                Val::Null
            }
            "get_state" => {
                let tree = &*self.ctx.tree;
                let is_tree = |id: NodeId| tree.get(id).is_some_and(|x| matches!(x.kind, NodeKind::AnimationTree { .. }));
                let t = if is_tree(n) { Some(n) } else { tree.children(n).find(|c| is_tree(*c)) };
                t.and_then(|t| self.ctx.bus.tree_states.iter().find(|s| s.0 == t)).map(|s| Val::str(&s.1)).unwrap_or(Val::str(""))
            }
            "grab_focus" => {
                self.ctx.bus.requests.push(Request::UiFocus(n));
                Val::Null
            }
            "has_focus" => Val::Bool(self.ctx.bus.ui_focus == Some(n)),
            "seek" => {
                let t = a.first().and_then(|v| v.as_f64()).ok_or("seek(seconds): the time in the animation, in seconds")? as f32;
                self.ctx.bus.requests.push(Request::AnimationSeek(n, t.max(0.0)));
                Val::Null
            }
            "set_speed" => {
                let s = a.first().and_then(|v| v.as_f64()).ok_or("set_speed(x): 1 is normal, 2 twice as fast, 0 frozen")? as f32;
                self.ctx.bus.requests.push(Request::AnimationSpeed(n, s.max(0.0)));
                Val::Null
            }
            "get_speed" => {
                let anim = self.animator_of(n).ok_or("get_speed(): this node has no Animator")?;
                match self.ctx.tree.get(anim).map(|x| x.kind) {
                    Some(NodeKind::Animator { speed, .. }) => Val::Float(speed as f64),
                    _ => Val::Float(1.0),
                }
            }
            "get_position" => Val::Float(self.playing_info(n).map_or(0.0, |p| p.time as f64)),
            "get_length" => Val::Float(self.playing_info(n).map_or(0.0, |p| p.length as f64)),
            "is_playing" => Val::Bool(self.playing_on(n).is_some()),
            "current_animation" => self.playing_on(n).map(|s| Val::str(&s)).unwrap_or(Val::str("")),
            "look_at" => {
                let target = vec3_of(a.first().unwrap_or(&Val::Null), "the target")?;
                let tree = self.tree();
                let mut t = tree.local(n).ok_or("node was removed")?;
                let from = tree.global(n).map(|m| m.transform_point(Vec3::ZERO)).unwrap_or(t.pos);
                let d = target - from;
                if d.length() > 1e-6 {
                    let yaw = (-d.x).atan2(-d.z);
                    let pitch = (d.y / d.length()).clamp(-1.0, 1.0).asin();
                    t.rot = from_euler(Vec3::new(pitch, yaw, 0.0));
                    tree.set_local(n, t);
                    tree.update_transforms();
                }
                Val::Null
            }
            other => {
                let e = format!("a node has no function '{other}'");
                return Err(match super::error::suggest(other, super::compile::NODE_METHODS.iter().map(|x| x.0)) {
                    Some(h) => format!("{e} — {h}"),
                    None => e,
                });
            }
        })
    }

    fn input(&mut self, kind: &str, action: &str) -> bool {
        let Some((map, st)) = self.ctx.input else { return false };
        let Some(a) = map.find(action) else { return false };
        match kind {
            "pressed" => st.held(a),
            "just_pressed" => st.pressed(a),
            _ => st.released(a),
        }
    }

    fn time(&self) -> f64 {
        self.ctx.time
    }

    fn print(&mut self, n: NodeId, text: &str) {
        let name = self.ctx.tree.get(n).map(|x| x.name.as_str().to_string()).unwrap_or_default();
        self.ctx.log.push(format!("[{name}] {text}"));
    }

    fn random(&mut self) -> f64 {
        self.ctx.bus.next_random()
    }
}
