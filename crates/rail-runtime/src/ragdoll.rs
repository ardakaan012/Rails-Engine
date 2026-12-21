//! Ragdoll3D: a capsule body on each bone of a skinned model, joined at
//! the joints (ball joints), moved by physics; the bones follow the bodies.
//!
//! A bone's capsule runs from its head to its children's heads (their
//! middle when it has several; across the two farthest apart when that
//! middle is at the head, as for hips); an end bone (hand, foot, head) is
//! a ball at its joint. Bones too short for either get no body (they keep
//! their turn relative to their parent).

use rail_assets::gltf::Model;
use rail_math::{Mat4, Quat, Vec3};
use rail_physics::geom::Geom;
use rail_physics::rigid::{BallJoint, BodyDesc, BodyId, BodyShape, BodyType, HingeJoint, RigidWorld};
use rail_scene::NodeId;

/// The ragdoll bodies' layer: they do not collide with each other (their
/// mask leaves it out), only with the rest of the world.
pub const RAGDOLL_LAYER: u32 = 1 << 30;

/// How far (radians) a bone swings from its rest place against its parent.
const SWING: f32 = 1.05;
/// How far (radians) a bone twists about itself.
const TWIST: f32 = 0.8;
/// How far (radians) a knee or elbow bends.
const BEND: f32 = 2.6;

pub struct Ragdoll {
    /// The Ragdoll3D node and the skinned MeshInstance3D above it.
    pub node: NodeId,
    pub mesh: NodeId,
    /// (bone, body, the bone's world scale).
    pub bodies: Vec<(usize, BodyId, Vec3)>,
    /// A body above the model (the character's) and its layer/mask, turned
    /// off while the ragdoll runs.
    pub owner: Option<(NodeId, u32, u32)>,
    /// How long all the bodies have been nearly still (seconds).
    pub still: f32,
}

/// A rotation taking +Y to `d` (unit).
fn y_to(d: Vec3) -> Quat {
    let c = Vec3::Y.dot(d);
    if c > 0.9999 {
        return Quat::IDENTITY;
    }
    if c < -0.9999 {
        return Quat::from_axis_angle(Vec3::X, std::f32::consts::PI);
    }
    Quat::from_axis_angle(Vec3::Y.cross(d).normalize_or_zero(), c.clamp(-1.0, 1.0).acos())
}

/// Make the bodies and joints for `model` posed at `globals` (model space),
/// shown at `mesh_global`. `mass`: kg for the whole body.
pub fn build(world: &mut RigidWorld, node: NodeId, mesh: NodeId, mesh_global: &Mat4, model: &Model, globals: &[Mat4], mass: f32, thickness: f32) -> Result<Ragdoll, String> {
    let sk = model.skeleton.as_ref().ok_or("Ragdoll3D: the model above has no skeleton")?;
    let n = sk.bones.len().min(globals.len());
    let world_of: Vec<Mat4> = (0..n).map(|i| *mesh_global * globals[i]).collect();
    let head = |i: usize| world_of[i].transform_point(Vec3::ZERO);
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, b) in sk.bones.iter().enumerate().take(n) {
        if let Some(p) = b.parent.filter(|p| *p < n) {
            children[p].push(i);
        }
    }
    // Each bone's shape: a segment (start, end) and a radius. A bone with
    // children runs to their middle; when that is too close (hips, whose
    // children are the spine and both legs), across its two farthest-apart
    // children (a pelvis). An end bone (hand, foot, head) is a ball at its
    // joint, as big as a quarter of its parent bone.
    let seg: Vec<Option<(Vec3, Vec3, f32)>> = (0..n)
        .map(|i| {
            let h = head(i);
            let kids = &children[i];
            if !kids.is_empty() {
                let mid = kids.iter().fold(Vec3::ZERO, |a, &c| a + head(c)) * (1.0 / kids.len() as f32);
                let len = (mid - h).length();
                if len >= 0.02 {
                    return Some((h, mid, (len * 0.3).clamp(0.04, 0.14)));
                }
                let mut best = (0.0, h, h);
                for (k, &a) in kids.iter().enumerate() {
                    for &b in &kids[k + 1..] {
                        let d = (head(a) - head(b)).length();
                        if d > best.0 {
                            best = (d, head(a), head(b));
                        }
                    }
                }
                return (best.0 >= 0.02).then(|| (best.1, best.2, (best.0 * 0.4).clamp(0.05, 0.14)));
            }
            let p = sk.bones[i].parent.filter(|p| *p < n)?;
            let plen = (h - head(p)).length();
            (plen >= 0.02).then(|| (h, h, (plen * 0.25).clamp(0.04, 0.1)))
        })
        .collect();
    let sizes: Vec<f32> = seg.iter().map(|s| s.map_or(0.0, |(a, b, r)| (b - a).length().max(r * 2.0))).collect();
    let total: f32 = sizes.iter().sum();
    if total <= 0.0 {
        return Err("Ragdoll3D: the model's bones are too short for a ragdoll".into());
    }
    let mut r = Ragdoll { node, mesh, bodies: Vec::new(), owner: None, still: 0.0 };
    let mut body_of: Vec<Option<BodyId>> = vec![None; n];
    // Which way each body runs (for the joints' swing limits).
    let mut dirs: Vec<Vec3> = vec![Vec3::Y; n];
    for i in 0..n {
        let Some((a, b, radius)) = seg[i] else { continue };
        let (pos, rot, scale) = world_of[i].to_trs();
        let rot = rot.normalize();
        let radius = radius * thickness;
        let (va, vb) = (rot.conjugate().rotate(a - pos), rot.conjugate().rotate(b - pos));
        let len = (vb - va).length();
        let geom = if len < 1e-3 { Geom::Sphere { r: radius } } else { Geom::Capsule { r: radius, half: (len * 0.5 - radius).max(0.0) } };
        let shape = BodyShape { geom, pos: (va + vb) * 0.5, rot: y_to((vb - va).normalize_or_zero()) };
        dirs[i] = match sk.bones[i].parent.filter(|p| *p < n) {
            _ if len >= 1e-3 && !children[i].is_empty() && (b - a).dot(b - head(i)) > 0.0 && (a - head(i)).length() < 1e-4 => (b - a).normalize_or_zero(),
            Some(p) => (head(i) - head(p)).normalize_or_zero(),
            None => Vec3::Y,
        };
        let desc = BodyDesc {
            kind: BodyType::Dynamic,
            pos,
            rot,
            mass: (mass * sizes[i] / total).max(0.05),
            friction: 0.8,
            layer: RAGDOLL_LAYER,
            mask: !RAGDOLL_LAYER,
            shapes: vec![shape],
            ..BodyDesc::default()
        };
        let Some(id) = world.add(&desc) else { continue };
        body_of[i] = Some(id);
        r.bodies.push((i, id, scale));
    }
    let hinges = find_hinges(model, &world_of, &children, n);
    // Each body joins the nearest body above it, at its head: a knee or
    // elbow with a hinge (bends one way, 0–150°), the rest with a ball
    // joint (swing up to SWING, twist up to TWIST from how it sat).
    for &(i, id, _) in &r.bodies {
        let mut p = sk.bones[i].parent;
        while let Some(pi) = p.filter(|p| *p < n) {
            if let Some(pid) = body_of[pi] {
                let at = head(i);
                let (Some(pb), Some(b)) = (world.get(pid), world.get(id)) else { break };
                let (qa, qb) = (pb.rot.conjugate(), b.rot.conjugate());
                let anchor_a = qa.rotate(at - pb.pos);
                let dir = dirs[i];
                // A direction across `dir` (for twist / hinge angles).
                let side = if dir.cross(Vec3::Y).length() > 0.1 { dir.cross(Vec3::Y) } else { dir.cross(Vec3::X) }.normalize_or_zero();
                match hinges.iter().find(|h| h.0 == i) {
                    Some(&(_, axis)) if pi == sk.bones[i].parent.unwrap_or(usize::MAX) => {
                        let across = axis.cross(dir).normalize_or_zero();
                        world.hinges.push(HingeJoint {
                            a: Some(pid),
                            anchor_a,
                            b: Some(id),
                            anchor_b: Vec3::ZERO,
                            axis_a: qa.rotate(axis),
                            axis_b: qb.rotate(axis),
                            ref_a: qa.rotate(across),
                            ref_b: qb.rotate(across),
                            limit: Some((-0.1, BEND)),
                        });
                    }
                    _ => world.balls.push(BallJoint {
                        a: Some(pid),
                        anchor_a,
                        b: Some(id),
                        anchor_b: Vec3::ZERO,
                        axis_a: qa.rotate(dir),
                        axis_b: qb.rotate(dir),
                        swing: Some(SWING),
                        ref_a: qa.rotate(side),
                        ref_b: qb.rotate(side),
                        twist: Some(TWIST),
                    }),
                }
                break;
            }
            p = sk.bones[pi].parent;
        }
    }
    Ok(r)
}

/// Knees and elbows: a bone whose parent has only it as a child and which
/// has one child itself, in a nearly straight line (under 35°) with similar
/// lengths. Each comes with its hinge axis (world), turned so that a
/// positive angle bends the right way: a knee (below the hips' height)
/// backward, an elbow forward. "Forward" is where the feet stick out (the
/// mesh around the knees' child bones, the feet), else the model's -Z.
fn find_hinges(model: &Model, world_of: &[Mat4], children: &[Vec<usize>], n: usize) -> Vec<(usize, Vec3)> {
    let Some(sk) = model.skeleton.as_ref() else { return Vec::new() };
    let head = |i: usize| world_of[i].transform_point(Vec3::ZERO);
    let mut chains = Vec::new();
    for i in 0..n {
        let Some(p) = sk.bones[i].parent.filter(|p| *p < n) else { continue };
        if children[p].len() != 1 || children[i].len() != 1 {
            continue;
        }
        let c = children[i][0];
        let (a, b) = (head(i) - head(p), head(c) - head(i));
        let (la, lb) = (a.length(), b.length());
        if la < 0.05 || lb < 0.05 || la / lb > 2.5 || lb / la > 2.5 {
            continue;
        }
        if a.dot(b) / (la * lb) < 35f32.to_radians().cos() {
            continue;
        }
        chains.push((p, i, c));
    }
    if chains.is_empty() {
        return Vec::new();
    }
    // Up: from the lowest chain end to the skeleton's root; the hips'
    // height: the root bone.
    let root = (0..n).find(|&i| sk.bones[i].parent.is_none()).unwrap_or(0);
    let up = world_of[root].transform_vector(Vec3::Y).normalize_or_zero();
    let up = if up == Vec3::ZERO { Vec3::Y } else { up };
    let hips = head(root).dot(up);
    // Forward from the feet: the mesh weighted to the bones after the knees.
    let legs: Vec<usize> = chains.iter().filter(|c| head(c.1).dot(up) < hips).map(|c| c.2).collect();
    let mut sum = Vec3::ZERO;
    let mut count = 0.0;
    for (v, w) in model.mesh.vertices.iter().zip(&model.mesh.skin) {
        let (k, best) = w.weights.iter().enumerate().fold((0, 0.0f32), |m, (k, x)| if *x > m.1 { (k, *x) } else { m });
        let bone = w.joints[k] as usize;
        if best > 0.5 && legs.contains(&bone) {
            // Skinned vertices are in bind space: bone × inverse bind
            // places them where the bone is now.
            let off = world_of[bone].transform_point(sk.bones[bone].inverse_bind.transform_point(v.pos)) - head(bone);
            sum += off - up * off.dot(up);
            count += 1.0;
        }
    }
    let model_fwd = world_of[root].transform_vector(Vec3::new(0.0, 0.0, -1.0));
    let fwd = if count > 0.0 && sum.length() > 1e-4 { sum.normalize_or_zero() } else { (model_fwd - up * model_fwd.dot(up)).normalize_or_zero() };
    chains
        .into_iter()
        .map(|(p, i, c)| {
            let d = (head(c) - head(i)).normalize_or_zero();
            let knee = head(i).dot(up) < hips;
            // The way the lower part should swing: back for a knee, forward
            // for an elbow; the axis is across it and the limb.
            let toward = if knee { -fwd } else { fwd };
            let mut axis = d.cross(toward).normalize_or_zero();
            if axis == Vec3::ZERO {
                axis = (head(i) - head(p)).cross(d).normalize_or_zero();
            }
            // Rotating d about +axis must move it toward `toward`.
            if axis.cross(d).dot(toward) < 0.0 {
                axis = -axis;
            }
            (i, axis)
        })
        .filter(|h| h.1 != Vec3::ZERO)
        .collect()
}

impl Ragdoll {
    /// The bones' places in model space from the bodies.
    pub fn bone_globals(&self, world: &RigidWorld, mesh_global: &Mat4) -> Vec<(usize, Mat4)> {
        let inv = mesh_global.inverse();
        self.bodies.iter().filter_map(|&(i, id, scale)| world.get(id).map(|b| (i, inv * Mat4::from_trs(b.pos, b.rot, scale)))).collect()
    }

    /// Slow the bodies a little (`dt` seconds passed): limbs settle
    /// instead of creeping on the floor.
    pub fn damp(&mut self, world: &mut RigidWorld, dt: f32) {
        let (lin, ang) = ((1.0 - 0.6 * dt).max(0.0), (1.0 - 3.0 * dt).max(0.0));
        for b in &self.bodies {
            if let Some(x) = world.get_mut(b.1) {
                x.vel *= lin;
                x.ang_vel *= ang;
            }
        }
        // All still for a second: the whole ragdoll sleeps at once (one body
        // at a time never settles; its joints keep nudging the others). A
        // push or a hit wakes it.
        let awake = self.bodies.iter().filter_map(|b| world.get(b.1)).any(|x| !x.sleeping);
        let calm = self.bodies.iter().filter_map(|b| world.get(b.1)).all(|x| x.sleeping || x.vel.length() < 0.08 && x.ang_vel.length() < 0.3);
        self.still = if calm && awake { self.still + dt } else { 0.0 };
        if self.still > 1.0 {
            for b in &self.bodies {
                if let Some(x) = world.get_mut(b.1) {
                    x.sleeping = true;
                    x.vel = Vec3::ZERO;
                    x.ang_vel = Vec3::ZERO;
                }
            }
            self.still = 0.0;
        }
    }

    /// Take the bodies and their joints out of the world.
    pub fn remove(&self, world: &mut RigidWorld) {
        let ids: Vec<BodyId> = self.bodies.iter().map(|b| b.1).collect();
        for id in ids {
            world.remove(id);
        }
    }

    /// Push the whole body: `impulse` shared out by the bodies' masses.
    pub fn push(&self, world: &mut RigidWorld, impulse: Vec3) {
        let masses: Vec<f32> = self.bodies.iter().map(|b| world.get(b.1).map_or(0.0, |x| if x.inv_mass() > 0.0 { 1.0 / x.inv_mass() } else { 0.0 })).collect();
        let total: f32 = masses.iter().sum();
        if total <= 0.0 {
            return;
        }
        for (b, m) in self.bodies.iter().zip(masses) {
            world.apply_impulse(b.1, impulse * (m / total));
        }
    }
}
