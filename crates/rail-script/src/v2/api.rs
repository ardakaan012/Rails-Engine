//! The engine side of Rail Script: node properties, node lookup, groups,
//! signals, simple collision (boxes of mesh nodes) and requests the game
//! handles at the end of the frame (spawn, free, change scene, sound).

use super::value::Val;
use super::compile::{NODE_METHODS, NODE_PROPS};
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
    /// Game.quit(): close the game (in the editor: stop playing).
    Quit,
    /// Display.set_fullscreen / set_window_size / set_vsync.
    Fullscreen(bool),
    WindowSize(u32, u32),
    VSync(bool),
    /// `spawn_scene()` already made these nodes (and attached their
    /// scripts); the engine adds their bodies, animations, particles, ...
    Spawned(Vec<NodeId>),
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
    /// A Ragdoll3D: start (true) / stop (false) the simulation.
    Ragdoll(NodeId, bool),
    /// set_bone_rotation(bone, euler) on a skinned MeshInstance3D: an extra
    /// turn of the bone on top of the animation (identity: none).
    BoneRotation(NodeId, String, rail_math::Quat),
    /// set_bone_scale(bone, scale) on a skinned MeshInstance3D (1: none).
    BoneScale(NodeId, String, Vec3),
    /// The same with the bone's index (Rust plugins: no name to look up,
    /// nothing allocated; indices from `Bus::bones`).
    BoneScaleIndex(NodeId, u16, Vec3),
    /// Split off the part of a skinned MeshInstance3D that `bone` and the
    /// bones below it move: a new RigidBody (layer/mask bits, kg) with a box
    /// shape and that part as it is posed now, pushed by `impulse` (kg·m/s);
    /// the bone is hidden (scaled to 0) on the model. The mesh node gets a
    /// `part_detached(body, bone)` signal and `Bus::detached` lists it.
    DetachBonePart { mesh: NodeId, bone: u16, impulse: Vec3, mass: f32, layer: u32, mask: u32 },
    /// A Ragdoll3D: push all its bones (an impulse, kg·m/s, shared out).
    RagdollImpulse(NodeId, rail_math::Vec3),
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
    /// play_at(position) on an AudioSource: a one-shot copy of its sound
    /// at a world point (it stays there; others keep playing).
    AudioPlayAt(NodeId, Vec3),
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
    /// Game.set_paused(): the world stands still (physics, animations,
    /// particles, scripts' update); scripts get `paused_update`, input and
    /// UI signals.
    pub game_paused: bool,
    /// Bone poses of skinned models Rust plugins watch (set by the engine).
    pub bones: BonePoses,
    /// Parts split off skinned models by `Request::DetachBonePart` in the
    /// last frame: (model, bone, the new body). Set by the engine.
    pub detached: Vec<(NodeId, u16, NodeId)>,
    /// Game.set_time_scale(): how fast game time runs (1 = normal).
    pub time_scale: f32,
    /// Translations (`tr()`, Game.set_locale) and whether the language
    /// changed this frame (the runtime then shows texts again).
    pub i18n: crate::i18n::Translations,
    pub locale_changed: bool,
    /// Frames per second (kept up to date by the engine).
    pub fps: f32,
    /// The window as scripts last set or the engine reported it.
    pub fullscreen: bool,
    pub window_size: (u32, u32),
    pub vsync: bool,
    /// Running Timer nodes: (node, seconds left, running).
    pub timers: Vec<(NodeId, f32, bool)>,
    /// tween_property() animations in progress.
    pub tweens: Vec<Tween>,
    /// Ragdoll3D nodes whose simulation runs (is_simulating()).
    pub ragdolls: Vec<NodeId>,
    rng: u64,
}

/// A property sliding from one value to another (`tween_property`).
#[derive(Clone, Debug)]
pub struct Tween {
    pub node: NodeId,
    pub prop: Rc<str>,
    pub from: Val,
    pub to: Val,
    pub time: f32,
    pub duration: f32,
    /// 0 linear, 1 ease in, 2 ease out, 3 ease in and out.
    pub ease: u8,
}

impl Tween {
    /// The value at its current time.
    pub fn value(&self) -> Val {
        let t = if self.duration > 0.0 { (self.time / self.duration).clamp(0.0, 1.0) } else { 1.0 };
        let k = match self.ease {
            1 => t * t,
            2 => 1.0 - (1.0 - t) * (1.0 - t),
            3 => t * t * (3.0 - 2.0 * t),
            _ => t,
        };
        match (&self.from, &self.to) {
            (Val::Float(a), Val::Float(b)) => Val::Float(a + (b - a) * k as f64),
            (Val::Int(a), Val::Int(b)) => Val::Float(*a as f64 + (*b - *a) as f64 * k as f64),
            (Val::Float(a), Val::Int(b)) => Val::Float(a + (*b as f64 - a) * k as f64),
            (Val::Int(a), Val::Float(b)) => Val::Float(*a as f64 + (b - *a as f64) * k as f64),
            (Val::Vec2(a), Val::Vec2(b)) => Val::Vec2(*a + (*b - *a) * k),
            (Val::Vec3(a), Val::Vec3(b)) => Val::Vec3(*a + (*b - *a) * k),
            (Val::Color(a), Val::Color(b)) => Val::Color([0, 1, 2, 3].map(|i| a[i] + (b[i] - a[i]) * k)),
            _ => if k >= 1.0 { self.to.clone() } else { self.from.clone() },
        }
    }
}

/// Count down the scene's Timer nodes by `dt`; the ones that run out say
/// timeout() (into `bus.incoming`, for the scripts' next update).
pub fn step_timers(tree: &SceneTree, bus: &mut Bus, dt: f32) {
    // New Timer nodes (autostart ones start), gone ones are forgotten.
    bus.timers.retain(|t| tree.contains(t.0));
    for (id, n) in tree.iter() {
        if let NodeKind::Timer { wait_time, autostart, .. } = n.kind {
            if !bus.timers.iter().any(|t| t.0 == id) {
                bus.timers.push((id, wait_time, autostart));
            }
        }
    }
    for t in bus.timers.iter_mut() {
        if !t.2 {
            continue;
        }
        let Some(NodeKind::Timer { wait_time, one_shot, .. }) = tree.get(t.0).map(|n| n.kind) else { continue };
        t.1 -= dt;
        if t.1 <= 0.0 {
            bus.incoming.push((t.0, "timeout".into(), Vec::new()));
            if one_shot {
                t.2 = false;
                t.1 = 0.0;
            } else {
                t.1 = (t.1 + wait_time.max(0.001)).max(0.0);
            }
        }
    }
}

/// Bone poses for Rust plugins: a plugin asks once for the skinned
/// MeshInstance3D nodes it needs (`watch`); after every frame's animation,
/// IK and ragdoll step the engine writes each bone's world matrix into
/// buffers kept from frame to frame (nothing allocated once the first pose
/// is in). Unwatched models cost nothing.
#[derive(Debug, Default)]
pub struct BonePoses {
    watched: Vec<WatchedBones>,
}

/// One watched model: its bones' names (once) and world matrices (each
/// frame), by bone index.
#[derive(Debug)]
pub struct WatchedBones {
    pub node: NodeId,
    pub names: Vec<Rc<str>>,
    pub world: Vec<rail_math::Mat4>,
}

impl BonePoses {
    /// Keep `node`'s bones up to date from the next frame on.
    pub fn watch(&mut self, node: NodeId) {
        if !self.watched.iter().any(|w| w.node == node) {
            self.watched.push(WatchedBones { node, names: Vec::new(), world: Vec::new() });
        }
    }

    pub fn unwatch(&mut self, node: NodeId) {
        self.watched.retain(|w| w.node != node);
    }

    /// Bone world matrices by index; None before the first pose (or if
    /// `node` is not watched or shows no skinned model).
    pub fn pose(&self, node: NodeId) -> Option<&[rail_math::Mat4]> {
        self.watched.iter().find(|w| w.node == node).map(|w| w.world.as_slice()).filter(|w| !w.is_empty())
    }

    /// The index of the bone called `name` (exact name), once the first
    /// pose is in.
    pub fn index(&self, node: NodeId, name: &str) -> Option<u16> {
        let w = self.watched.iter().find(|w| w.node == node)?;
        w.names.iter().position(|n| &**n == name).map(|i| i as u16)
    }

    /// The names of `node`'s bones, by index (empty before the first pose).
    pub fn names(&self, node: NodeId) -> &[Rc<str>] {
        self.watched.iter().find(|w| w.node == node).map_or(&[], |w| w.names.as_slice())
    }

    /// For the engine: every watched model, to fill in.
    pub fn watched_mut(&mut self) -> &mut Vec<WatchedBones> {
        &mut self.watched
    }
}

impl Default for Bus {
    fn default() -> Self {
        Bus { signals: Vec::new(), connections: Vec::new(), requests: Vec::new(), groups: Vec::new(), incoming: Vec::new(), on_floor: Vec::new(), on_wall: Vec::new(), on_ceiling: Vec::new(), root_motions: Vec::new(), meshes: Vec::new(), dt: 0.0, calls: Vec::new(), playing: Vec::new(), screen: rail_math::Vec2::new(1280.0, 720.0), mouse_captured: false, tree_states: Vec::new(), ui_focus: None, audio_playing: Vec::new(), audio_buses: Vec::new(), storage: crate::storage::Storage::default(), nav: rail_scene::SceneNav::default(), sprite_frames: Vec::new(), view2d: rail_scene::View2D::FIXED, tile_cells: Vec::new(), game_paused: false, time_scale: 1.0, i18n: Default::default(), locale_changed: false, fps: 0.0, fullscreen: false, window_size: (1280, 720), vsync: true, timers: Vec::new(), tweens: Vec::new(), ragdolls: Vec::new(), rng: 0x9E37_79B9_7F4A_7C15, bones: BonePoses::default(), detached: Vec::new() }
    }
}

impl Bus {
    /// The bones of the skinned MeshInstance3D `node`, in the world, as the
    /// last frame left them (animation, IK, ragdoll), when a plugin watches
    /// it (`bones.watch(node)`). See [`BonePoses`].
    pub fn bone_pose(&self, node: NodeId) -> Option<&[rail_math::Mat4]> {
        self.bones.pose(node)
    }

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

/// A short type name of a node for messages.
fn type_label(k: &NodeKind) -> &'static str {
    match k {
        NodeKind::Control { widget, .. } => widget.type_name(),
        NodeKind::Node => "Node",
        NodeKind::Node2D => "Node2D",
        NodeKind::MeshInstance { .. } => "MeshInstance3D",
        NodeKind::Camera { .. } => "Camera3D",
        NodeKind::Light { .. } | NodeKind::SpotLight { .. } => "Light",
        NodeKind::StaticBody { .. } => "StaticBody",
        NodeKind::RigidBody { .. } => "RigidBody",
        NodeKind::KinematicBody { .. } => "KinematicBody",
        NodeKind::Area { .. } | NodeKind::Area2D { .. } => "Area",
        NodeKind::Sprite2D { .. } => "Sprite2D",
        NodeKind::AnimatedSprite2D { .. } => "AnimatedSprite2D",
        NodeKind::AudioSource { .. } => "AudioSource",
        NodeKind::Animator { .. } => "Animator",
        _ => "Node3D",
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
/// Make the Camera3D `n` the one the game sees through (the others stop).
fn make_camera_3d_current(tree: &mut SceneTree, n: NodeId) {
    let ids: Vec<NodeId> = tree.iter().filter(|(_, x)| matches!(x.kind, NodeKind::Camera { .. })).map(|(id, _)| id).collect();
    for id in ids {
        if let Some(NodeKind::Camera { current, .. }) = tree.get_mut(id).map(|x| &mut x.kind) {
            *current = id == n;
        }
    }
}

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
        ("value", Widget::Slider { value, .. }) => Val::Float(value as f64),
        ("min_value", Widget::Slider { min, .. }) => Val::Float(min as f64),
        ("max_value", Widget::Slider { max, .. }) => Val::Float(max as f64),
        ("step", Widget::Slider { step, .. }) => Val::Float(step as f64),
        ("button_pressed" | "checked", Widget::CheckBox { checked, .. }) => Val::Bool(checked),
        ("disabled", Widget::CheckBox { disabled, .. }) => Val::Bool(disabled),
        ("editable", Widget::LineEdit { editable, .. }) => Val::Bool(editable),
        ("secret", Widget::LineEdit { secret, .. }) => Val::Bool(secret),
        ("max_length", Widget::LineEdit { max_length, .. }) => Val::Int(max_length as i64),
        ("selected", Widget::OptionButton { selected, .. }) => Val::Int(selected as i64),
        ("scroll_vertical", Widget::ScrollContainer { scroll, .. }) => Val::Float(scroll as f64),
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
        ("value", Widget::Slider { value, min, max, .. }) => *value = num(v)?.clamp(min.min(*max), max.max(*min)),
        ("min_value", Widget::Slider { min, .. }) => *min = num(v)?,
        ("max_value", Widget::Slider { max, .. }) => *max = num(v)?,
        ("step", Widget::Slider { step, .. }) => *step = num(v)?.max(0.0),
        ("button_pressed" | "checked", Widget::CheckBox { checked, .. }) => *checked = v.truthy(),
        ("disabled", Widget::CheckBox { disabled, .. }) => *disabled = v.truthy(),
        ("editable", Widget::LineEdit { editable, .. }) => *editable = v.truthy(),
        ("secret", Widget::LineEdit { secret, .. }) => *secret = v.truthy(),
        ("max_length", Widget::LineEdit { max_length, .. }) => *max_length = num(v)?.max(0.0) as u32,
        ("selected", Widget::OptionButton { selected, .. }) => *selected = num(v)? as i32,
        ("scroll_vertical", Widget::ScrollContainer { scroll, .. }) => *scroll = num(v)?.max(0.0),
        _ => return Ok(None),
    }
    Ok(Some(NodeKind::Control { rect, widget: w }))
}

/// Every built-in node property name (of any node kind). These go to the
/// node first; other names go to the node's script variables first.
pub const BUILTIN_PROPS: &[&str] = &[
    "amount",
    "animation",
    "autoplay",
    "bus",
    "color",
    "color_end",
    "current",
    "fov",
    "near",
    "far",
    "damping",
    "direction",
    "disabled",
    "collision_layer",
    "collision_mask",
    "emitting",
    "explosiveness",
    "flip_h",
    "flip_v",
    "frame",
    "global_position",
    "gravity",
    "hframes",
    "influence",
    "light_energy",
    "wait_time",
    "progress",
    "progress_ratio",
    "loop",
    "looping",
    "rotate",
    "closed",
    "one_shot",
    "time_left",
    "global_rotation",
    "min_value",
    "step",
    "button_pressed",
    "checked",
    "editable",
    "secret",
    "max_length",
    "selected",
    "scroll_vertical",
    "omni_range",
    "spot_range",
    "spot_angle",
    "initial_velocity_max",
    "initial_velocity_min",
    "lifetime",
    "limit_bottom",
    "limit_left",
    "limit_right",
    "limit_top",
    "local_coords",
    "max_value",
    "name",
    "offset",
    "one_shot",
    "opacity",
    "opacity_end",
    "path_desired_distance",
    "pitch_scale",
    "playing",
    "position",
    "position_smoothing_speed",
    "randomness",
    "rotation",
    "rotation_degrees",
    "scale",
    "size",
    "size_end",
    "soft",
    "speed_max",
    "speed_min",
    "speed_scale",
    "spread",
    "target_desired_distance",
    "target_position",
    "text",
    "value",
    "vframes",
    "visible",
    "volume_db",
    "zoom",
];

/// Start of the error for a node method that does not exist.
const NO_FUNCTION: &str = "a node has no function ";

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
    let mut ctx = crate::ScriptCtx { tree, node: n, time: 0.0, input: None, emitted: &mut emitted, log: &mut log, bus, world: None, spawner: None };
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
    raycast_with(tree, &[], a, b, skip, None).map(|(n, p, t, _)| (n, p, t))
}

/// First thing hit by the segment from `a` to `b`: (node, point, distance
/// 0..1, surface normal). Collision shapes give their body (as in Godot);
/// areas and mesh nodes outside bodies are hit by their boxes; Mesh shapes
/// by their triangles (`meshes`).
///
/// With a `mask`, only bodies on a layer in it are hit (their collision and
/// Mesh shapes); areas and meshes outside bodies are passed through.
pub fn raycast_with(tree: &SceneTree, meshes: &[collide::MeshCollider], a: Vec3, b: Vec3, skip: Option<NodeId>, mask: Option<u32>) -> Option<(NodeId, Vec3, f32, Vec3)> {
    let on_mask = |body: NodeId| match mask {
        None => true,
        Some(m) => match tree.get(body).map(|x| x.kind) {
            Some(NodeKind::StaticBody { body } | NodeKind::RigidBody { body } | NodeKind::KinematicBody { body }) => body.layer & m != 0,
            _ => false,
        },
    };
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
            NodeKind::CollisionShape { disabled, .. } => {
                let owner = collide::owner_of(tree, n).unwrap_or(n);
                if mask.is_some() && (disabled || !on_mask(owner)) {
                    continue;
                }
                keep(owner, collide::placed_shape(tree, n).and_then(|p| collide::ray_placed(a, dir, len, &p)));
            }
            NodeKind::MeshInstance { .. } if in_body(tree, n) => {}
            _ if mask.is_some() => {}
            _ => {
                if let Some((lo, hi)) = node_box(tree, n) {
                    keep(n, collide::ray_placed(a, dir, len, &box_at(lo, hi)));
                }
            }
        }
    }
    for (body, m) in meshes {
        if !skip.is_some_and(|s| is_inside(tree, *body, s)) && on_mask(*body) {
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

impl SceneApi<'_, '_> {
    fn builtin_get_prop(&mut self, n: NodeId, name: &str) -> Result<Val, String> {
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
        match (node.kind, name) {
            (NodeKind::PathFollow3D { progress, .. }, "progress") => return Ok(Val::Float(progress as f64)),
            (NodeKind::PathFollow3D { progress, looping, .. }, "progress_ratio") => {
                let len = node.parent().and_then(|p| rail_scene::baked_path(self.ctx.tree, p)).map_or(0.0, |b| b.length());
                let r = if len > 0.0 { (if looping { progress.rem_euclid(len) } else { progress.clamp(0.0, len) }) / len } else { 0.0 };
                return Ok(Val::Float(r as f64));
            }
            (NodeKind::PathFollow3D { looping, .. }, "loop" | "looping") => return Ok(Val::Bool(looping)),
            (NodeKind::PathFollow3D { rotate, .. }, "rotate") => return Ok(Val::Bool(rotate)),
            (NodeKind::Path3D { closed }, "closed") => return Ok(Val::Bool(closed)),
            (NodeKind::Timer { wait_time, .. }, "wait_time") => return Ok(Val::Float(wait_time as f64)),
            (NodeKind::Timer { one_shot, .. }, "one_shot") => return Ok(Val::Bool(one_shot)),
            (NodeKind::Timer { autostart, .. }, "autostart") => return Ok(Val::Bool(autostart)),
            (NodeKind::Timer { .. }, "time_left") => return Ok(Val::Float(self.ctx.bus.timers.iter().find(|t| t.0 == n && t.2).map_or(0.0, |t| t.1) as f64)),
            (NodeKind::Light { intensity, .. } | NodeKind::SpotLight { intensity, .. }, "light_energy") => return Ok(Val::Float(intensity as f64)),
            (NodeKind::Light { range, .. }, "omni_range") | (NodeKind::SpotLight { range, .. }, "spot_range") => return Ok(Val::Float(range as f64)),
            (NodeKind::SpotLight { angle, .. }, "spot_angle") => return Ok(Val::Float(angle as f64)),
            _ => {}
        }
        if let NodeKind::Camera { fov, near, far, current } = node.kind {
            match name {
                "fov" => return Ok(Val::Float(fov.to_degrees() as f64)),
                "near" => return Ok(Val::Float(near as f64)),
                "far" => return Ok(Val::Float(far as f64)),
                "current" => return Ok(Val::Bool(current)),
                _ => {}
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
        match (node.kind, name) {
            (NodeKind::CollisionShape { disabled, .. }, "disabled") => return Ok(Val::Bool(disabled)),
            (NodeKind::StaticBody { body } | NodeKind::RigidBody { body } | NodeKind::KinematicBody { body }, "collision_layer") => return Ok(Val::Int(body.layer as i64)),
            (NodeKind::StaticBody { body } | NodeKind::RigidBody { body } | NodeKind::KinematicBody { body }, "collision_mask") => return Ok(Val::Int(body.mask as i64)),
            _ => {}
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
            "global_rotation" => {
                // The turns of the node and all its parents, together.
                let mut q = t.rot;
                let mut cur = node.parent();
                while let Some(p) = cur {
                    let Some(pl) = tree.local(p) else { break };
                    q = pl.rot * q;
                    cur = tree.get(p).and_then(|x| x.parent());
                }
                let e = to_euler(q);
                if two {
                    Val::Float(e.z as f64)
                } else {
                    Val::Vec3(e)
                }
            }
            "visible" => Val::Bool(node.visible),
            "name" => Val::str(node.name.as_str()),
            "color" => match node.kind {
                NodeKind::MeshInstance { tint, .. } => Val::Color([tint.x, tint.y, tint.z, 1.0]),
                NodeKind::Sprite2D { color, sheet, .. } | NodeKind::AnimatedSprite2D { color, sheet, .. } => Val::Color([color.x, color.y, color.z, sheet.opacity]),
                NodeKind::Light { color, .. } => Val::Color([color.x, color.y, color.z, 1.0]),
                NodeKind::SpotLight { color, .. } => Val::Color([color.x, color.y, color.z, 1.0]),
                _ => return Err(format!("'{}' has no color", node.name.as_str())),
            },
            other => return Err(format!("a node has no property '{other}'")),
        })
    }

    fn builtin_set_prop(&mut self, n: NodeId, name: &str, v: &Val) -> Result<(), String> {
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
        if let (NodeKind::PathFollow3D { mut progress, mut looping, mut rotate }, "progress" | "progress_ratio" | "loop" | "looping" | "rotate") = (node.kind, name) {
            match name {
                "progress" => progress = v.as_f64().ok_or("'progress' must be a number of meters")? as f32,
                "progress_ratio" => {
                    let r = v.as_f64().ok_or("'progress_ratio' must be a number (0 to 1)")? as f32;
                    let len = node.parent().and_then(|p| rail_scene::baked_path(self.ctx.tree, p)).map_or(0.0, |b| b.length());
                    progress = r * len;
                }
                "rotate" => rotate = v.truthy(),
                _ => looping = v.truthy(),
            }
            if let Some(m) = self.tree().get_mut(n) {
                m.kind = NodeKind::PathFollow3D { progress, looping, rotate };
            }
            return Ok(());
        }
        if let (NodeKind::Path3D { .. }, "closed") = (node.kind, name) {
            if let Some(m) = self.tree().get_mut(n) {
                m.kind = NodeKind::Path3D { closed: v.truthy() };
            }
            return Ok(());
        }
        if let (NodeKind::Timer { mut wait_time, mut one_shot, mut autostart }, "wait_time" | "one_shot" | "autostart") = (node.kind, name) {
            match name {
                "wait_time" => wait_time = v.as_f64().ok_or("'wait_time' must be a number of seconds")?.max(0.001) as f32,
                "one_shot" => one_shot = v.truthy(),
                _ => autostart = v.truthy(),
            }
            if let Some(m) = self.tree().get_mut(n) {
                m.kind = NodeKind::Timer { wait_time, one_shot, autostart };
            }
            return Ok(());
        }
        if matches!((node.kind, name), (NodeKind::Light { .. } | NodeKind::SpotLight { .. }, "light_energy") | (NodeKind::Light { .. }, "omni_range") | (NodeKind::SpotLight { .. }, "spot_range" | "spot_angle")) {
            let x = v.as_f64().ok_or_else(|| format!("'{name}' must be a number, not {}", v.ty().name()))?.max(0.0) as f32;
            let kind = match node.kind {
                NodeKind::Light { color, range, shadow, .. } if name == "light_energy" => NodeKind::Light { color, intensity: x, range, shadow },
                NodeKind::Light { color, intensity, shadow, .. } => NodeKind::Light { color, intensity, range: x, shadow },
                NodeKind::SpotLight { color, range, angle, shadow, .. } if name == "light_energy" => NodeKind::SpotLight { color, intensity: x, range, angle, shadow },
                NodeKind::SpotLight { color, intensity, angle, shadow, .. } if name == "spot_range" => NodeKind::SpotLight { color, intensity, range: x, angle, shadow },
                NodeKind::SpotLight { color, intensity, range, shadow, .. } => NodeKind::SpotLight { color, intensity, range, angle: x.clamp(1.0, 89.0), shadow },
                k => k,
            };
            if let Some(m) = self.tree().get_mut(n) {
                m.kind = kind;
            }
            return Ok(());
        }
        if let (NodeKind::Camera { mut fov, mut near, mut far, current }, "fov" | "near" | "far" | "current") = (node.kind, name) {
            let f = |v: &Val| v.as_f64().map(|x| x as f32).ok_or_else(|| format!("'{name}' must be a number, not {}", v.ty().name()));
            match name {
                "fov" => fov = f(v)?.clamp(1.0, 179.0).to_radians(),
                "near" => near = f(v)?.max(0.001),
                "far" => far = f(v)?.max(0.01),
                "current" => {
                    if v.truthy() {
                        make_camera_3d_current(self.tree(), n);
                    } else if let Some(NodeKind::Camera { current, .. }) = self.tree().get_mut(n).map(|x| &mut x.kind) {
                        *current = false;
                    }
                    return Ok(());
                }
                _ => {}
            }
            if let Some(m) = self.tree().get_mut(n) {
                m.kind = NodeKind::Camera { fov, near, far: far.max(near + 0.001), current };
            }
            return Ok(());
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
        // A shape switched off: nothing collides with it and rays pass
        // (a dead character); a body moved to other layers.
        if let (NodeKind::CollisionShape { shape, flat, .. }, "disabled") = (node.kind, name) {
            if let Some(m) = tree.get_mut(n) {
                m.kind = NodeKind::CollisionShape { shape, flat, disabled: v.truthy() };
            }
            return Ok(());
        }
        if matches!(name, "collision_layer" | "collision_mask") {
            let bits = v.as_f64().ok_or_else(|| format!("'{name}' must be a number (layer bits)"))? as i64 as u32;
            let set = |mut b: rail_scene::Body| {
                if name == "collision_layer" {
                    b.layer = bits;
                } else {
                    b.mask = bits;
                }
                b
            };
            let kind = match node.kind {
                NodeKind::StaticBody { body } => NodeKind::StaticBody { body: set(body) },
                NodeKind::RigidBody { body } => NodeKind::RigidBody { body: set(body) },
                NodeKind::KinematicBody { body } => NodeKind::KinematicBody { body: set(body) },
                _ => return Err(format!("'{}' ({}) is not a body: no '{name}'", node.name.as_str(), kind_label(&node.kind))),
            };
            if let Some(m) = tree.get_mut(n) {
                m.kind = kind;
            }
            return Ok(());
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
                    NodeKind::SpotLight { intensity, range, angle, shadow, .. } => NodeKind::SpotLight { color: rgb, intensity, range, angle, shadow },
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

    fn builtin_call(&mut self, n: NodeId, m: &str, a: &[Val]) -> Result<Val, String> {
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
                // A Ragdoll3D shares it out over its bones.
                if self.ctx.tree.get(n).is_some_and(|x| matches!(x.kind, NodeKind::Ragdoll { .. })) {
                    self.ctx.bus.requests.push(Request::RagdollImpulse(n, v));
                } else {
                    self.ctx.bus.requests.push(Request::Impulse(n, v));
                }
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
                let mask = match a.get(2) {
                    None | Some(Val::Null) => None,
                    Some(v) => Some(v.as_f64().ok_or("raycast(from, to, mask): the mask must be a number (layer bits)")? as i64 as u32),
                };
                match raycast_with(self.ctx.tree, &self.ctx.bus.meshes, from, to, Some(n), mask) {
                    Some((hit, p, _, normal)) => Val::dict(vec![(Val::str("node"), Val::Node(hit)), (Val::str("position"), Val::Vec3(p)), (Val::str("normal"), Val::Vec3(normal))]),
                    None => Val::dict(Vec::new()),
                }
            }
            "spawn_scene" => {
                let parent = match a.get(1) {
                    Some(Val::Node(p)) => *p,
                    Some(Val::Null) | None => parent_of(self.ctx.tree, n).unwrap_or(n),
                    Some(_) => return Err("spawn_scene(path, parent): the parent must be a node".into()),
                };
                let path = text(0)?;
                let ctx = &mut *self.ctx;
                match ctx.spawner.as_deref_mut() {
                    // Made now: the script gets the new root back.
                    Some(sp) => {
                        let (ids, doc) = sp.spawn(ctx.tree, &path, parent).map_err(|e| format!("spawn_scene(\"{path}\"): {e}"))?;
                        if let Some(w) = ctx.world.as_deref_mut() {
                            w.attach_from_scene(&doc, &ids, &mut ctx.bus.groups, &mut |f| sp.read(f)).map_err(|e| format!("spawn_scene(\"{path}\"): {e}"))?;
                        }
                        let root = ids.first().copied();
                        ctx.bus.requests.push(Request::Spawned(ids));
                        root.map(Val::Node).unwrap_or_default()
                    }
                    None => {
                        ctx.bus.requests.push(Request::Spawn { path, parent });
                        Val::Null
                    }
                }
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
            "get_path_length" | "get_point_count" | "get_point" | "set_point" | "add_point" | "clear_points" | "sample_path" if self.ctx.tree.get(n).is_some_and(|x| matches!(x.kind, NodeKind::Path3D { .. })) => {
                let mut pts = rail_scene::path::parse_points(self.ctx.tree.text(n));
                let idx = |i: usize, len: usize| -> Result<usize, String> {
                    let k = a.get(i).and_then(|v| v.as_f64()).ok_or_else(|| format!("{m}: argument {} must be a point number", i + 1))? as i64;
                    if k < 0 || k as usize >= len {
                        return Err(format!("{m}: no point {k} (the path has {len})"));
                    }
                    Ok(k as usize)
                };
                let vec = |i: usize| a.get(i).and_then(|v| v.as_vec3()).ok_or_else(|| format!("{m}: argument {} must be a Vec3", i + 1));
                match m {
                    "get_path_length" => Val::Float(rail_scene::baked_path(self.ctx.tree, n).map_or(0.0, |b| b.length()) as f64),
                    "get_point_count" => Val::Int(pts.len() as i64),
                    "get_point" => Val::Vec3(pts[idx(0, pts.len())?]),
                    "sample_path" => {
                        let d = a.first().and_then(|v| v.as_f64()).ok_or("sample_path(distance): distance must be a number")? as f32;
                        let b = rail_scene::baked_path(self.ctx.tree, n).unwrap_or_default();
                        Val::Vec3(b.sample(d, b.closed).0)
                    }
                    _ => {
                        match m {
                            "set_point" => {
                                let i = idx(0, pts.len())?;
                                pts[i] = vec(1)?;
                            }
                            "add_point" => pts.push(vec(0)?),
                            _ => pts.clear(),
                        }
                        self.tree().set_text(n, &rail_scene::path::points_text(&pts));
                        Val::Null
                    }
                }
            }
            "make_current" if self.ctx.tree.get(n).is_some_and(|x| matches!(x.kind, NodeKind::Camera { .. })) => {
                make_camera_3d_current(self.tree(), n);
                Val::Null
            }
            "set_bone_rotation" | "set_bone_scale" => {
                if !self.ctx.tree.get(n).is_some_and(|x| matches!(x.kind, NodeKind::MeshInstance { .. })) {
                    return Err(format!("{m}() is for a MeshInstance3D that shows a skinned model"));
                }
                let bone = text(0)?;
                let v = a.get(1).unwrap_or(&Val::Null);
                if m == "set_bone_rotation" {
                    let e = vec3_of(v, "the rotation (Vec3, radians)")?;
                    self.ctx.bus.requests.push(Request::BoneRotation(n, bone, from_euler(e)));
                } else {
                    let s = match v {
                        Val::Vec3(s) => *s,
                        v => Vec3::splat(v.as_f64().ok_or_else(|| format!("set_bone_scale(): the scale must be a number or a Vec3, not {}", v.ty().name()))? as f32),
                    };
                    self.ctx.bus.requests.push(Request::BoneScale(n, bone, s));
                }
                Val::Null
            }
            "start_simulation" | "stop_simulation" | "is_simulating" if self.ctx.tree.get(n).is_some_and(|x| matches!(x.kind, NodeKind::Ragdoll { .. })) => match m {
                "start_simulation" => {
                    self.ctx.bus.requests.push(Request::Ragdoll(n, true));
                    if !self.ctx.bus.ragdolls.contains(&n) {
                        self.ctx.bus.ragdolls.push(n);
                    }
                    Val::Null
                }
                "stop_simulation" => {
                    self.ctx.bus.requests.push(Request::Ragdoll(n, false));
                    self.ctx.bus.ragdolls.retain(|x| *x != n);
                    Val::Null
                }
                _ => Val::Bool(self.ctx.bus.ragdolls.contains(&n)),
            },
            "start" | "stop" | "is_stopped" if self.ctx.tree.get(n).is_some_and(|x| matches!(x.kind, NodeKind::Timer { .. })) => {
                let Some(NodeKind::Timer { wait_time, .. }) = self.ctx.tree.get(n).map(|x| x.kind) else { unreachable!() };
                let i = match self.ctx.bus.timers.iter().position(|t| t.0 == n) {
                    Some(i) => i,
                    None => {
                        self.ctx.bus.timers.push((n, wait_time, false));
                        self.ctx.bus.timers.len() - 1
                    }
                };
                let t = &mut self.ctx.bus.timers[i];
                match m {
                    "start" => {
                        let secs = a.first().and_then(|v| v.as_f64()).map(|x| x as f32).unwrap_or(wait_time);
                        *t = (n, secs.max(0.001), true);
                        Val::Null
                    }
                    "stop" => {
                        t.2 = false;
                        Val::Null
                    }
                    _ => Val::Bool(!t.2),
                }
            }
            "play_at" if self.ctx.tree.get(n).is_some_and(|x| matches!(x.kind, NodeKind::AudioSource { .. })) => {
                let p = vec3_of(a.first().unwrap_or(&Val::Null), "play_at(position): the place (Vec3)")?;
                self.ctx.bus.requests.push(Request::AudioPlayAt(n, p));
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
            "Input.get_joy_axis" => {
                let axis = match a.first() {
                    Some(Val::Str(s)) => match &**s {
                        "left_x" => 0,
                        "left_y" => 1,
                        "right_x" => 2,
                        "right_y" => 3,
                        "trigger_left" => 4,
                        "trigger_right" => 5,
                        o => return Err(format!("Input.get_joy_axis(\"{o}\"): the axis is left_x, left_y, right_x, right_y, trigger_left or trigger_right")),
                    },
                    Some(v) => v.as_f64().map(|x| x as usize).filter(|x| *x < 6).ok_or("Input.get_joy_axis(axis): 0..5 or a name like \"left_x\"")?,
                    None => 0,
                };
                Val::Float(self.ctx.input.map_or(0.0, |(_, st)| st.pad_axes[axis]) as f64)
            }
            "Input.get_joy_vector" => {
                let st = self.ctx.input.map(|(_, st)| st.pad_axes).unwrap_or([0.0; 6]);
                let right = a.first().and_then(|v| v.as_str()) == Some("right");
                let (x, y) = if right { (st[2], st[3]) } else { (st[0], st[1]) };
                let v = rail_math::Vec2::new(x, y);
                Val::Vec2(if v.length() > 1.0 { v.normalize_or_zero() } else { v })
            }
            "Input.is_joy_connected" => Val::Bool(self.ctx.input.is_some_and(|(_, st)| st.pad_connected)),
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
            "Game.quit" => {
                self.ctx.bus.requests.push(Request::Quit);
                Val::Null
            }
            "Game.set_paused" => {
                self.ctx.bus.game_paused = a.first().is_some_and(|v| v.truthy());
                Val::Null
            }
            "Game.is_paused" => Val::Bool(self.ctx.bus.game_paused),
            "Game.set_time_scale" => {
                let s = a.first().and_then(|v| v.as_f64()).ok_or("Game.set_time_scale(scale): a number (1 = normal, 0.5 = slow motion)")?;
                self.ctx.bus.time_scale = (s as f32).clamp(0.0, 16.0);
                Val::Null
            }
            "Game.get_time_scale" => Val::Float(self.ctx.bus.time_scale as f64),
            "Game.get_fps" => Val::Float(self.ctx.bus.fps as f64),
            "Game.set_locale" => {
                let code = a.first().and_then(|v| v.as_str()).ok_or("Game.set_locale(\"tr\"): a language code from the translation files")?.to_string();
                let ok = self.ctx.bus.i18n.set_locale(&code);
                if ok {
                    self.ctx.bus.locale_changed = true;
                }
                Val::Bool(ok)
            }
            "Game.get_locale" => Val::str(self.ctx.bus.i18n.locale()),
            "Game.get_locales" => Val::array(self.ctx.bus.i18n.langs.iter().map(|l| Val::str(l)).collect()),
            "Display.set_fullscreen" => {
                let on = a.first().is_some_and(|v| v.truthy());
                self.ctx.bus.fullscreen = on;
                self.ctx.bus.requests.push(Request::Fullscreen(on));
                Val::Null
            }
            "Display.is_fullscreen" => Val::Bool(self.ctx.bus.fullscreen),
            "Display.set_window_size" => {
                let n = |i: usize| a.get(i).and_then(|v| v.as_f64()).map(|x| x.clamp(160.0, 16384.0) as u32).ok_or("Display.set_window_size(width, height): numbers of pixels");
                let (w, h) = (n(0)?, n(1)?);
                self.ctx.bus.window_size = (w, h);
                self.ctx.bus.requests.push(Request::WindowSize(w, h));
                Val::Null
            }
            "Display.get_window_size" => Val::Vec2(rail_math::Vec2::new(self.ctx.bus.window_size.0 as f32, self.ctx.bus.window_size.1 as f32)),
            "Display.set_vsync" => {
                let on = a.first().is_some_and(|v| v.truthy());
                self.ctx.bus.vsync = on;
                self.ctx.bus.requests.push(Request::VSync(on));
                Val::Null
            }
            "Display.is_vsync" => Val::Bool(self.ctx.bus.vsync),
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
            "get_forward" | "get_right" | "get_up" => {
                let local = match m {
                    "get_forward" => Vec3::new(0.0, 0.0, -1.0),
                    "get_right" => Vec3::X,
                    _ => Vec3::Y,
                };
                Val::Vec3(self.ctx.tree.global(n).map(|g| g.transform_vector(local).normalize_or_zero()).unwrap_or(local))
            }
            "tr" => {
                let key = match a.first() {
                    Some(Val::Str(s)) => s.to_string(),
                    Some(v) => format!("{v}"),
                    None => return Err("tr(\"KEY\"): the key to translate".into()),
                };
                Val::str(self.ctx.bus.i18n.tr(&key))
            }
            "tween_property" => {
                // tween_property(node, "property", to, seconds, ease = "linear")
                let target = match a.first() {
                    Some(Val::Node(t)) => *t,
                    _ => return Err("tween_property(node, \"property\", to, seconds): the first argument is the node".into()),
                };
                let prop = a.get(1).and_then(|v| v.as_str()).ok_or("tween_property(node, \"property\", to, seconds): the property's name is text")?.to_string();
                let to = a.get(2).cloned().unwrap_or_default();
                let duration = a.get(3).and_then(|v| v.as_f64()).ok_or("tween_property(node, \"property\", to, seconds): the time is a number of seconds")?.max(0.0) as f32;
                let ease = match a.get(4).and_then(|v| v.as_str()) {
                    None | Some("linear") => 0,
                    Some("in") => 1,
                    Some("out") => 2,
                    Some("in_out") => 3,
                    Some(o) => return Err(format!("tween_property(..., \"{o}\"): the ease is \"linear\", \"in\", \"out\" or \"in_out\"")),
                };
                let from = self.get_prop(target, &prop)?;
                // A new tween of the same property replaces the old one.
                self.ctx.bus.tweens.retain(|t| !(t.node == target && *t.prop == *prop));
                self.ctx.bus.tweens.push(Tween { node: target, prop: prop.into(), from, to, time: 0.0, duration, ease });
                Val::Float(duration as f64)
            }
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
                let e = format!("{NO_FUNCTION}'{other}'");
                return Err(match super::error::suggest(other, super::compile::NODE_METHODS.iter().map(|x| x.0)) {
                    Some(h) => format!("{e} — {h}"),
                    None => e,
                });
            }
        })
    }

    /// The name of `n` and its kind (for messages).
    fn label(&self, n: NodeId) -> String {
        match self.ctx.tree.get(n) {
            Some(x) => format!("'{}' ({})", x.name.as_str(), type_label(&x.kind)),
            None => "a removed node".into(),
        }
    }

    /// Run `f` on the script of `n` (another node's script, from this one).
    fn with_script<T>(&mut self, n: NodeId, f: impl FnOnce(&mut dyn crate::NodeScript, &mut crate::ScriptCtx) -> Result<T, String>) -> Result<crate::ScriptAt<T>, String> {
        crate::with_script(self.ctx, n, f)
    }

    fn script_var_names(&mut self, n: NodeId) -> Vec<String> {
        self.ctx.world.as_deref_mut().map(|w| w.var_names(n)).unwrap_or_default()
    }

    fn busy(&self, n: NodeId) -> String {
        format!("the Rust script of {} is running the call that led here (A calls B, B calls back into A); return a value instead, or use a signal", self.label(n))
    }

    /// has_method / call / get / set on a node.
    fn reflect(&mut self, n: NodeId, m: &str, a: &[Val]) -> Result<Val, String> {
        let name = a.first().and_then(|v| v.as_str()).map(str::to_string).ok_or_else(|| format!("{m}() needs a name (text) as argument 1"))?;
        match m {
            "has_method" => {
                let builtin = NODE_METHODS.iter().any(|x| x.0 == name) && !matches!(name.as_str(), "has_method" | "call" | "get" | "set");
                let script = self.ctx.world.as_deref().is_some_and(|w| w.has_func(n, &name));
                Ok(Val::Bool(builtin || script))
            }
            "call" => self.node_call(n, &name, &a[1..]),
            "get" => self.get_prop(n, &name),
            _ => {
                let v = a.get(1).ok_or("set() needs a name and a value")?;
                self.set_prop(n, &name, v)?;
                Ok(Val::Null)
            }
        }
    }
}

impl Api for SceneApi<'_, '_> {
    /// Built-in properties of the node, or a variable of its script.
    fn get_prop(&mut self, n: NodeId, name: &str) -> Result<Val, String> {
        let mut busy = false;
        let builtin_name = BUILTIN_PROPS.contains(&name);
        if !builtin_name {
            match self.with_script(n, |s, c| s.get_var(c, name))? {
                crate::ScriptAt::Ran(Some(v)) => return Ok(v),
                crate::ScriptAt::Busy => busy = true,
                _ => {}
            }
        }
        match self.builtin_get_prop(n, name) {
            Err(e) if builtin_name && (e.contains("has no property") || e.contains("has no color")) => match self.with_script(n, |s, c| s.get_var(c, name))? {
                crate::ScriptAt::Ran(Some(v)) => Ok(v),
                crate::ScriptAt::Busy => Err(self.busy(n)),
                _ => Err(e),
            },
            Err(_) if busy => Err(self.busy(n)),
            Err(e) if e.contains("has no property") => {
                let vars = self.script_var_names(n);
                Err(match super::error::suggest(name, vars.iter().map(|s| s.as_str()).chain(NODE_PROPS.iter().map(|p| p.0))) {
                    Some(h) => format!("{} has no property or script variable '{name}' — {h}", self.label(n)),
                    None => format!("{} has no property or script variable '{name}'", self.label(n)),
                })
            }
            r => r,
        }
    }

    /// Built-in properties of the node, or a variable of its script.
    fn set_prop(&mut self, n: NodeId, name: &str, v: &Val) -> Result<(), String> {
        let mut busy = false;
        let builtin_name = BUILTIN_PROPS.contains(&name);
        if !builtin_name {
            match self.with_script(n, |s, c| s.set_var(c, name, v))? {
                crate::ScriptAt::Ran(true) => return Ok(()),
                crate::ScriptAt::Busy => busy = true,
                _ => {}
            }
        }
        match self.builtin_set_prop(n, name, v) {
            Err(e) if builtin_name && (e.contains("has no property") || e.contains("has no color")) => match self.with_script(n, |s, c| s.set_var(c, name, v))? {
                crate::ScriptAt::Ran(true) => Ok(()),
                crate::ScriptAt::Busy => Err(self.busy(n)),
                _ => Err(e),
            },
            Err(_) if busy => Err(self.busy(n)),
            Err(e) if e.contains("has no property") => Err(format!("{} has no property or script variable '{name}'", self.label(n))),
            r => r,
        }
    }

    /// A function of the node's script (it comes first), else a built-in
    /// node method.
    fn node_call(&mut self, n: NodeId, m: &str, a: &[Val]) -> Result<Val, String> {
        if matches!(m, "has_method" | "call" | "get" | "set") {
            return self.reflect(n, m, a);
        }
        let script_has = self.ctx.world.as_deref().is_some_and(|w| w.has_func(n, m));
        if script_has {
            if let crate::ScriptAt::Ran(Some(v)) = self.with_script(n, |s, c| s.call_func(c, m, a)).map_err(|e| format!("{m}() on {}:\n{e}", self.label(n)))? {
                return Ok(v);
            }
        }
        match self.builtin_call(n, m, a) {
            Err(e) if e.starts_with(NO_FUNCTION) => {
                // Rust plugins answer by name.
                match self.with_script(n, |s, c| s.call_func(c, m, a))? {
                    crate::ScriptAt::Ran(Some(v)) => Ok(v),
                    crate::ScriptAt::Busy => Err(self.busy(n)),
                    _ => {
                        let funcs = self.ctx.world.as_deref_mut().map(|w| w.func_names(n)).unwrap_or_default();
                        let hint = super::error::suggest(m, funcs.iter().map(|s| s.as_str()).chain(NODE_METHODS.iter().map(|x| x.0)));
                        let mut msg = format!("{} has no function '{m}'", self.label(n));
                        if let Some(h) = hint {
                            msg = format!("{msg} — {h}");
                        } else if !funcs.is_empty() {
                            msg = format!("{msg} (its script has: {})", funcs.join(", "));
                        }
                        Err(msg)
                    }
                }
            }
            r => r,
        }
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
