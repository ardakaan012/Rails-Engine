//! Rigid bodies for scenes: real shapes (spheres, capsules, turning boxes,
//! several per body), static triangle meshes, contacts with friction and
//! bounce solved with sequential impulses, so balls roll, boxes tip over
//! edges and stack, capsules lie down. Fixed step, deterministic (bodies
//! in a fixed order), and once warm no allocation per step.
//!
//! The older `PhysicsWorld` (boxes only, made for the first sample game)
//! is unchanged.

use crate::geom::{contact, ray_placed, Contact, Geom, Manifold, Placed};
use crate::shapes::Aabb;
use crate::trimesh::TriMesh;
use rail_math::{Quat, Vec3};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyType {
    Static,
    Dynamic,
    /// Moved by the game (`set_kinematic`); pushes dynamic bodies like an
    /// infinitely heavy one.
    Kinematic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BodyId {
    pub index: u32,
    pub gen: u32,
}

/// A shape of a body, placed relative to the body's origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyShape {
    pub geom: Geom,
    pub pos: Vec3,
    pub rot: Quat,
}

#[derive(Clone, Debug)]
pub struct BodyDesc {
    pub kind: BodyType,
    pub pos: Vec3,
    pub rot: Quat,
    pub vel: Vec3,
    pub ang_vel: Vec3,
    pub mass: f32,
    pub friction: f32,
    /// Bounce, 0..1.
    pub restitution: f32,
    pub gravity_scale: f32,
    /// What it is (bits) and what it collides with (bits). Two bodies touch
    /// when either one's mask has the other's layer (as in Godot).
    pub layer: u32,
    pub mask: u32,
    pub shapes: Vec<BodyShape>,
    /// Left to the game (e.g. a scene node index).
    pub user: u32,
}

impl Default for BodyDesc {
    fn default() -> Self {
        BodyDesc {
            kind: BodyType::Dynamic,
            pos: Vec3::ZERO,
            rot: Quat::IDENTITY,
            vel: Vec3::ZERO,
            ang_vel: Vec3::ZERO,
            mass: 1.0,
            friction: 0.6,
            restitution: 0.0,
            gravity_scale: 1.0,
            layer: 1,
            mask: 1,
            shapes: Vec::new(),
            user: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Body {
    pub kind: BodyType,
    pub pos: Vec3,
    pub rot: Quat,
    pub vel: Vec3,
    pub ang_vel: Vec3,
    inv_mass: f32,
    /// Inverse inertia, in the body's own axes.
    inv_inertia: Vec3,
    pub friction: f32,
    pub restitution: f32,
    pub gravity_scale: f32,
    pub layer: u32,
    pub mask: u32,
    pub user: u32,
    shapes: Vec<BodyShape>,
    /// The shapes where they are now (updated each step).
    placed: Vec<Placed>,
    /// A static triangle mesh (index into the world's meshes).
    mesh: Option<u32>,
    pub aabb: Aabb,
    pub sleeping: bool,
    sleep_time: f32,
    alive: bool,
    gen: u32,
}

impl Body {
    pub fn inv_mass(&self) -> f32 {
        self.inv_mass
    }
    pub fn shapes(&self) -> &[Placed] {
        &self.placed
    }
    fn moves(&self) -> bool {
        self.kind == BodyType::Dynamic && !self.sleeping
    }
    /// Can wake what it touches: an awake dynamic body, or a moving kinematic one.
    fn active(&self) -> bool {
        self.moves() || self.kind == BodyType::Kinematic && (self.vel.length_sq() > 1e-8 || self.ang_vel.length_sq() > 1e-8)
    }
    /// World inverse inertia times `v`.
    fn inv_i(&self, v: Vec3) -> Vec3 {
        if self.kind != BodyType::Dynamic {
            return Vec3::ZERO;
        }
        let local = self.rot.conjugate().rotate(v).mul_elem(self.inv_inertia);
        self.rot.rotate(local)
    }
    fn velocity_at(&self, r: Vec3) -> Vec3 {
        self.vel + self.ang_vel.cross(r)
    }
    fn place(&mut self) {
        self.placed.clear();
        let mut bounds: Option<Aabb> = None;
        for s in &self.shapes {
            let p = Placed::new(s.geom, self.pos + self.rot.rotate(s.pos), (self.rot * s.rot).normalize());
            let b = p.aabb();
            bounds = Some(match bounds {
                Some(a) => Aabb { min: a.min.min(b.min), max: a.max.max(b.max) },
                None => b,
            });
            self.placed.push(p);
        }
        if let Some(b) = bounds {
            self.aabb = b;
        }
    }
}

/// A rope / rod between two bodies (or a body and a point in the world):
/// keeps the anchors `min..max` apart.
#[derive(Clone, Copy, Debug)]
pub struct DistanceJoint {
    pub a: Option<BodyId>,
    /// On `a` (body space), or a world point when `a` is None.
    pub anchor_a: Vec3,
    pub b: Option<BodyId>,
    pub anchor_b: Vec3,
    pub min: f32,
    pub max: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct RayHit {
    pub body: BodyId,
    pub user: u32,
    pub t: f32,
    pub point: Vec3,
    pub normal: Vec3,
}

/// A contact being solved (B = `NONE` for nothing that moves).
#[derive(Clone, Copy, Debug, Default)]
struct Solve {
    a: u32,
    b: u32,
    ra: Vec3,
    rb: Vec3,
    n: Vec3,
    t1: Vec3,
    t2: Vec3,
    mass_n: f32,
    mass_t1: f32,
    mass_t2: f32,
    bias: f32,
    bounce: f32,
    friction: f32,
    jn: f32,
    jt1: f32,
    jt2: f32,
}

const NONE: u32 = u32::MAX;
/// Allowed overlap (m) before contacts push apart (keeps resting steady).
const SLOP: f32 = 0.005;
/// How much of the overlap is undone per second (fraction per step × 60).
const BAUMGARTE: f32 = 0.2;
const ITERATIONS: usize = 10;
/// Approach speed (m/s) under which nothing bounces.
const BOUNCE_SPEED: f32 = 1.0;
const SLEEP_SPEED: f32 = 0.06;
const SLEEP_SPIN: f32 = 0.1;
const SLEEP_TIME: f32 = 0.5;

pub struct RigidWorld {
    pub gravity: Vec3,
    bodies: Vec<Body>,
    free: Vec<u32>,
    meshes: Vec<Arc<TriMesh>>,
    pub joints: Vec<DistanceJoint>,
    // Per-step scratch, kept between steps.
    order: Vec<u32>,
    solves: Vec<Solve>,
    manifold: Manifold,
    /// Contacts found in the last step: (a, b, deepest contact; b may be a mesh body).
    pub touching: Vec<(BodyId, BodyId, Contact)>,
}

impl Default for RigidWorld {
    fn default() -> Self {
        Self::new()
    }
}

fn layers_meet(a: &Body, b: &Body) -> bool {
    a.mask & b.layer != 0 || b.mask & a.layer != 0
}

impl RigidWorld {
    pub fn new() -> RigidWorld {
        RigidWorld {
            gravity: Vec3::new(0.0, -9.8, 0.0),
            bodies: Vec::new(),
            free: Vec::new(),
            meshes: Vec::new(),
            joints: Vec::new(),
            order: Vec::new(),
            solves: Vec::new(),
            manifold: Manifold::default(),
            touching: Vec::new(),
        }
    }

    fn insert(&mut self, b: Body) -> BodyId {
        match self.free.pop() {
            Some(i) => {
                let gen = self.bodies[i as usize].gen + 1;
                self.bodies[i as usize] = Body { gen, ..b };
                BodyId { index: i, gen }
            }
            None => {
                self.bodies.push(b);
                BodyId { index: self.bodies.len() as u32 - 1, gen: 0 }
            }
        }
    }

    /// Add a body. Dynamic bodies need a shape (else they are not added).
    pub fn add(&mut self, d: &BodyDesc) -> Option<BodyId> {
        if d.shapes.is_empty() {
            return None;
        }
        let (inv_mass, inv_inertia) = if d.kind == BodyType::Dynamic {
            let mass = d.mass.max(1e-3);
            // Mass split by volume; inertia about the body's origin.
            let total: f32 = d.shapes.iter().map(|s| s.geom.volume().max(1e-9)).sum();
            let mut inertia = Vec3::ZERO;
            for s in &d.shapes {
                let m = mass * s.geom.volume().max(1e-9) / total;
                let own = s.geom.inertia(m);
                // Turned shapes: their inertia in the body's axes (diagonal kept).
                let ax = s.rot.axes();
                let mut i = Vec3::ZERO;
                for k in 0..3 {
                    let a = ax[k];
                    i += Vec3::new(a.x * a.x, a.y * a.y, a.z * a.z) * own.get(k);
                }
                let o = s.pos;
                inertia += i + Vec3::new(o.y * o.y + o.z * o.z, o.x * o.x + o.z * o.z, o.x * o.x + o.y * o.y) * m;
            }
            let inv = |x: f32| if x > 1e-9 { 1.0 / x } else { 0.0 };
            (1.0 / mass, Vec3::new(inv(inertia.x), inv(inertia.y), inv(inertia.z)))
        } else {
            (0.0, Vec3::ZERO)
        };
        let mut b = Body {
            kind: d.kind,
            pos: d.pos,
            rot: d.rot.normalize(),
            vel: if d.kind == BodyType::Static { Vec3::ZERO } else { d.vel },
            ang_vel: if d.kind == BodyType::Static { Vec3::ZERO } else { d.ang_vel },
            inv_mass,
            inv_inertia,
            friction: d.friction.max(0.0),
            restitution: d.restitution.clamp(0.0, 1.0),
            gravity_scale: d.gravity_scale,
            layer: d.layer,
            mask: d.mask,
            user: d.user,
            shapes: d.shapes.clone(),
            placed: Vec::with_capacity(d.shapes.len()),
            mesh: None,
            aabb: Aabb { min: d.pos, max: d.pos },
            sleeping: false,
            sleep_time: 0.0,
            alive: true,
            gen: 0,
        };
        b.place();
        Some(self.insert(b))
    }

    /// A static triangle mesh (world-space triangles; shared, e.g. with
    /// scene queries).
    pub fn add_mesh(&mut self, mesh: Arc<TriMesh>, friction: f32, restitution: f32, layer: u32, mask: u32, user: u32) -> Option<BodyId> {
        let aabb = mesh.bounds()?;
        self.meshes.push(mesh);
        let b = Body {
            kind: BodyType::Static,
            pos: Vec3::ZERO,
            rot: Quat::IDENTITY,
            vel: Vec3::ZERO,
            ang_vel: Vec3::ZERO,
            inv_mass: 0.0,
            inv_inertia: Vec3::ZERO,
            friction,
            restitution,
            gravity_scale: 0.0,
            layer,
            mask,
            user,
            shapes: Vec::new(),
            placed: Vec::new(),
            mesh: Some(self.meshes.len() as u32 - 1),
            aabb,
            sleeping: false,
            sleep_time: 0.0,
            alive: true,
            gen: 0,
        };
        Some(self.insert(b))
    }

    pub fn remove(&mut self, id: BodyId) {
        if self.get(id).is_some() {
            let b = &mut self.bodies[id.index as usize];
            b.alive = false;
            b.placed.clear();
            self.free.push(id.index);
            self.joints.retain(|j| j.a != Some(id) && j.b != Some(id));
        }
    }

    pub fn get(&self, id: BodyId) -> Option<&Body> {
        self.bodies.get(id.index as usize).filter(|b| b.alive && b.gen == id.gen)
    }

    pub fn get_mut(&mut self, id: BodyId) -> Option<&mut Body> {
        self.bodies.get_mut(id.index as usize).filter(|b| b.alive && b.gen == id.gen)
    }

    fn id_of(&self, index: u32) -> BodyId {
        BodyId { index, gen: self.bodies[index as usize].gen }
    }

    pub fn mesh_of(&self, id: BodyId) -> Option<&TriMesh> {
        self.get(id).and_then(|b| b.mesh).map(|m| &*self.meshes[m as usize])
    }

    /// Every live body.
    pub fn bodies(&self) -> impl Iterator<Item = (BodyId, &Body)> {
        self.bodies.iter().enumerate().filter(|(_, b)| b.alive).map(|(i, b)| (BodyId { index: i as u32, gen: b.gen }, b))
    }

    pub fn wake(&mut self, id: BodyId) {
        if let Some(b) = self.get_mut(id) {
            b.sleeping = false;
            b.sleep_time = 0.0;
        }
    }

    /// Push: `impulse` (mass × velocity change) at the center.
    pub fn apply_impulse(&mut self, id: BodyId, impulse: Vec3) {
        if let Some(b) = self.get_mut(id) {
            b.vel += impulse * b.inv_mass;
            b.sleeping = false;
            b.sleep_time = 0.0;
        }
    }

    /// Move a kinematic body; `vel` is how fast it is moving (it pushes with that).
    pub fn set_kinematic(&mut self, id: BodyId, pos: Vec3, rot: Quat, vel: Vec3) {
        if let Some(b) = self.get_mut(id) {
            b.pos = pos;
            b.rot = rot.normalize();
            b.vel = vel;
            b.place();
        }
    }

    /// One fixed step of `dt` seconds.
    pub fn step(&mut self, dt: f32) {
        if dt <= 0.0 {
            return;
        }
        let g = self.gravity;
        for b in self.bodies.iter_mut().filter(|b| b.alive && b.moves()) {
            b.vel += g * (b.gravity_scale * dt);
            // A little air drag keeps things from spinning forever.
            b.ang_vel *= (1.0 - 0.05 * dt).max(0.0);
        }
        self.collide(dt);
        for _ in 0..ITERATIONS {
            for k in 0..self.solves.len() {
                self.solve_one(k);
            }
        }
        for b in self.bodies.iter_mut().filter(|b| b.alive && b.moves()) {
            b.pos += b.vel * dt;
            b.rot = b.rot.integrate(b.ang_vel, dt).normalize();
            b.place();
        }
        self.solve_joints();
        self.sleep(dt);
    }

    /// Find contacts (broadphase: sorted along x) and set them up.
    fn collide(&mut self, dt: f32) {
        self.solves.clear();
        self.touching.clear();
        self.order.clear();
        self.order.extend((0..self.bodies.len() as u32).filter(|&i| self.bodies[i as usize].alive));
        let bodies = &self.bodies;
        self.order.sort_unstable_by(|&a, &b| bodies[a as usize].aabb.min.x.total_cmp(&bodies[b as usize].aabb.min.x).then(a.cmp(&b)));
        for oi in 0..self.order.len() {
            let i = self.order[oi];
            for oj in oi + 1..self.order.len() {
                let j = self.order[oj];
                let (bi, bj) = (&self.bodies[i as usize], &self.bodies[j as usize]);
                if bj.aabb.min.x > bi.aabb.max.x {
                    break;
                }
                if !(bi.active() || bj.active()) || !bi.aabb.overlaps(&bj.aabb) || !layers_meet(bi, bj) {
                    continue;
                }
                // Dynamic first (A); the other may be anything.
                let (a, b) = if bi.kind == BodyType::Dynamic { (i, j) } else { (j, i) };
                if self.bodies[a as usize].kind != BodyType::Dynamic {
                    continue;
                }
                self.pair(a, b, dt);
            }
        }
    }

    fn pair(&mut self, a: u32, b: u32, dt: f32) {
        let mut m = self.manifold;
        let (ba, bb) = (&self.bodies[a as usize], &self.bodies[b as usize]);
        let mut found: [Contact; 16] = [Contact::default(); 16];
        let mut nf = 0;
        if let Some(mesh) = bb.mesh {
            for sa in &ba.placed {
                if self.meshes[mesh as usize].contacts(sa, &mut m) {
                    for c in m.contacts() {
                        if nf < found.len() {
                            found[nf] = *c;
                            nf += 1;
                        }
                    }
                }
            }
        } else {
            for sa in &ba.placed {
                for sb in &bb.placed {
                    if sa.aabb().overlaps(&sb.aabb()) && contact(sa, sb, &mut m) {
                        for c in m.contacts() {
                            if nf < found.len() {
                                found[nf] = *c;
                                nf += 1;
                            }
                        }
                    }
                }
            }
        }
        self.manifold = m;
        if nf == 0 {
            return;
        }
        // A sleeping body woken by one that moves into it.
        let b_moves = bb.kind == BodyType::Kinematic && bb.vel.length_sq() > 1e-6 || bb.kind == BodyType::Dynamic && !bb.sleeping;
        let (wake_a, b_dyn_sleeping) = (ba.sleeping && b_moves, bb.kind == BodyType::Dynamic && bb.sleeping);
        if wake_a {
            self.bodies[a as usize].sleeping = false;
            self.bodies[a as usize].sleep_time = 0.0;
        }
        if b_dyn_sleeping && !self.bodies[a as usize].sleeping {
            self.bodies[b as usize].sleeping = false;
            self.bodies[b as usize].sleep_time = 0.0;
        }
        let deepest = found[..nf].iter().copied().max_by(|x, y| x.depth.total_cmp(&y.depth)).unwrap_or_default();
        let (ida, idb) = (self.id_of(a), self.id_of(b));
        self.touching.push((ida, idb, deepest));
        let (ba, bb) = (&self.bodies[a as usize], &self.bodies[b as usize]);
        let bdyn = bb.kind == BodyType::Dynamic;
        let friction = (ba.friction * bb.friction).sqrt();
        let restitution = ba.restitution.max(bb.restitution);
        for c in &found[..nf] {
            let n = c.normal;
            let ra = c.point - ba.pos;
            let rb = c.point - bb.pos;
            let t1 = {
                let rel = ba.velocity_at(ra) - bb.velocity_at(rb);
                let t = rel - n * rel.dot(n);
                if t.length_sq() > 1e-8 {
                    t.normalize_or_zero()
                } else if n.x.abs() < 0.6 {
                    n.cross(Vec3::X).normalize_or_zero()
                } else {
                    n.cross(Vec3::Y).normalize_or_zero()
                }
            };
            let t2 = n.cross(t1);
            let k = |dir: Vec3| {
                let mut k = ba.inv_mass + ba.inv_i(ra.cross(dir)).cross(ra).dot(dir);
                if bdyn {
                    k += bb.inv_mass + bb.inv_i(rb.cross(dir)).cross(rb).dot(dir);
                }
                if k > 1e-9 { 1.0 / k } else { 0.0 }
            };
            let vn = (ba.velocity_at(ra) - bb.velocity_at(rb)).dot(n);
            let bounce = if vn < -BOUNCE_SPEED { -restitution * vn } else { 0.0 };
            let bias = (BAUMGARTE / dt * (c.depth - SLOP).max(0.0)).min(4.0);
            self.solves.push(Solve {
                a,
                b: if bdyn || bb.kind == BodyType::Kinematic { b } else { NONE },
                ra,
                rb,
                n,
                t1,
                t2,
                mass_n: k(n),
                mass_t1: k(t1),
                mass_t2: k(t2),
                bias,
                bounce,
                friction,
                jn: 0.0,
                jt1: 0.0,
                jt2: 0.0,
            });
        }
    }

    fn apply(&mut self, s: &Solve, j: Vec3) {
        let a = &mut self.bodies[s.a as usize];
        a.vel += j * a.inv_mass;
        let dw = a.inv_i(s.ra.cross(j));
        a.ang_vel += dw;
        if s.b != NONE {
            let b = &mut self.bodies[s.b as usize];
            if b.kind == BodyType::Dynamic {
                b.vel -= j * b.inv_mass;
                let dw = b.inv_i(s.rb.cross(j));
                b.ang_vel -= dw;
            }
        }
    }

    fn rel_vel(&self, s: &Solve) -> Vec3 {
        let va = self.bodies[s.a as usize].velocity_at(s.ra);
        let vb = if s.b != NONE { self.bodies[s.b as usize].velocity_at(s.rb) } else { Vec3::ZERO };
        va - vb
    }

    fn solve_one(&mut self, k: usize) {
        let mut s = self.solves[k];
        // Along the normal: push apart (never pull), bounce, undo overlap.
        let vn = self.rel_vel(&s).dot(s.n);
        let dj = s.mass_n * (s.bias.max(s.bounce) - vn);
        let jn = (s.jn + dj).max(0.0);
        let dj = jn - s.jn;
        s.jn = jn;
        self.apply(&s, s.n * dj);
        // Friction, up to friction × the normal push.
        let limit = s.friction * s.jn;
        for (dir, mass, acc) in [(s.t1, s.mass_t1, 0), (s.t2, s.mass_t2, 1)] {
            let vt = self.rel_vel(&s).dot(dir);
            let old = if acc == 0 { s.jt1 } else { s.jt2 };
            let new = (old - mass * vt).clamp(-limit, limit);
            if acc == 0 {
                s.jt1 = new;
            } else {
                s.jt2 = new;
            }
            self.apply(&s, dir * (new - old));
        }
        self.solves[k] = s;
    }

    fn anchor(&self, body: Option<BodyId>, local: Vec3) -> (Vec3, f32, Option<u32>) {
        match body.and_then(|id| self.get(id).map(|b| (id, b))) {
            Some((id, b)) => (b.pos + b.rot.rotate(local), b.inv_mass, (b.kind == BodyType::Dynamic).then_some(id.index)),
            None => (local, 0.0, None),
        }
    }

    fn solve_joints(&mut self) {
        for k in 0..self.joints.len() {
            let j = self.joints[k];
            let (pa, wa, ia) = self.anchor(j.a, j.anchor_a);
            let (pb, wb, ib) = self.anchor(j.b, j.anchor_b);
            let d = pb - pa;
            let len = d.length();
            let w = wa + wb;
            if len < 1e-6 || w <= 0.0 {
                continue;
            }
            let target = len.clamp(j.min, j.max.max(j.min));
            let c = len - target;
            if c.abs() < 1e-5 {
                continue;
            }
            let n = d * (1.0 / len);
            // Move both ends together (by their lightness), then remove the
            // speed that pulls the joint apart.
            for (i, side, wi) in [(ia, 1.0f32, wa), (ib, -1.0, wb)] {
                if let Some(i) = i {
                    let b = &mut self.bodies[i as usize];
                    b.pos += n * (c * side * wi / w);
                    b.sleeping = false;
                    b.sleep_time = 0.0;
                    b.place();
                }
            }
            // Relative speed along the joint, when it stretches (or squeezes) past its limit.
            let va = ia.map_or(Vec3::ZERO, |i| self.bodies[i as usize].vel);
            let vb = ib.map_or(Vec3::ZERO, |i| self.bodies[i as usize].vel);
            let rel = (vb - va).dot(n);
            if rel * c > 0.0 {
                if let Some(i) = ia {
                    self.bodies[i as usize].vel += n * (rel * wa / w);
                }
                if let Some(i) = ib {
                    self.bodies[i as usize].vel -= n * (rel * wb / w);
                }
            }
        }
    }

    fn sleep(&mut self, dt: f32) {
        for b in self.bodies.iter_mut().filter(|b| b.alive && b.kind == BodyType::Dynamic && !b.sleeping) {
            if b.vel.length() < SLEEP_SPEED && b.ang_vel.length() < SLEEP_SPIN {
                b.sleep_time += dt;
                if b.sleep_time > SLEEP_TIME {
                    b.sleeping = true;
                    b.vel = Vec3::ZERO;
                    b.ang_vel = Vec3::ZERO;
                }
            } else {
                b.sleep_time = 0.0;
            }
        }
    }

    // ------------------------------------------------------------ queries

    /// First body hit by the ray `o + d·t` (`d` unit) within `max_t`, on
    /// layers in `mask`, skipping `skip`.
    pub fn raycast(&self, o: Vec3, d: Vec3, max_t: f32, mask: u32, skip: Option<BodyId>) -> Option<RayHit> {
        let mut best: Option<RayHit> = None;
        for (id, b) in self.bodies() {
            if Some(id) == skip || b.layer & mask == 0 {
                continue;
            }
            let reach = best.map_or(max_t, |h| h.t);
            let hit = match b.mesh {
                Some(m) => self.meshes[m as usize].raycast(o, d, reach),
                None => b.placed.iter().filter_map(|s| ray_placed(o, d, reach, s)).min_by(|x, y| x.0.total_cmp(&y.0)),
            };
            if let Some((t, n)) = hit {
                if t < reach {
                    best = Some(RayHit { body: id, user: b.user, t, point: o + d * t, normal: n });
                }
            }
        }
        best
    }

    /// Bodies whose shapes overlap `s` (layers in `mask`), skipping `skip`.
    pub fn overlapping(&self, s: &Placed, mask: u32, skip: Option<BodyId>, mut f: impl FnMut(BodyId, &Body)) {
        let bounds = s.aabb();
        let mut m = Manifold::default();
        for (id, b) in self.bodies() {
            if Some(id) == skip || b.layer & mask == 0 || !b.aabb.overlaps(&bounds) {
                continue;
            }
            let hit = match b.mesh {
                Some(k) => self.meshes[k as usize].contacts(s, &mut m),
                None => b.placed.iter().any(|o| contact(s, o, &mut m)),
            };
            if hit {
                f(id, b);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_4;

    const DT: f32 = 1.0 / 60.0;

    fn floor(w: &mut RigidWorld) -> BodyId {
        w.add(&BodyDesc { kind: BodyType::Static, pos: Vec3::new(0.0, -0.5, 0.0), shapes: vec![BodyShape { geom: Geom::Box { half: Vec3::new(20.0, 0.5, 20.0) }, pos: Vec3::ZERO, rot: Quat::IDENTITY }], ..BodyDesc::default() }).unwrap()
    }
    fn body(w: &mut RigidWorld, geom: Geom, pos: Vec3, rot: Quat) -> BodyId {
        w.add(&BodyDesc { pos, rot, shapes: vec![BodyShape { geom, pos: Vec3::ZERO, rot: Quat::IDENTITY }], ..BodyDesc::default() }).unwrap()
    }
    fn run(w: &mut RigidWorld, secs: f32) {
        for _ in 0..(secs / DT) as usize {
            w.step(DT);
        }
    }

    #[test]
    fn things_fall_and_rest() {
        let mut w = RigidWorld::new();
        floor(&mut w);
        let ball = body(&mut w, Geom::Sphere { r: 0.5 }, Vec3::new(0.0, 3.0, 0.0), Quat::IDENTITY);
        let crate_ = body(&mut w, Geom::Box { half: Vec3::splat(0.5) }, Vec3::new(3.0, 2.0, 0.0), Quat::IDENTITY);
        let pill = body(&mut w, Geom::capsule(0.3, 1.6), Vec3::new(-3.0, 2.0, 0.0), Quat::from_axis_angle(Vec3::Z, 1.2));
        run(&mut w, 4.0);
        let y = |id| w.get(id).unwrap().pos.y;
        assert!((y(ball) - 0.5).abs() < 0.02, "ball rests on the floor: {}", y(ball));
        assert!((y(crate_) - 0.5).abs() < 0.02, "crate: {}", y(crate_));
        assert!((y(pill) - 0.3).abs() < 0.03, "a capsule ends up lying down: {}", y(pill));
        assert!(w.get(ball).unwrap().sleeping && w.get(crate_).unwrap().sleeping, "and they sleep");
    }

    #[test]
    fn a_ball_rolls_down_a_ramp_and_a_box_slides_less() {
        let mut w = RigidWorld::new();
        floor(&mut w);
        // A 25° ramp going down toward +x.
        let ramp_rot = Quat::from_axis_angle(Vec3::Z, -0.436);
        w.add(&BodyDesc { kind: BodyType::Static, pos: Vec3::new(0.0, 2.0, 0.0), rot: ramp_rot, shapes: vec![BodyShape { geom: Geom::Box { half: Vec3::new(5.0, 0.2, 2.0) }, pos: Vec3::ZERO, rot: Quat::IDENTITY }], ..BodyDesc::default() });
        let top = ramp_rot.rotate(Vec3::new(-4.0, 0.2, 0.0)) + Vec3::new(0.0, 2.0, 0.0);
        let ball = body(&mut w, Geom::Sphere { r: 0.3 }, top + Vec3::new(0.0, 0.35, 0.0), Quat::IDENTITY);
        run(&mut w, 1.0);
        let b = w.get(ball).unwrap();
        assert!(b.pos.x > top.x + 1.0, "it went down the ramp: {:?}", b.pos);
        assert!(b.ang_vel.z < -1.0, "rolling (turning about -z as it goes +x): {:?}", b.ang_vel);
    }

    #[test]
    fn a_box_tips_over_an_edge_and_boxes_stack() {
        let mut w = RigidWorld::new();
        floor(&mut w);
        // A tall box leaning past its edge falls over.
        let tall = body(&mut w, Geom::Box { half: Vec3::new(0.25, 1.0, 0.25) }, Vec3::new(0.0, 1.05, 0.0), Quat::from_axis_angle(Vec3::Z, 0.4));
        run(&mut w, 3.0);
        let t = w.get(tall).unwrap();
        assert!(t.pos.y < 0.35, "it lies on its side: {:?}", t.pos);
        // A tower of five crates stands.
        let mut tower = Vec::new();
        for i in 0..5 {
            tower.push(body(&mut w, Geom::Box { half: Vec3::splat(0.5) }, Vec3::new(5.0, 0.5 + i as f32 * 1.0, 0.0), Quat::IDENTITY));
        }
        run(&mut w, 4.0);
        for (i, id) in tower.iter().enumerate() {
            let p = w.get(*id).unwrap().pos;
            assert!((p.y - (0.5 + i as f32)).abs() < 0.08 && (p.x - 5.0).abs() < 0.05, "crate {i}: {p:?}");
        }
        // A box on its corner (45°) does not stand there.
        let corner = body(&mut w, Geom::Box { half: Vec3::splat(0.5) }, Vec3::new(-5.0, 0.75, 0.0), Quat::from_axis_angle(Vec3::Z, FRAC_PI_4 + 0.05));
        run(&mut w, 3.0);
        assert!((w.get(corner).unwrap().pos.y - 0.5).abs() < 0.05, "settles flat");
    }

    #[test]
    fn meshes_layers_kinematic_joints_and_queries() {
        let mut w = RigidWorld::new();
        // A mesh ground (two triangles) and a ball on it.
        let tris = vec![[Vec3::new(-10.0, 0.0, -10.0), Vec3::new(-10.0, 0.0, 10.0), Vec3::new(10.0, 0.0, 10.0)], [Vec3::new(-10.0, 0.0, -10.0), Vec3::new(10.0, 0.0, 10.0), Vec3::new(10.0, 0.0, -10.0)]];
        let ground = w.add_mesh(Arc::new(TriMesh::new(tris)), 0.6, 0.0, 1, 1, 7).unwrap();
        let ball = body(&mut w, Geom::Sphere { r: 0.5 }, Vec3::new(0.0, 2.0, 0.0), Quat::IDENTITY);
        run(&mut w, 2.0);
        assert!((w.get(ball).unwrap().pos.y - 0.5).abs() < 0.02);
        assert!(w.touching.iter().any(|(a, b, _)| *a == ball && *b == ground) || w.get(ball).unwrap().sleeping);
        // A body on layer 2 that only sees layer 2 falls through the ground (layer 1).
        let ghost = w.add(&BodyDesc { pos: Vec3::new(3.0, 2.0, 0.0), layer: 2, mask: 2, shapes: vec![BodyShape { geom: Geom::Sphere { r: 0.5 }, pos: Vec3::ZERO, rot: Quat::IDENTITY }], ..BodyDesc::default() }).unwrap();
        run(&mut w, 1.0);
        assert!(w.get(ghost).unwrap().pos.y < -1.0);
        // A kinematic paddle sweeps a resting ball away.
        let paddle = w.add(&BodyDesc { kind: BodyType::Kinematic, pos: Vec3::new(-2.0, 0.5, 0.0), shapes: vec![BodyShape { geom: Geom::Box { half: Vec3::new(0.2, 0.5, 1.0) }, pos: Vec3::ZERO, rot: Quat::IDENTITY }], ..BodyDesc::default() }).unwrap();
        for i in 0..60 {
            let x = -2.0 + i as f32 * 0.05;
            w.set_kinematic(paddle, Vec3::new(x, 0.5, 0.0), Quat::IDENTITY, Vec3::new(3.0, 0.0, 0.0));
            w.step(DT);
        }
        assert!(w.get(ball).unwrap().pos.x > 0.6, "pushed: {:?}", w.get(ball).unwrap().pos);
        // A pendulum on a rope keeps its length.
        let bob = body(&mut w, Geom::Sphere { r: 0.2 }, Vec3::new(8.0, 5.0, 0.0), Quat::IDENTITY);
        w.joints.push(DistanceJoint { a: None, anchor_a: Vec3::new(6.0, 5.0, 0.0), b: Some(bob), anchor_b: Vec3::ZERO, min: 2.0, max: 2.0 });
        run(&mut w, 1.0);
        let p = w.get(bob).unwrap().pos;
        assert!(((p - Vec3::new(6.0, 5.0, 0.0)).length() - 2.0).abs() < 0.05 && p.y < 4.5, "swinging on the rope: {p:?}");
        // Queries: a ray down finds the ground mesh, then the ball.
        let hit = w.raycast(Vec3::new(5.0, 3.0, 5.0), -Vec3::Y, 10.0, u32::MAX, None).unwrap();
        assert!(hit.body == ground && (hit.t - 3.0).abs() < 1e-3 && hit.user == 7);
        let bp = w.get(ball).unwrap().pos;
        let hit = w.raycast(bp + Vec3::new(0.0, 3.0, 0.0), -Vec3::Y, 10.0, u32::MAX, None).unwrap();
        assert_eq!(hit.body, ball);
        let mut seen = Vec::new();
        w.overlapping(&Placed::new(Geom::Sphere { r: 0.3 }, bp, Quat::IDENTITY), u32::MAX, None, |id, _| seen.push(id));
        assert!(seen.contains(&ball) && !seen.contains(&ghost));
        // Removed bodies go away.
        w.remove(ball);
        assert!(w.get(ball).is_none());
    }
}
