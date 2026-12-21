//! Scene physics (3D): StaticBody and RigidBody nodes with CollisionShape
//! children become colliders and props of a `rail_physics::PhysicsWorld`.
//! The world runs at a fixed 60 Hz step (deterministic); each step writes
//! the rigid bodies' positions and rotations back into their nodes.
//!
//! Shapes collide as what they are (rail_physics::rigid): boxes (turning
//! with their body), spheres, capsules, and for static bodies Mesh shapes
//! with the real triangles of the MeshInstance3D nodes under the body.
//! Bodies collide when either one's mask has the other's layer.

use rail_math::{Mat4, Quat, Vec3};
use rail_math::Vec2;
use rail_physics::geom::Geom;
use rail_physics::rigid::{BodyDesc as RigidDesc, BodyId as RigidId, BodyShape, BodyType, DistanceJoint, HingeJoint, RigidWorld, SliderJoint};
use rail_physics::trimesh::TriMesh;
use rail_physics2d::{BodyDesc, BodyId, BodyKind, DistanceJoint2D, Shape2D, World2D};
use rail_render::MeshStore;
use rail_scene::{Body, JointType, NodeId, NodeKind, SceneTree, Shape};

/// Fixed simulation step.
pub const STEP: f32 = 1.0 / 60.0;
/// Most rigid bodies a scene can have.
pub const MAX_BODIES: usize = 1024;
/// Gravity in m/s² (Godot's default).
pub const GRAVITY: f32 = 9.8;
/// 2D gravity in pixels/s² (Godot's default).
pub const GRAVITY_2D: f32 = 980.0;

/// A body node and the body that simulates it (its origin is the node's).
#[derive(Clone, Copy, Debug)]
struct Rigid {
    node: NodeId,
    body: RigidId,
}

/// A 2D body node and its body in the 2D world. Positions are pixels with
/// y down (as in the editor); the 2D world has y up, so y is flipped.
#[derive(Clone, Copy, Debug)]
struct Flat {
    node: NodeId,
    id: BodyId,
    /// Shape center relative to the body node, in pixels.
    offset: Vec2,
    /// Where a kinematic body was last frame (pixels).
    last: Vec2,
}

pub struct ScenePhysics {
    pub world: RigidWorld,
    /// The 2D bodies (StaticBody2D, RigidBody2D, KinematicBody2D).
    pub world_2d: World2D,
    rigids: Vec<Rigid>,
    /// Kinematic bodies: moved by scripts, they push rigid bodies.
    kins: Vec<Rigid>,
    statics_2d: Vec<NodeId>,
    /// TileMap2D nodes and the static bodies of their solid tiles.
    tiles_2d: Vec<(NodeId, Vec<BodyId>)>,
    rigids_2d: Vec<Flat>,
    kins_2d: Vec<Flat>,
    statics: Vec<NodeId>,
    acc: f32,
    /// Fixed steps run so far.
    pub steps: u64,
    /// (area, body) pairs that overlapped at the last `area_events`.
    inside: Vec<(NodeId, NodeId)>,
    joint_nodes: Vec<NodeId>,
    /// Static bodies' Mesh shapes (shared with scripts' moves and rays).
    pub mesh_colliders: Vec<rail_scene::collide::MeshCollider>,
    /// Set when `mesh_colliders` changed (the engine passes them on, then clears it).
    pub meshes_changed: bool,
    /// The world bodies of static body nodes (removed with their nodes).
    static_bodies: Vec<(NodeId, RigidId)>,
}

impl Default for ScenePhysics {
    fn default() -> Self {
        Self::new()
    }
}

/// World position, rotation and scale of a node (see rail_scene::collide).
pub use rail_scene::collide::world_trs;

fn abs3(v: Vec3) -> Vec3 {
    Vec3::new(v.x.abs(), v.y.abs(), v.z.abs())
}

impl ScenePhysics {
    pub fn new() -> Self {
        let mut world = RigidWorld::new();
        world.gravity = Vec3::new(0.0, -GRAVITY, 0.0);
        let mut world_2d = World2D::new(MAX_BODIES, MAX_BODIES * 4, 64);
        world_2d.gravity = Vec2::new(0.0, -GRAVITY_2D);
        ScenePhysics {
            world,
            world_2d,
            rigids: Vec::new(),
            kins: Vec::new(),
            statics_2d: Vec::new(),
            tiles_2d: Vec::new(),
            rigids_2d: Vec::new(),
            kins_2d: Vec::new(),
            statics: Vec::new(),
            acc: 0.0,
            steps: 0,
            inside: Vec::new(),
            joint_nodes: Vec::new(),
            mesh_colliders: Vec::new(),
            meshes_changed: true,
            static_bodies: Vec::new(),
        }
    }

    /// Build the physics world from the bodies in `tree` (call after
    /// `update_transforms`).
    pub fn build(tree: &SceneTree, meshes: &MeshStore) -> Self {
        let mut p = Self::new();
        p.add_missing(tree, meshes);
        p
    }

    /// Number of simulated rigid bodies and static bodies (3D).
    pub fn counts(&self) -> (usize, usize) {
        (self.rigids.len(), self.statics.len())
    }

    /// Number of 2D rigid, static and kinematic bodies.
    /// Static bodies for the solid tiles of TileMap2D nodes not added yet.
    pub fn add_tiles(&mut self, tree: &SceneTree, cells: &[std::sync::Arc<rail_scene::TileCells>]) {
        for &id in tree.ordered() {
            if matches!(tree.get(id).map(|n| n.kind), Some(NodeKind::TileMap2D { .. })) && !self.tiles_2d.iter().any(|t| t.0 == id) {
                let bodies = self.tile_bodies(tree, cells, id);
                self.tiles_2d.push((id, bodies));
            }
        }
    }

    /// The tiles of `id` changed (a script): make its bodies again.
    pub fn rebuild_tiles(&mut self, tree: &SceneTree, cells: &[std::sync::Arc<rail_scene::TileCells>], id: NodeId) {
        if let Some(i) = self.tiles_2d.iter().position(|t| t.0 == id) {
            let (_, old) = self.tiles_2d.swap_remove(i);
            for b in old {
                self.world_2d.remove(b);
            }
        }
        let bodies = self.tile_bodies(tree, cells, id);
        self.tiles_2d.push((id, bodies));
    }

    fn tile_bodies(&mut self, tree: &SceneTree, cells: &[std::sync::Arc<rail_scene::TileCells>], id: NodeId) -> Vec<BodyId> {
        let Some(node) = tree.get(id) else { return Vec::new() };
        let NodeKind::TileMap2D { tile_size, cells: h, collision_layer, .. } = node.kind else { return Vec::new() };
        let Some(c) = cells.get(h.0 as usize) else { return Vec::new() };
        let g = node.global();
        let mut out = Vec::new();
        for (x, y, w, hh) in c.solid_rects() {
            let (a, _) = rail_scene::tilemap::cell_rect(g, tile_size, x, y);
            let (_, b) = rail_scene::tilemap::cell_rect(g, tile_size, x + w as i32 - 1, y + hh as i32 - 1);
            let center = (a + b) * 0.5;
            let d = BodyDesc { kind: BodyKind::Static, shape: Shape2D::Box { half: (b - a) * 0.5 }, pos: Vec2::new(center.x, -center.y), layer: collision_layer, mask: u32::MAX, ..BodyDesc::default() };
            if let Some(b) = self.world_2d.add(&d) {
                out.push(b);
            }
        }
        out
    }

    pub fn counts_2d(&self) -> (usize, usize, usize) {
        (self.rigids_2d.len(), self.statics_2d.len(), self.kins_2d.len())
    }

    /// Add bodies that are in the tree but not in the world yet (scenes
    /// spawned by scripts).
    pub fn add_missing(&mut self, tree: &SceneTree, meshes: &MeshStore) {
        for &id in tree.ordered() {
            let Some(node) = tree.get(id) else { continue };
            match node.kind {
                NodeKind::StaticBody { body } if !body.flat && !self.statics.contains(&id) => {
                    self.add_static(tree, meshes, id, &body);
                    self.statics.push(id);
                }
                NodeKind::RigidBody { body } if !body.flat && !self.rigids.iter().any(|r| r.node == id) => {
                    if let Some(r) = self.add_body(tree, meshes, id, &body, BodyType::Dynamic) {
                        self.rigids.push(r);
                    }
                }
                NodeKind::KinematicBody { body } if !body.flat && !self.kins.iter().any(|r| r.node == id) => {
                    if let Some(r) = self.add_body(tree, meshes, id, &body, BodyType::Kinematic) {
                        self.kins.push(r);
                    }
                }
                NodeKind::StaticBody { body } if body.flat && !self.statics_2d.contains(&id) => {
                    for (c, shape) in flat_shapes_of(tree, id) {
                        let (pos, _, scale) = world_trs(tree, c);
                        if let Some(sh) = shape_2d(&shape, scale) {
                            let d = BodyDesc { kind: BodyKind::Static, shape: sh, pos: Vec2::new(pos.x, -pos.y), ..desc_2d(&body) };
                            self.world_2d.add(&d);
                        }
                    }
                    self.statics_2d.push(id);
                }
                NodeKind::RigidBody { body } if body.flat && !self.rigids_2d.iter().any(|r| r.node == id) => {
                    if let Some(f) = self.add_flat(tree, id, &body, BodyKind::Dynamic) {
                        self.rigids_2d.push(f);
                    }
                }
                NodeKind::KinematicBody { body } if body.flat && !self.kins_2d.iter().any(|r| r.node == id) => {
                    if let Some(f) = self.add_flat(tree, id, &body, BodyKind::Kinematic) {
                        self.kins_2d.push(f);
                    }
                }
                _ => {}
            }
        }
        // Joints last: they connect bodies added above.
        for &id in tree.ordered() {
            let Some(NodeKind::Joint { joint, other, min, max, flat }) = tree.get(id).map(|n| n.kind) else { continue };
            if self.joint_nodes.contains(&id) {
                continue;
            }
            self.joint_nodes.push(id);
            let a = tree.get(id).and_then(|n| n.parent());
            let b = if other.as_str().is_empty() { None } else { tree.get_node(id, other.as_str()) };
            let pin = tree.global(id).map(|g| g.transform_point(Vec3::ZERO)).unwrap_or(Vec3::ZERO);
            let axis = |v: Vec3| tree.global(id).map(|g| g.transform_vector(v).normalize_or_zero()).unwrap_or(v);
            if flat {
                self.add_joint_2d(tree, a, b, pin, joint, min, max);
            } else if matches!(joint, JointType::Hinge | JointType::Slider) {
                self.add_axis_joint(a, b, pin, joint, axis(Vec3::new(0.0, 0.0, 1.0)), axis(Vec3::X), min, max);
            } else {
                self.add_joint_3d(a, b, pin, joint, min, max);
            }
        }
    }

    /// The layer and mask of the body of `n` (a body node above a ragdoll),
    /// set to `to` when given. None: `n` has no body.
    pub fn body_layers(&mut self, n: NodeId, to: Option<(u32, u32)>) -> Option<(u32, u32)> {
        let id = self.body_of(Some(n))?;
        let b = self.world.get_mut(id)?;
        let old = (b.layer, b.mask);
        if let Some((layer, mask)) = to {
            b.layer = layer;
            b.mask = mask;
        }
        Some(old)
    }

    fn body_of(&self, n: Option<NodeId>) -> Option<RigidId> {
        let n = n?;
        self.rigids.iter().chain(&self.kins).find(|r| r.node == n).map(|r| r.body)
    }

    /// Joint end at world point `p` on node `n`'s body, or the world.
    fn end_at(&self, n: Option<NodeId>, p: Vec3) -> (Option<RigidId>, Vec3) {
        match self.body_of(n).and_then(|id| self.world.get(id).map(|b| (id, b))) {
            Some((id, b)) => (Some(id), b.rot.conjugate().rotate(p - b.pos)),
            None => (None, p),
        }
    }

    fn center_of(&self, n: Option<NodeId>) -> Option<Vec3> {
        self.body_of(n).and_then(|id| self.world.get(id)).map(|b| b.pos)
    }

    fn add_joint_3d(&mut self, a: Option<NodeId>, b: Option<NodeId>, pin: Vec3, joint: JointType, min: f32, max: f32) {
        if self.body_of(a).is_none() && self.body_of(b).is_none() {
            return;
        }
        // A pin keeps the bodies' origins (or an origin and the pin) at
        // their distance: they swing around each other like a rod.
        let (ea, eb, len) = match joint {
            JointType::Pin | JointType::Hinge | JointType::Slider => match (self.center_of(a), self.center_of(b)) {
                (Some(ca), Some(cb)) => (self.end_at(a, ca), self.end_at(b, cb), (ca - cb).length()),
                (Some(ca), None) => (self.end_at(a, ca), (None, pin), (ca - pin).length()),
                (None, Some(cb)) => ((None, pin), self.end_at(b, cb), (cb - pin).length()),
                (None, None) => return,
            },
            JointType::Distance => match self.center_of(b) {
                // On A at the joint, to B's origin.
                Some(cb) => (self.end_at(a, pin), self.end_at(b, cb), (pin - cb).length()),
                // From A's origin to the joint's position in the world.
                None => {
                    let ca = self.center_of(a).unwrap_or(pin);
                    (self.end_at(a, ca), (None, pin), (pin - ca).length())
                }
            },
        };
        let (lo, hi) = match joint {
            JointType::Distance if max > 0.0 => (min.clamp(0.0, max), max),
            _ => (len, len),
        };
        self.world.joints.push(DistanceJoint { a: ea.0, anchor_a: ea.1, b: eb.0, anchor_b: eb.1, min: lo, max: hi });
    }

    /// A HingeJoint3D (around `z`) or SliderJoint3D (along `x`) at `pin`
    /// (world), between A and B (B: the world when it has no body).
    #[allow(clippy::too_many_arguments)]
    fn add_axis_joint(&mut self, a: Option<NodeId>, b: Option<NodeId>, pin: Vec3, joint: JointType, z: Vec3, x: Vec3, min: f32, max: f32) {
        let (ba, bb) = (self.body_of(a), self.body_of(b));
        if ba.is_none() && bb.is_none() {
            return;
        }
        let rot = |id: Option<RigidId>| id.and_then(|i| self.world.get(i)).map(|b| b.rot);
        // A direction in body space (or the world's).
        let local = |id: Option<RigidId>, v: Vec3| rot(id).map_or(v, |q| q.conjugate().rotate(v));
        let ea = self.end_at(a, pin);
        let eb = self.end_at(b, pin);
        let limited = min != 0.0 || max != 0.0;
        match joint {
            JointType::Hinge => {
                // Any direction across the axis, to measure the angle by.
                let across = if z.cross(Vec3::Y).length() > 0.1 { z.cross(Vec3::Y).normalize_or_zero() } else { z.cross(Vec3::X).normalize_or_zero() };
                let limit = limited.then(|| (min.min(max).to_radians(), max.max(min).to_radians()));
                self.world.hinges.push(HingeJoint { a: ea.0, anchor_a: ea.1, b: eb.0, anchor_b: eb.1, axis_a: local(ba, z), axis_b: local(bb, z), ref_a: local(ba, across), ref_b: local(bb, across), limit });
            }
            _ => {
                let qa = rot(ba).unwrap_or(rail_math::Quat::IDENTITY);
                let qb = rot(bb).unwrap_or(rail_math::Quat::IDENTITY);
                let limit = limited.then(|| (min.min(max), max.max(min)));
                self.world.sliders.push(SliderJoint { a: ea.0, anchor_a: ea.1, b: eb.0, anchor_b: eb.1, axis_a: local(ba, x), rel: (qa.conjugate() * qb).normalize(), limit });
            }
        }
    }

    fn add_joint_2d(&mut self, tree: &SceneTree, a: Option<NodeId>, b: Option<NodeId>, pin: Vec3, joint: JointType, min: f32, max: f32) {
        let body = |n: Option<NodeId>| n.and_then(|n| self.rigids_2d.iter().chain(&self.kins_2d).find(|f| f.node == n)).map(|f| f.id);
        let flip = |p: Vec3| Vec2::new(p.x, -p.y);
        let pin = flip(pin);
        let center = |n: Option<NodeId>| n.and_then(|n| tree.global(n)).map(|g| flip(g.transform_point(Vec3::ZERO)));
        // The 2D solver joins body centers: body + body, or body + a world point.
        let (first, second, anchor) = match (body(a), body(b)) {
            (Some(x), Some(y)) => (x, Some(y), Vec2::ZERO),
            (Some(x), None) => (x, None, if b.is_some() { center(b).unwrap_or(pin) } else { pin }),
            (None, Some(y)) => (y, None, if a.is_some() && joint != JointType::Distance { pin } else { center(a).unwrap_or(pin) }),
            (None, None) => return,
        };
        let pa = self.world_2d.get(first).map(|x| x.pos).unwrap_or(pin);
        let pb = match second {
            Some(y) => self.world_2d.get(y).map(|x| x.pos).unwrap_or(anchor),
            None => anchor,
        };
        let len = (pb - pa).length();
        // In 2D, hinges and sliders hold like pins (2D bodies do not turn).
        let (lo, hi) = if joint != JointType::Distance || max <= 0.0 { (len, len) } else { (min.clamp(0.0, max), max) };
        self.world_2d.add_joint(DistanceJoint2D { a: first, b: second, anchor_b: anchor, min: lo, max: hi });
    }

    /// A 2D body from its first enabled shape.
    fn add_flat(&mut self, tree: &SceneTree, id: NodeId, body: &Body, kind: BodyKind) -> Option<Flat> {
        let (shape_node, shape) = flat_shapes_of(tree, id).next()?;
        let (body_pos, _, scale) = world_trs(tree, id);
        let (shape_pos, _, shape_scale) = world_trs(tree, shape_node);
        let sh = shape_2d(&shape, shape_scale)?;
        let offset = Vec2::new(shape_pos.x - body_pos.x, shape_pos.y - body_pos.y);
        let _ = scale;
        let d = BodyDesc { kind, shape: sh, pos: Vec2::new(shape_pos.x, -shape_pos.y), ..desc_2d(body) };
        let bid = self.world_2d.add(&d)?;
        Some(Flat { node: id, id: bid, offset, last: Vec2::new(body_pos.x, body_pos.y) })
    }

    /// A static body: its shapes, and the triangles of its Mesh shapes.
    fn add_static(&mut self, tree: &SceneTree, meshes: &MeshStore, id: NodeId, body: &Body) {
        let (pos, rot, _) = world_trs(tree, id);
        let shapes = body_shapes(tree, meshes, id, pos, rot, true);
        if !shapes.is_empty() {
            let d = RigidDesc { kind: BodyType::Static, pos, rot, shapes, ..rigid_desc(body, id) };
            if let Some(b) = self.world.add(&d) {
                self.static_bodies.push((id, b));
            }
        }
        if shapes_of(tree, id).any(|(_, s)| s == Shape::Mesh) {
            let tris = rail_scene::collide::mesh_triangles(tree, meshes, id);
            if !tris.is_empty() {
                let mesh = std::sync::Arc::new(TriMesh::new(tris));
                if let Some(b) = self.world.add_mesh(mesh.clone(), body.friction.max(0.0), body.bounce.clamp(0.0, 1.0), body.layer, body.mask, id.0.index) {
                    self.static_bodies.push((id, b));
                }
                self.mesh_colliders.push((id, mesh));
                self.meshes_changed = true;
            }
        }
    }

    fn add_body(&mut self, tree: &SceneTree, meshes: &MeshStore, id: NodeId, body: &Body, kind: BodyType) -> Option<Rigid> {
        let (pos, rot, _) = world_trs(tree, id);
        let shapes = body_shapes(tree, meshes, id, pos, rot, false);
        let d = RigidDesc { kind, pos, rot, shapes, ..rigid_desc(body, id) };
        let b = self.world.add(&d)?;
        Some(Rigid { node: id, body: b })
    }

    /// Advance by `dt` seconds of game time in fixed steps and move the
    /// rigid body nodes. Removed nodes lose their props.
    pub fn update(&mut self, dt: f32, tree: &mut SceneTree) {
        let world = &mut self.world;
        for list in [&mut self.rigids, &mut self.kins] {
            list.retain(|r| {
                let alive = tree.get(r.node).is_some();
                if !alive {
                    world.remove(r.body);
                }
                alive
            });
        }
        if self.static_bodies.iter().any(|(n, _)| tree.get(*n).is_none()) {
            self.static_bodies.retain(|(n, b)| {
                let alive = tree.get(*n).is_some();
                if !alive {
                    world.remove(*b);
                }
                alive
            });
            self.statics.retain(|n| tree.get(*n).is_some());
            self.mesh_colliders.retain(|(n, _)| tree.get(*n).is_some());
            self.meshes_changed = true;
        }
        let w2 = &mut self.world_2d;
        for list in [&mut self.rigids_2d, &mut self.kins_2d] {
            list.retain(|r| {
                let alive = tree.get(r.node).is_some();
                if !alive {
                    w2.remove(r.id);
                }
                alive
            });
        }
        // Kinematic bodies go where scripts put them, moving at the speed
        // they moved this frame (so what they push gets that speed).
        let frame = dt.max(STEP);
        for k in &self.kins {
            let (pos, rot, _) = world_trs(tree, k.node);
            let prev = self.world.get(k.body).map(|b| b.pos).unwrap_or(pos);
            self.world.set_kinematic(k.body, pos, rot, (pos - prev) / frame);
        }
        for k in &mut self.kins_2d {
            let (pos, _, _) = world_trs(tree, k.node);
            let now = Vec2::new(pos.x, pos.y);
            let vel = (now - k.last) * (1.0 / frame);
            k.last = now;
            if let Some(b) = self.world_2d.get_mut(k.id) {
                b.pos = Vec2::new(now.x + k.offset.x, -(now.y + k.offset.y));
                b.prev_pos = b.pos;
                b.vel = Vec2::new(vel.x, -vel.y);
            }
        }
        self.acc = (self.acc + dt.clamp(0.0, 0.25)).min(STEP * 8.0);
        let mut stepped = false;
        while self.acc >= STEP {
            self.acc -= STEP;
            self.step_once();
            stepped = true;
        }
        // Kinematic 2D bodies were moved by their velocity in the steps: put them back.
        for k in &self.kins_2d {
            if let Some(b) = self.world_2d.get_mut(k.id) {
                b.pos = Vec2::new(k.last.x + k.offset.x, -(k.last.y + k.offset.y));
            }
        }
        if stepped {
            self.write_back(tree);
        }
    }

    /// Push a rigid body: `impulse` = mass × velocity change. False when
    /// the node is not a simulated rigid body.
    pub fn apply_impulse(&mut self, node: NodeId, impulse: Vec3) -> bool {
        if let Some(f) = self.rigids_2d.iter().find(|r| r.node == node) {
            let Some(b) = self.world_2d.get_mut(f.id) else { return false };
            b.vel += Vec2::new(impulse.x, -impulse.y) * b.inv_mass;
            return true;
        }
        let Some(r) = self.rigids.iter().find(|r| r.node == node) else { return false };
        if self.world.get(r.body).is_none() {
            return false;
        }
        self.world.apply_impulse(r.body, impulse);
        true
    }

    /// Set a rigid body's velocity (m/s).
    pub fn set_velocity(&mut self, node: NodeId, v: Vec3) -> bool {
        if let Some(f) = self.rigids_2d.iter().find(|r| r.node == node) {
            let Some(b) = self.world_2d.get_mut(f.id) else { return false };
            b.vel = Vec2::new(v.x, -v.y);
            return true;
        }
        let Some(r) = self.rigids.iter().find(|r| r.node == node).copied() else { return false };
        let Some(b) = self.world.get_mut(r.body) else { return false };
        b.vel = v;
        self.world.wake(r.body);
        true
    }

    /// Velocity of a rigid body node.
    pub fn velocity(&self, node: NodeId) -> Option<Vec3> {
        if let Some(f) = self.rigids_2d.iter().find(|r| r.node == node) {
            let v = self.world_2d.get(f.id)?.vel;
            return Some(Vec3::new(v.x, -v.y, 0.0));
        }
        let r = self.rigids.iter().find(|r| r.node == node)?;
        self.world.get(r.body).map(|b| b.vel)
    }

    /// Bodies that entered (true) or left (false) each area since the last
    /// call: (area, body, entered).
    pub fn area_events(&mut self, tree: &SceneTree) -> Vec<(NodeId, NodeId, bool)> {
        let mut now: Vec<(NodeId, NodeId)> = Vec::new();
        for &id in tree.ordered() {
            if tree.get(id).is_some_and(|n| rail_scene::collide::is_area(&n.kind)) {
                now.extend(rail_scene::collide::bodies_in_area_with(tree, id, &self.mesh_colliders).into_iter().map(|b| (id, b)));
            }
        }
        let mut out: Vec<(NodeId, NodeId, bool)> = now.iter().filter(|p| !self.inside.contains(p)).map(|&(a, b)| (a, b, true)).collect();
        out.extend(self.inside.iter().filter(|p| !now.contains(p)).map(|&(a, b)| (a, b, false)));
        self.inside = now;
        out
    }

    /// One fixed step.
    pub fn step_once(&mut self) {
        self.world.step(STEP);
        self.world_2d.step(STEP);
        self.steps += 1;
    }

    fn write_back(&self, tree: &mut SceneTree) {
        for r in &self.rigids {
            let Some(p) = self.world.get(r.body) else { continue };
            let Some(node) = tree.get(r.node) else { continue };
            let mut local = *node.local();
            // Body origin in the world, then into the parent's space.
            let world_pos = p.pos;
            let (ppos_mat, prot) = match node.parent() {
                Some(parent) => (tree.global(parent).unwrap_or(Mat4::IDENTITY), world_trs(tree, parent).1),
                None => (Mat4::IDENTITY, Quat::IDENTITY),
            };
            local.pos = ppos_mat.inverse().transform_point(world_pos);
            local.rot = (prot.conjugate() * p.rot).normalize();
            tree.set_local(r.node, local);
        }
        for f in &self.rigids_2d {
            let Some(b) = self.world_2d.get(f.id) else { continue };
            let Some(node) = tree.get(f.node) else { continue };
            let mut local = *node.local();
            let z = tree.global(f.node).map(|g| g.transform_point(Vec3::ZERO).z).unwrap_or(0.0);
            let world_pos = Vec3::new(b.pos.x - f.offset.x, -b.pos.y - f.offset.y, z);
            let parent = node.parent().and_then(|p| tree.global(p)).unwrap_or(Mat4::IDENTITY);
            local.pos = parent.inverse().transform_point(world_pos);
            tree.set_local(f.node, local);
        }
        tree.update_transforms();
    }
}

/// Enabled 2D CollisionShape children of a body.
fn flat_shapes_of(tree: &SceneTree, body: NodeId) -> impl Iterator<Item = (NodeId, Shape)> + '_ {
    tree.children(body).filter_map(move |c| match tree.get(c)?.kind {
        NodeKind::CollisionShape { shape, flat: true, disabled: false } => Some((c, shape)),
        _ => None,
    })
}

/// A 2D shape in pixels: rectangles stay rectangles (they do not rotate),
/// circles take the larger scale, capsules collide as their rectangle.
fn shape_2d(s: &Shape, scale: Vec3) -> Option<Shape2D> {
    Some(match *s {
        Shape::Box { half } => Shape2D::Box { half: Vec2::new((half.x * scale.x).abs().max(0.5), (half.y * scale.y).abs().max(0.5)) },
        Shape::Sphere { radius } => Shape2D::Circle { r: (radius * scale.x.abs().max(scale.y.abs())).max(0.5) },
        Shape::Capsule { radius, height } => {
            let r = (radius * scale.x).abs().max(0.5);
            Shape2D::Capsule { r, half: ((height * 0.5 * scale.y).abs() - r).max(0.0) }
        }
        Shape::Mesh => return None,
    })
}

fn desc_2d(b: &Body) -> BodyDesc {
    BodyDesc { mass: b.mass.max(0.001), restitution: b.bounce.clamp(0.0, 1.0), friction: b.friction.max(0.0), gravity_scale: b.gravity_scale, layer: b.layer, mask: b.mask, ..BodyDesc::default() }
}

/// Enabled 3D CollisionShape children of a body.
fn shapes_of(tree: &SceneTree, body: NodeId) -> impl Iterator<Item = (NodeId, Shape)> + '_ {
    tree.children(body).filter_map(move |c| match tree.get(c)?.kind {
        NodeKind::CollisionShape { shape, flat: false, disabled: false } => Some((c, shape)),
        _ => None,
    })
}

fn rigid_desc(b: &Body, id: NodeId) -> RigidDesc {
    RigidDesc {
        mass: b.mass.max(0.001),
        friction: b.friction.max(0.0),
        restitution: b.bounce.clamp(0.0, 1.0),
        gravity_scale: b.gravity_scale,
        layer: b.layer,
        mask: b.mask,
        user: id.0.index,
        ..RigidDesc::default()
    }
}

/// A scene shape at world scale `scale` (Mesh shapes: None; see `mesh_triangles`).
pub fn geom_of(shape: &Shape, scale: Vec3) -> Option<Geom> {
    rail_scene::collide::geom_of(shape, scale, false)
}

/// A body's shapes, placed relative to its origin (`pos`, `rot` in the
/// world). Mesh shapes on moving bodies collide as the box around the
/// meshes (triangles are for static bodies); static bodies skip them here.
fn body_shapes(tree: &SceneTree, meshes: &MeshStore, body: NodeId, pos: Vec3, rot: Quat, is_static: bool) -> Vec<BodyShape> {
    let inv = rot.conjugate();
    let mut out = Vec::new();
    let mut place = |geom: Geom, at: Vec3, r: Quat| out.push(BodyShape { geom, pos: inv.rotate(at - pos), rot: (inv * r).normalize() });
    for (c, shape) in shapes_of(tree, body) {
        let (spos, srot, sscale) = world_trs(tree, c);
        match geom_of(&shape, sscale) {
            Some(g) => place(g, spos, srot),
            None if !is_static => {
                if let Some((lo, hi)) = mesh_bounds(tree, meshes, body) {
                    let (bpos, brot, bscale) = world_trs(tree, body);
                    let _ = bpos;
                    let half = abs3(((hi - lo) * 0.5).mul_elem(bscale)).max(Vec3::splat(0.005));
                    place(Geom::Box { half }, pos + brot.rotate(((lo + hi) * 0.5).mul_elem(bscale)), brot);
                }
            }
            None => {}
        }
    }
    out
}

/// Bounds (body space, unscaled) of the meshes of the MeshInstance3D children.
fn mesh_bounds(tree: &SceneTree, meshes: &MeshStore, body: NodeId) -> Option<(Vec3, Vec3)> {
    let mut b: Option<(Vec3, Vec3)> = None;
    for m in tree.children(body) {
        let Some(NodeKind::MeshInstance { mesh, .. }) = tree.get(m).map(|n| n.kind) else { continue };
        let Some(mesh) = meshes.get(mesh) else { continue };
        let local = tree.local(m).unwrap_or_default();
        for v in &mesh.vertices {
            let p = local.pos + local.rot.rotate(v.pos.mul_elem(local.scale));
            b = Some(match b {
                Some((lo, hi)) => (lo.min(p), hi.max(p)),
                None => (p, p),
            });
        }
    }
    b
}

/// World-space triangles of the MeshInstance3D children of a body (the
/// renderer's front faces stay the front).
#[cfg(test)]
mod tests {
    use super::*;
    use rail_scene::{SceneDoc, Transform};

    fn load(src: &str) -> (SceneTree, MeshStore, Vec<NodeId>) {
        let mut meshes = MeshStore::new();
        let mut lib = rail_scene::MeshLibrary::new(std::env::temp_dir());
        let doc = SceneDoc::parse(src, &mut lib.bind(&mut meshes)).unwrap();
        let mut tree = SceneTree::new(64);
        let root = tree.root();
        let ids = doc.instantiate(&mut tree, root).unwrap();
        tree.update_transforms();
        (tree, meshes, ids)
    }

    const SCENE: &str = r#"Scene(name: "fall", nodes: [
        (name: "root", kind: Node3D),
        (name: "floor", kind: StaticBody(), pos: (0, -0.5, 0)),
        (name: "floor_shape", parent: "floor", kind: CollisionShape(shape: Box(half: (10, 0.5, 10)))),
        (name: "crate", kind: RigidBody(mass: 2), pos: (0, 5, 0)),
        (name: "crate_shape", parent: "crate", kind: CollisionShape(shape: Box(half: (0.5, 0.5, 0.5)))),
        (name: "ghost", kind: RigidBody(gravity_scale: 0), pos: (5, 5, 0)),
        (name: "ghost_shape", parent: "ghost", kind: CollisionShape(shape: Sphere(radius: 0.5))),
        (name: "off", kind: RigidBody(), pos: (-5, 5, 0)),
        (name: "off_shape", parent: "off", kind: CollisionShape(shape: Box(half: (0.5, 0.5, 0.5)), disabled: true)),
    ])"#;

    #[test]
    fn rigid_bodies_fall_onto_static_bodies_and_rest() {
        let (mut tree, meshes, ids) = load(SCENE);
        let mut ph = ScenePhysics::build(&tree, &meshes);
        assert_eq!(ph.counts(), (2, 1), "the body with only a disabled shape is not simulated");
        let y = |t: &SceneTree, i: usize| t.local(ids[i]).unwrap().pos.y;
        for _ in 0..30 {
            ph.update(1.0 / 60.0, &mut tree);
        }
        assert!(y(&tree, 3) < 4.5, "falling: {}", y(&tree, 3));
        for _ in 0..240 {
            ph.update(1.0 / 60.0, &mut tree);
        }
        assert!((y(&tree, 3) - 0.5).abs() < 0.06, "rests on the floor: {}", y(&tree, 3));
        assert!((y(&tree, 5) - 5.0).abs() < 1e-3, "gravity scale 0 floats: {}", y(&tree, 5));
        assert_eq!(y(&tree, 7), 5.0);
        assert_eq!(ph.steps, 270);
    }

    /// Mesh shapes use the real triangles; balls roll, capsules lie down.
    const SHAPES: &str = r#"Scene(name: "shapes", resources: {"slab": Cuboid(half: (10, 0.5, 10), color: (0.5, 0.5, 0.5)), "plank": Cuboid(half: (5, 0.2, 2), color: (0.6, 0.4, 0.2))}, nodes: [
        (name: "root", kind: Node3D),
        (name: "ground", kind: StaticBody()),
        (name: "ground_shape", parent: "ground", kind: CollisionShape(shape: Mesh)),
        (name: "ground_mesh", parent: "ground", kind: MeshInstance(mesh: "slab"), pos: (0, -0.5, 0)),
        (name: "ramp", kind: StaticBody(), pos: (0, 2, 0), rot: (0, 0, -0.2164, 0.9763)),
        (name: "ramp_shape", parent: "ramp", kind: CollisionShape(shape: Mesh)),
        (name: "ramp_mesh", parent: "ramp", kind: MeshInstance(mesh: "plank")),
        (name: "ball", kind: RigidBody(), pos: (-3.6, 3.95, 0)),
        (name: "ball_shape", parent: "ball", kind: CollisionShape(shape: Sphere(radius: 0.3))),
        (name: "crate", kind: RigidBody(), pos: (7, 3, 0)),
        (name: "crate_shape", parent: "crate", kind: CollisionShape(shape: Box(half: (0.5, 0.5, 0.5)))),
        (name: "pill", kind: RigidBody(), pos: (-7, 2, 0), rot: (0, 0, 0.5646, 0.8253)),
        (name: "pill_shape", parent: "pill", kind: CollisionShape(shape: Capsule(radius: 0.3, height: 1.6))),
        (name: "ghost", kind: RigidBody(layer: 2, mask: 2), pos: (7, 3, 4)),
        (name: "ghost_shape", parent: "ghost", kind: CollisionShape(shape: Sphere(radius: 0.4))),
    ])"#;

    #[test]
    fn real_shapes_meshes_and_layers() {
        let (mut tree, meshes, ids) = load(SHAPES);
        let mut ph = ScenePhysics::build(&tree, &meshes);
        assert_eq!(ph.counts(), (4, 2));
        let start = tree.local(ids[7]).unwrap().pos;
        for _ in 0..60 {
            ph.update(1.0 / 60.0, &mut tree);
        }
        let ball = tree.local(ids[7]).unwrap().pos;
        assert!(ball.x > start.x + 1.0 && ball.y < start.y - 0.3, "the ball rolls down the ramp's triangles: {ball:?}");
        let spin = ph.world.bodies().find(|(_, b)| b.user == ids[7].0.index).unwrap().1.ang_vel;
        assert!(spin.z < -1.0, "rolling, not sliding: {spin:?}");
        for _ in 0..240 {
            ph.update(1.0 / 60.0, &mut tree);
        }
        let y = |i: usize| tree.local(ids[i]).unwrap().pos.y;
        assert!((y(9) - 0.5).abs() < 0.05, "the crate rests on the ground mesh: {}", y(9));
        assert!((y(11) - 0.3).abs() < 0.05, "the capsule lies down: {}", y(11));
        assert!(y(13) < -2.0, "layer 2 / mask 2 falls through layer 1: {}", y(13));
    }

    #[test]
    fn impulses_velocity_and_area_events() {
        let src = r#"Scene(name: "a", nodes: [
            (name: "root", kind: Node3D),
            (name: "ball", kind: RigidBody(mass: 2, gravity_scale: 0)),
            (name: "ball_shape", parent: "ball", kind: CollisionShape(shape: Sphere(radius: 0.5))),
            (name: "goal", kind: Area(half: (1, 1, 1)), pos: (3, 0, 0)),
        ])"#;
        let (mut tree, meshes, ids) = load(src);
        let mut ph = ScenePhysics::build(&tree, &meshes);
        assert!(ph.area_events(&tree).is_empty());
        assert!(ph.apply_impulse(ids[1], Vec3::new(4.0, 0.0, 0.0)));
        assert!(!ph.apply_impulse(ids[3], Vec3::X), "areas are not rigid bodies");
        assert!((ph.velocity(ids[1]).unwrap().x - 2.0).abs() < 1e-5, "4 N·s on 2 kg = 2 m/s");
        let mut events = Vec::new();
        for _ in 0..240 {
            ph.update(STEP, &mut tree);
            events.extend(ph.area_events(&tree));
        }
        assert_eq!(events.first(), Some(&(ids[3], ids[1], true)), "{events:?}");
        assert_eq!(events.last(), Some(&(ids[3], ids[1], false)), "{events:?}");
        assert!(ph.set_velocity(ids[1], Vec3::ZERO));
        assert_eq!(ph.velocity(ids[1]), Some(Vec3::ZERO));
    }

    #[test]
    fn kinematic_bodies_push_rigid_bodies() {
        let src = r#"Scene(name: "k", nodes: [
            (name: "root", kind: Node3D),
            (name: "floor", kind: StaticBody(), pos: (0, -0.5, 0)),
            (name: "floor_shape", parent: "floor", kind: CollisionShape(shape: Box(half: (20, 0.5, 20)))),
            (name: "pusher", kind: KinematicBody(), pos: (0, 0.5, 0)),
            (name: "pusher_shape", parent: "pusher", kind: CollisionShape(shape: Box(half: (0.5, 0.5, 0.5)))),
            (name: "crate", kind: RigidBody(), pos: (1.2, 0.5, 0)),
            (name: "crate_shape", parent: "crate", kind: CollisionShape(shape: Box(half: (0.5, 0.5, 0.5)))),
        ])"#;
        let (mut tree, meshes, ids) = load(src);
        let mut ph = ScenePhysics::build(&tree, &meshes);
        for i in 1..=90 {
            let mut t = tree.local(ids[3]).unwrap();
            t.pos.x = i as f32 * 0.03;
            tree.set_local(ids[3], t);
            tree.update_transforms();
            ph.update(STEP, &mut tree);
        }
        assert_eq!(tree.local(ids[3]).unwrap().pos.x, 2.7, "the kinematic body stays where the script put it");
        assert!(tree.local(ids[5]).unwrap().pos.x > 3.5, "the crate was pushed ahead: {:?}", tree.local(ids[5]).unwrap().pos);
    }

    #[test]
    fn bodies_2d_fall_in_pixels_with_y_down() {
        let src = r#"Scene(name: "flat", nodes: [
            (name: "root", kind: Node2D),
            (name: "ground", kind: StaticBody2D(), pos: (640, 700, 0)),
            (name: "ground_shape", parent: "ground", kind: CollisionShape2D(shape: Box(half: (640, 20, 0)))),
            (name: "box", kind: RigidBody2D(), pos: (640, 100, 0)),
            (name: "box_shape", parent: "box", kind: CollisionShape2D(shape: Box(half: (16, 16, 0)))),
            (name: "ball", kind: RigidBody2D(gravity_scale: 0), pos: (100, 100, 0)),
            (name: "ball_shape", parent: "ball", kind: CollisionShape2D(shape: Sphere(radius: 10))),
        ])"#;
        let (mut tree, meshes, ids) = load(src);
        let mut ph = ScenePhysics::build(&tree, &meshes);
        assert_eq!(ph.counts_2d(), (2, 1, 0));
        assert_eq!(ph.counts(), (0, 0), "no 3D bodies");
        for _ in 0..30 {
            ph.update(STEP, &mut tree);
        }
        assert!(tree.local(ids[3]).unwrap().pos.y > 150.0, "falls down the screen (y grows): {:?}", tree.local(ids[3]).unwrap().pos);
        assert!(ph.apply_impulse(ids[5], Vec3::new(100.0, 0.0, 0.0)));
        for _ in 0..240 {
            ph.update(STEP, &mut tree);
        }
        let y = tree.local(ids[3]).unwrap().pos.y;
        assert!((y - 664.0).abs() < 3.0, "rests on the ground (top 680, half 16): {y}");
        let ball = tree.local(ids[5]).unwrap().pos;
        assert!(ball.x > 300.0 && (ball.y - 100.0).abs() < 1e-3, "pushed right, floats: {ball:?}");
    }

    #[test]
    fn joints_hold_bodies() {
        let src = r#"Scene(name: "j", nodes: [
            (name: "root", kind: Node3D),
            (name: "lamp", kind: RigidBody(), pos: (0, 3, 0)),
            (name: "lamp_shape", parent: "lamp", kind: CollisionShape(shape: Sphere(radius: 0.25))),
            (name: "rope", parent: "lamp", kind: Joint(joint: Distance), pos: (0, 2, 0)),
            (name: "swing", kind: RigidBody(), pos: (3, 5, 0)),
            (name: "swing_shape", parent: "swing", kind: CollisionShape(shape: Box(half: (0.25, 0.25, 0.25)))),
            (name: "pin", parent: "swing", kind: Joint(joint: Pin), pos: (-1, 0, 0)),
            (name: "bob", kind: RigidBody2D(), pos: (300, 300, 0)),
            (name: "bob_shape", parent: "bob", kind: CollisionShape2D(shape: Sphere(radius: 8))),
            (name: "string", parent: "bob", kind: Joint2D(joint: Distance), pos: (0, -100, 0)),
        ])"#;
        let (mut tree, meshes, ids) = load(src);
        let mut ph = ScenePhysics::build(&tree, &meshes);
        assert_eq!(ph.world.joints.len(), 2);
        for _ in 0..120 {
            ph.update(STEP, &mut tree);
        }
        let g = |i: usize| tree.global(ids[i]).unwrap().transform_point(Vec3::ZERO);
        // The lamp hangs 2 m under the rope's anchor (0, 5, 0).
        assert!(((g(1) - Vec3::new(0.0, 5.0, 0.0)).length() - 2.0).abs() < 0.05, "{:?}", g(1));
        // The swing turns around its pin at (2, 5, 0): it stays 1 m from it, and swung down.
        assert!(((g(4) - Vec3::new(2.0, 5.0, 0.0)).length() - 1.0).abs() < 0.05, "{:?}", g(4));
        assert!(g(4).y < 4.8, "{:?}", g(4));
        // 2D: the bob hangs 100 px below the anchor (300, 200).
        let bob = g(7);
        assert!(((Vec2::new(bob.x, bob.y) - Vec2::new(300.0, 200.0)).length() - 100.0).abs() < 2.0, "{bob:?}");
    }

    #[test]
    fn same_input_same_result_and_removed_nodes_leave() {
        let run = |frames: &[f32]| {
            let (mut tree, meshes, ids) = load(SCENE);
            let mut ph = ScenePhysics::build(&tree, &meshes);
            for &dt in frames {
                ph.update(dt, &mut tree);
            }
            tree.local(ids[3]).unwrap().pos
        };
        // Frame times differ, game time is the same: fixed steps give the same result.
        let a = run(&[1.0 / 60.0; 120]);
        let b = run(&[1.0 / 30.0; 60]);
        assert_eq!(a, b);

        let (mut tree, meshes, ids) = load(SCENE);
        let mut ph = ScenePhysics::build(&tree, &meshes);
        tree.remove(ids[3]);
        ph.update(STEP, &mut tree);
        assert_eq!(ph.counts().0, 1);
        // A body under a moved parent keeps its place in the world.
        let parent = tree.add(tree.root(), "holder", NodeKind::Node3D, Transform::from_pos(Vec3::new(0.0, 10.0, 0.0))).unwrap();
        let b = tree.add(parent, "b", NodeKind::RigidBody { body: Body::DEFAULT }, Transform::IDENTITY).unwrap();
        tree.add(b, "s", NodeKind::CollisionShape { shape: Shape::Box { half: Vec3::splat(0.5) }, flat: false, disabled: false }, Transform::IDENTITY).unwrap();
        tree.update_transforms();
        ph.add_missing(&tree, &meshes);
        ph.update(STEP, &mut tree);
        let g = tree.global(b).unwrap().transform_point(Vec3::ZERO);
        assert!(g.y < 10.0 && g.y > 9.9, "{g:?}");
        assert!(tree.local(b).unwrap().pos.y < 0.0);
    }
}
