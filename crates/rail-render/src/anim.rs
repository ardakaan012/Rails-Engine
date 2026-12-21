//! Skeletons, poses, animation clips and CPU skinning.
//!
//! A [`Skeleton`] is a list of bones (parents before children) with their
//! rest transforms and inverse bind matrices. A [`Pose`] holds one local
//! transform per bone. A [`Clip`] is a set of keyframed [`Track`]s; tracks
//! name their target (a bone, or a node path for scene animation) and a
//! property. [`skin_mesh`] deforms a mesh whose vertices carry
//! [`SkinWeights`] with a matrix palette (`global(bone) × inverse_bind`).

use crate::mesh::Mesh;
use std::sync::Arc;
use rail_math::{Mat4, Quat, Vec3, Vec4};

/// Translation, rotation, scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trs {
    pub t: Vec3,
    pub r: Quat,
    pub s: Vec3,
}

impl Trs {
    pub const IDENTITY: Trs = Trs { t: Vec3::ZERO, r: Quat::IDENTITY, s: Vec3::ONE };

    pub fn to_mat4(&self) -> Mat4 {
        Mat4::from_trs(self.t, self.r, self.s)
    }

    /// Blend toward `o` by `w` (0 = self, 1 = o).
    pub fn lerp(&self, o: &Trs, w: f32) -> Trs {
        Trs { t: self.t.lerp(o.t, w), r: self.r.slerp(o.r, w), s: self.s.lerp(o.s, w) }
    }
}

impl Default for Trs {
    fn default() -> Self {
        Trs::IDENTITY
    }
}

/// Up to four bones moving a vertex, with weights that add up to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SkinWeights {
    pub joints: [u16; 4],
    pub weights: [f32; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bone {
    pub name: String,
    /// Index of the parent bone (always smaller than this bone's index).
    pub parent: Option<usize>,
    pub rest: Trs,
    /// Model space → bone space at bind time.
    pub inverse_bind: Mat4,
    /// For root bones: transform of what is above the bone in the model
    /// (e.g. an armature object). Identity for child bones.
    pub pre: Mat4,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Skeleton {
    pub bones: Vec<Bone>,
    /// Bone names of other skeletons that mean a bone of this one (from a
    /// `.bonemap` file): checked first when clips are fitted to it.
    pub map: Vec<(String, usize)>,
}

/// Lines `other_bone = my_bone` (`#` starts a comment) of a `.bonemap`
/// file. (Not `:`: bone names such as `mixamorig:Hips` have one.)
pub fn parse_bone_map(src: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for (n, line) in src.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((a, b)) = line.split_once('=') else {
            return Err(format!("line {}: write `their_bone = my_bone`", n + 1));
        };
        let (a, b) = (a.trim().trim_matches('"'), b.trim().trim_matches('"'));
        if a.is_empty() || b.is_empty() {
            return Err(format!("line {}: a bone name is missing", n + 1));
        }
        out.push((a.to_string(), b.to_string()));
    }
    Ok(out)
}

/// One local transform per bone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pose {
    pub local: Vec<Trs>,
}

impl Skeleton {
    /// Use a bone map (`parse_bone_map`); errors name bones this skeleton
    /// does not have.
    pub fn set_map(&mut self, pairs: &[(String, String)]) -> Result<(), String> {
        let mut map = Vec::with_capacity(pairs.len());
        for (theirs, mine) in pairs {
            let i = self.find(mine).ok_or_else(|| format!("no bone \"{mine}\" in this model (for \"{theirs}\")"))?;
            map.push((theirs.clone(), i));
        }
        self.map = map;
        Ok(())
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        self.bones.iter().position(|b| b.name == name)
    }

    pub fn rest_pose(&self) -> Pose {
        Pose { local: self.bones.iter().map(|b| b.rest).collect() }
    }

    /// Model-space transform of every bone for `pose`.
    pub fn globals(&self, pose: &Pose, out: &mut Vec<Mat4>) {
        out.clear();
        for (i, b) in self.bones.iter().enumerate() {
            let local = pose.local.get(i).unwrap_or(&b.rest).to_mat4();
            let g = match b.parent {
                Some(p) if p < out.len() => out[p] * local,
                _ => b.pre * local,
            };
            out.push(g);
        }
    }

    /// Model-space transform of one bone for `pose` (bones the pose lacks
    /// are at rest: `&Pose::default()` gives the rest pose). No allocation.
    pub fn global_of(&self, pose: &Pose, bone: usize) -> Mat4 {
        let Some(b) = self.bones.get(bone) else { return Mat4::IDENTITY };
        let local = pose.local.get(bone).unwrap_or(&b.rest).to_mat4();
        match b.parent {
            Some(p) if p < bone => self.global_of(pose, p) * local,
            _ => b.pre * local,
        }
    }

    /// Two-bone IK: turn the two bones above `tip` (an upper arm and a
    /// forearm, say) so `tip` reaches `target` (model space). The joint
    /// bends toward `pole` (else as it bends now). With `target_rot` the tip
    /// takes that rotation (model space). `influence` 0..1 blends with the
    /// pose as it was. Returns false when `tip` has no two bones above it.
    pub fn two_bone_ik(&self, pose: &mut Pose, tip: usize, target: Vec3, pole: Option<Vec3>, target_rot: Option<Quat>, influence: f32) -> bool {
        let Some(mid) = self.bones.get(tip).and_then(|b| b.parent) else { return false };
        let Some(root) = self.bones.get(mid).and_then(|b| b.parent) else { return false };
        if pose.local.len() < self.bones.len() {
            let start = pose.local.len();
            pose.local.extend(self.bones[start..].iter().map(|b| b.rest));
        }
        let w = influence.clamp(0.0, 1.0);
        if w <= 0.0 {
            return true;
        }
        let (ga, gb, gc) = (self.global_of(pose, root), self.global_of(pose, mid), self.global_of(pose, tip));
        let pos = |m: &Mat4| m.transform_point(Vec3::ZERO);
        let (a, b, c) = (pos(&ga), pos(&gb), pos(&gc));
        let (l1, l2) = ((b - a).length(), (c - b).length());
        if l1 < 1e-6 || l2 < 1e-6 {
            return false;
        }
        let to = target - a;
        let d = to.length().clamp((l1 - l2).abs() + 1e-4, l1 + l2 - 1e-4);
        let dir = if to.length() > 1e-6 { to * (1.0 / to.length()) } else { (c - a).normalize_or_zero() };
        let t = a + dir * d;
        // The bend: toward the pole, else where the joint is now.
        let hint = pole.unwrap_or(b) - a;
        let mut perp = hint - dir * hint.dot(dir);
        if perp.length() < 1e-5 {
            perp = (b - a) - dir * (b - a).dot(dir);
        }
        if perp.length() < 1e-5 {
            perp = dir.cross(if dir.y.abs() < 0.9 { Vec3::Y } else { Vec3::X });
        }
        let perp = perp.normalize_or_zero();
        let cos_a = ((l1 * l1 + d * d - l2 * l2) / (2.0 * l1 * d)).clamp(-1.0, 1.0);
        let b2 = a + dir * (l1 * cos_a) + perp * (l1 * (1.0 - cos_a * cos_a).max(0.0).sqrt());
        let r1 = from_to(b - a, b2 - a);
        let c1 = a + r1.rotate(c - a);
        let r2 = from_to(c1 - b2, t - b2);
        let rot = |m: &Mat4| rotation_of(m);
        let (ra, rb, rc) = (rot(&ga), rot(&gb), rot(&gc));
        let (na, nb) = ((r1 * ra).normalize(), (r2 * r1 * rb).normalize());
        let nc = target_rot.unwrap_or((r2 * r1 * rc).normalize());
        // Back to local rotations (each relative to its parent's new turn).
        let parent_rot = match self.bones[root].parent {
            Some(p) => rot(&self.global_of(pose, p)),
            None => rotation_of(&self.bones[root].pre),
        };
        let la = (parent_rot.conjugate() * na).normalize();
        let lb = (na.conjugate() * nb).normalize();
        let lc = (nb.conjugate() * nc).normalize();
        for (bone, r) in [(root, la), (mid, lb), (tip, lc)] {
            let cur = pose.local[bone].r;
            pose.local[bone].r = cur.slerp(r, w).normalize();
        }
        true
    }

    /// Skinning matrices (`global × inverse_bind`) for `pose`.
    pub fn palette(&self, pose: &Pose, out: &mut Vec<Mat4>) {
        self.globals(pose, out);
        for (m, b) in out.iter_mut().zip(&self.bones) {
            *m = *m * b.inverse_bind;
        }
    }

    /// Check that parents come before children.
    pub fn validate(&self) -> Result<(), String> {
        for (i, b) in self.bones.iter().enumerate() {
            if b.parent.is_some_and(|p| p >= i) {
                return Err(format!("bone '{}' comes before its parent", b.name));
            }
        }
        Ok(())
    }
}

/// Deform `src` (vertices in bind space, with `src.skin`) by `palette`
/// into `out`. Meshes without weights are copied as they are.
pub fn skin_mesh(src: &Mesh, palette: &[Mat4], out: &mut Mesh) {
    if out.vertices.len() != src.vertices.len() || out.indices.len() != src.indices.len() {
        *out = src.clone();
        out.skin.clear();
    }
    if src.skin.len() != src.vertices.len() {
        out.vertices.copy_from_slice(&src.vertices);
        out.recompute_bounds();
        return;
    }
    let zero = Mat4::from_cols(Vec4::ZERO, Vec4::ZERO, Vec4::ZERO, Vec4::ZERO);
    let tangents = src.tangents.len() == src.vertices.len() && out.tangents.len() == src.vertices.len();
    for (vi, ((o, v), sw)) in out.vertices.iter_mut().zip(&src.vertices).zip(&src.skin).enumerate() {
        let mut m = zero;
        let mut total = 0.0;
        for k in 0..4 {
            let w = sw.weights[k];
            if w <= 0.0 {
                continue;
            }
            if let Some(p) = palette.get(sw.joints[k] as usize) {
                for c in 0..4 {
                    m.cols[c] = m.cols[c] + p.cols[c] * w;
                }
                total += w;
            }
        }
        if total <= 0.0 {
            *o = *v;
            if tangents {
                out.tangents[vi] = src.tangents[vi];
            }
            continue;
        }
        if (total - 1.0).abs() > 1e-3 {
            for c in 0..4 {
                m.cols[c] = m.cols[c] * (1.0 / total);
            }
        }
        o.pos = m.transform_point(v.pos);
        o.normal = m.transform_vector(v.normal).normalize_or_zero();
        if tangents {
            let t = src.tangents[vi];
            let d = m.transform_vector(Vec3::new(t.x, t.y, t.z)).normalize_or_zero();
            out.tangents[vi] = Vec4::new(d.x, d.y, d.z, t.w);
        }
    }
    out.recompute_bounds();
}

// ------------------------------------------------------------------ clips

/// What a track changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrackProp {
    Position,
    /// Quaternion (x, y, z, w).
    Rotation,
    Scale,
    /// x > 0.5 = shown (always stepped).
    Visible,
    /// RGB: a mesh's tint, a sprite's or a light's color.
    Color,
    /// x: a light's intensity.
    Intensity,
}

impl TrackProp {
    pub const ALL: [TrackProp; 6] = [TrackProp::Position, TrackProp::Rotation, TrackProp::Scale, TrackProp::Visible, TrackProp::Color, TrackProp::Intensity];

    pub fn name(self) -> &'static str {
        match self {
            TrackProp::Position => "Position",
            TrackProp::Rotation => "Rotation",
            TrackProp::Scale => "Scale",
            TrackProp::Visible => "Visible",
            TrackProp::Color => "Color",
            TrackProp::Intensity => "Intensity",
        }
    }

    pub fn from_name(s: &str) -> Option<TrackProp> {
        TrackProp::ALL.into_iter().find(|p| p.name() == s)
    }
}

/// A function call at a moment of a clip ("call method" track).
#[derive(Clone, Debug, PartialEq)]
pub struct ClipEvent {
    pub time: f32,
    /// Node path, like a track's.
    pub target: String,
    pub method: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interp {
    /// Hold each key until the next one.
    Step,
    /// Straight line between keys (rotations: shortest arc).
    Linear,
}

/// Keyframes for one property of one target.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    /// Bone name (skeleton clips) or node path (scene clips).
    pub target: String,
    pub prop: TrackProp,
    pub interp: Interp,
    /// Key times in seconds, increasing.
    pub times: Vec<f32>,
    /// One value per key (xyz, or a quaternion xyzw for rotations).
    pub values: Vec<Vec4>,
}

impl Track {
    /// Value at time `t` (clamped to the first/last key).
    pub fn sample(&self, t: f32) -> Option<Vec4> {
        let n = self.times.len().min(self.values.len());
        if n == 0 {
            return None;
        }
        if n == 1 || t <= self.times[0] {
            return Some(self.values[0]);
        }
        if t >= self.times[n - 1] {
            return Some(self.values[n - 1]);
        }
        // Last key at or before t.
        let i = self.times[..n].partition_point(|&k| k <= t) - 1;
        let (a, b) = (self.values[i], self.values[i + 1]);
        if self.interp == Interp::Step || self.prop == TrackProp::Visible {
            return Some(a);
        }
        let span = (self.times[i + 1] - self.times[i]).max(1e-6);
        let w = ((t - self.times[i]) / span).clamp(0.0, 1.0);
        Some(if self.prop == TrackProp::Rotation {
            let q = Quat::new(a.x, a.y, a.z, a.w).slerp(Quat::new(b.x, b.y, b.z, b.w), w);
            Vec4::new(q.x, q.y, q.z, q.w)
        } else {
            a.lerp(b, w)
        })
    }
}

/// Twist of `q` around +Y (radians, -π..π): its turn left or right.
pub fn yaw_of(q: Quat) -> f32 {
    wrap_angle(2.0 * q.y.atan2(q.w))
}

/// `a` brought into -π..π.
pub fn wrap_angle(a: f32) -> f32 {
    let a = (a + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
    if a.is_finite() {
        a
    } else {
        0.0
    }
}

/// `v` turned by `yaw` around +Y.
pub fn turn_y(v: Vec3, yaw: f32) -> Vec3 {
    let (s, c) = yaw.sin_cos();
    Vec3::new(v.x * c + v.z * s, v.y, -v.x * s + v.z * c)
}

/// How far a clip's root bone carried the character: horizontal movement
/// (x, z; y is always 0) and a turn around Y. The movement is in the
/// model's space as it faced when the clip started (turns already taken
/// by the clip are removed), so it can be applied to the character node.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RootMotion {
    pub offset: Vec3,
    pub yaw: f32,
}

impl RootMotion {
    /// `self += o × w` (blending several clips).
    pub fn add_weighted(&mut self, o: RootMotion, w: f32) {
        self.offset += o.offset * w;
        self.yaw += o.yaw * w;
    }

    pub fn is_zero(&self) -> bool {
        self.offset == Vec3::ZERO && self.yaw == 0.0
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clip {
    pub name: String,
    /// Seconds.
    pub length: f32,
    /// Start over at the end.
    pub looping: bool,
    pub tracks: Vec<Track>,
    /// Sorted by time.
    pub events: Vec<ClipEvent>,
    /// The skeleton the bone tracks were made for (a model file's clips),
    /// so they can be fitted to another skeleton (`retarget_clip`).
    pub source: Option<Arc<Skeleton>>,
}

impl Clip {
    /// Events with `from < time <= to` (a wrap past the end when looping
    /// is two calls: `from..length` and `-1..to`).
    pub fn events_between(&self, from: f32, to: f32) -> impl Iterator<Item = &ClipEvent> {
        self.events.iter().filter(move |e| e.time > from && e.time <= to)
    }
}

impl Track {
    /// `sample`, with the root motion taken out (the track moves the
    /// root-motion bone): a position keeps the first key's x and z, a
    /// rotation the first key's turn around Y. Other properties as they are.
    pub fn sample_in_place(&self, t: f32) -> Option<Vec4> {
        let v = self.sample(t)?;
        let first = *self.values.first()?;
        Some(match self.prop {
            TrackProp::Position => Vec4::new(first.x, v.y, first.z, v.w),
            TrackProp::Rotation => {
                let q = Quat::new(v.x, v.y, v.z, v.w).normalize();
                let turn = wrap_angle(yaw_of(Quat::new(first.x, first.y, first.z, first.w).normalize()) - yaw_of(q));
                let r = (Quat::from_axis_angle(Vec3::Y, turn) * q).normalize();
                Vec4::new(r.x, r.y, r.z, r.w)
            }
            _ => v,
        })
    }
}

impl Clip {
    /// The root motion of bone (track target) `bone` from `from` to `to`
    /// seconds. `wrapped`: the clip looped past its end on the way (from
    /// `from` to the end, then from the start to `to`).
    pub fn root_motion(&self, bone: &str, from: f32, to: f32, wrapped: bool) -> RootMotion {
        let pos = self.tracks.iter().find(|t| t.target == bone && t.prop == TrackProp::Position);
        let rot = self.tracks.iter().find(|t| t.target == bone && t.prop == TrackProp::Rotation);
        let yaw_at = |t: f32| rot.and_then(|r| r.sample(t)).map(|v| yaw_of(Quat::new(v.x, v.y, v.z, v.w).normalize())).unwrap_or(0.0);
        let yaw0 = yaw_at(0.0);
        // One stretch without a wrap: the movement, turned back by the
        // clip's own turn so far, and the turn.
        let part = |a: f32, b: f32| -> RootMotion {
            let mut m = RootMotion::default();
            if let Some(p) = pos {
                if let (Some(pa), Some(pb)) = (p.sample(a), p.sample(b)) {
                    let d = Vec3::new(pb.x - pa.x, 0.0, pb.z - pa.z);
                    m.offset = turn_y(d, -wrap_angle(yaw_at(a) - yaw0));
                }
            }
            m.yaw = wrap_angle(yaw_at(b) - yaw_at(a));
            m
        };
        if !wrapped {
            return part(from, to);
        }
        let (end, start) = (part(from, self.length), part(0.0, to));
        // The second stretch starts facing where the first one ended.
        RootMotion { offset: end.offset + turn_y(start.offset, end.yaw), yaw: end.yaw + start.yaw }
    }

    /// For each track, the bone it moves (`None` = not in this skeleton).
    pub fn bind(&self, skel: &Skeleton) -> Vec<Option<usize>> {
        self.tracks.iter().map(|t| skel.find(&t.target)).collect()
    }

    /// Write the clip's values at time `t` into `pose` (tracks not in
    /// `binding` are skipped; bones without tracks keep their value).
    pub fn apply(&self, binding: &[Option<usize>], t: f32, pose: &mut Pose) {
        for (track, bone) in self.tracks.iter().zip(binding) {
            let (Some(b), Some(v)) = (*bone, track.sample(t)) else { continue };
            let Some(l) = pose.local.get_mut(b) else { continue };
            match track.prop {
                TrackProp::Position => l.t = Vec3::new(v.x, v.y, v.z),
                TrackProp::Rotation => l.r = Quat::new(v.x, v.y, v.z, v.w).normalize(),
                TrackProp::Scale => l.s = Vec3::new(v.x, v.y, v.z),
                TrackProp::Visible | TrackProp::Color | TrackProp::Intensity => {}
            }
        }
    }
}

impl Skeleton {
    /// `bone` and every bone below it, by index (true = in).
    pub fn branch(&self, bone: usize) -> Vec<bool> {
        let mut inside = vec![false; self.bones.len()];
        if bone >= inside.len() {
            return inside;
        }
        inside[bone] = true;
        // Parents always come first: one pass marks the whole branch.
        for i in bone + 1..self.bones.len() {
            if let Some(p) = self.bones[i].parent {
                if p < i && inside[p] {
                    inside[i] = true;
                }
            }
        }
        inside
    }
}

/// The part of a skinned mesh that a set of bones moves, as a plain mesh:
/// the triangles whose three corners are mostly weighted to bones in
/// `inside` (by bone index), taken from `posed` (the mesh as it is posed
/// now, same vertices as the skinned one). Surfaces (materials) are kept;
/// the result has no bone weights and keeps `posed`'s space. None when no
/// triangle belongs to the part.
pub fn split_part(posed: &Mesh, skin: &[SkinWeights], inside: &[bool]) -> Option<Mesh> {
    if skin.len() != posed.vertices.len() {
        return None;
    }
    let main = |v: u32| {
        let w = &skin[v as usize];
        let mut best = 0;
        for k in 1..4 {
            if w.weights[k] > w.weights[best] {
                best = k;
            }
        }
        inside.get(w.joints[best] as usize).copied().unwrap_or(false)
    };
    let whole = [crate::mesh::SubMesh { range: crate::IndexRange { first: 0, count: posed.indices.len() as u32 }, material: None }];
    let surfaces: &[crate::mesh::SubMesh] = if posed.surfaces.is_empty() { &whole } else { &posed.surfaces };
    let mut out = Mesh::new();
    let mut remap = vec![u32::MAX; posed.vertices.len()];
    for sub in surfaces {
        let first = out.indices.len() as u32;
        let (a, b) = (sub.range.first as usize, (sub.range.first + sub.range.count) as usize);
        for tri in posed.indices[a.min(posed.indices.len())..b.min(posed.indices.len())].chunks_exact(3) {
            if !tri.iter().all(|&v| main(v)) {
                continue;
            }
            for &v in tri {
                if remap[v as usize] == u32::MAX {
                    remap[v as usize] = out.vertices.len() as u32;
                    out.vertices.push(posed.vertices[v as usize]);
                    if let Some(t) = posed.tangents.get(v as usize) {
                        out.tangents.push(*t);
                    }
                }
                out.indices.push(remap[v as usize]);
            }
        }
        let count = out.indices.len() as u32 - first;
        if count > 0 && !posed.surfaces.is_empty() {
            out.surfaces.push(crate::mesh::SubMesh { range: crate::IndexRange { first, count }, material: sub.material });
        }
    }
    if out.indices.is_empty() {
        return None;
    }
    if out.tangents.len() != out.vertices.len() {
        out.tangents.clear();
    }
    Some(out.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::Vertex;

    #[test]
    fn a_branch_splits_off_with_its_materials() {
        // Three bones in a chain (0 → 1 → 2) and a fourth beside (0 → 3);
        // a quad per bone, the first two quads one material, the rest another.
        let bone = |name: &str, parent: Option<usize>| Bone { name: name.into(), parent, rest: Trs::IDENTITY, inverse_bind: Mat4::IDENTITY, pre: Mat4::IDENTITY };
        let sk = Skeleton { bones: vec![bone("hips", None), bone("thigh", Some(0)), bone("shin", Some(1)), bone("arm", Some(0))], map: Vec::new() };
        assert_eq!(sk.branch(1), [false, true, true, false]);
        assert_eq!(sk.branch(9), [false; 4]);
        let mut m = Mesh::new();
        let mut skin = Vec::new();
        for b in 0..4u16 {
            let y = b as f32;
            m.push_quad(Vec3::new(0.0, y, 0.0), Vec3::new(1.0, y, 0.0), Vec3::new(1.0, y + 1.0, 0.0), Vec3::new(0.0, y + 1.0, 0.0), Vec3::ONE);
            for _ in 0..4 {
                // Mostly this bone, a little of the hips.
                skin.push(SkinWeights { joints: [b, 0, 0, 0], weights: [0.7, 0.3, 0.0, 0.0] });
            }
        }
        m.surfaces = vec![
            crate::mesh::SubMesh { range: crate::IndexRange { first: 0, count: 12 }, material: Some(crate::MaterialHandle(1)) },
            crate::mesh::SubMesh { range: crate::IndexRange { first: 12, count: 12 }, material: Some(crate::MaterialHandle(2)) },
        ];
        let part = split_part(&m, &skin, &sk.branch(1)).expect("the leg");
        assert_eq!((part.vertices.len(), part.indices.len()), (8, 12), "two quads: thigh and shin");
        assert!(part.vertices.iter().all(|v| v.pos.y >= 1.0 && v.pos.y <= 3.0));
        assert!(part.skin.is_empty());
        let mats: Vec<_> = part.surfaces.iter().map(|s| (s.range.count, s.material)).collect();
        assert_eq!(mats, [(6, Some(crate::MaterialHandle(1))), (6, Some(crate::MaterialHandle(2)))]);
        assert!(part.indices.iter().all(|&i| (i as usize) < part.vertices.len()));
        assert!(split_part(&m, &skin, &[false; 4]).is_none());
        assert!(split_part(&m, &skin[..3], &sk.branch(1)).is_none(), "weights must match the vertices");
    }

    fn two_bones() -> Skeleton {
        // Root at the origin, child 1 m up; bind pose = rest pose.
        let rest1 = Trs { t: Vec3::new(0.0, 1.0, 0.0), ..Trs::IDENTITY };
        Skeleton {
            bones: vec![
                Bone { name: "root".into(), parent: None, rest: Trs::IDENTITY, inverse_bind: Mat4::IDENTITY, pre: Mat4::IDENTITY },
                Bone { name: "tip".into(), parent: Some(0), rest: rest1, inverse_bind: rest1.to_mat4().inverse(), pre: Mat4::IDENTITY },
            ],
            map: Vec::new(),
        }
    }

    /// A clip walking "hips" 2 m along +Z over 1 s (bobbing up and down)
    /// while turning 90° left.
    fn walk() -> Clip {
        let q = |a: f32| {
            let q = Quat::from_axis_angle(Vec3::Y, a);
            Vec4::new(q.x, q.y, q.z, q.w)
        };
        Clip {
            name: "walk".into(),
            length: 1.0,
            looping: true,
            tracks: vec![
                Track { target: "hips".into(), prop: TrackProp::Position, interp: Interp::Linear, times: vec![0.0, 0.5, 1.0], values: vec![Vec4::new(0.5, 1.0, 0.0, 0.0), Vec4::new(0.5, 0.9, 1.0, 0.0), Vec4::new(0.5, 1.0, 2.0, 0.0)] },
                Track { target: "hips".into(), prop: TrackProp::Rotation, interp: Interp::Linear, times: vec![0.0, 1.0], values: vec![q(0.0), q(std::f32::consts::FRAC_PI_2)] },
            ],
            events: Vec::new(),
            source: None,
        }
    }

    #[test]
    fn root_motion_is_taken_out_of_the_clip() {
        use std::f32::consts::FRAC_PI_4;
        let c = walk();
        let near = |a: Vec3, b: Vec3| (a - b).length() < 1e-3;
        // The first half: 1 m forward, 45° left.
        let m = c.root_motion("hips", 0.0, 0.5, false);
        assert!(near(m.offset, Vec3::new(0.0, 0.0, 1.0)), "{m:?}");
        assert!((m.yaw - FRAC_PI_4).abs() < 1e-3);
        // The second half starts facing 45° left: its movement is turned back.
        let m = c.root_motion("hips", 0.5, 1.0, false);
        let back = turn_y(Vec3::new(0.0, 0.0, 1.0), -FRAC_PI_4);
        assert!(near(m.offset, back), "{m:?} {back:?}");
        // Past the end of a loop: the end of one round, then the start of the next.
        let m = c.root_motion("hips", 0.75, 0.25, true);
        let a = c.root_motion("hips", 0.75, 1.0, false);
        let b = c.root_motion("hips", 0.0, 0.25, false);
        assert!(near(m.offset, a.offset + turn_y(b.offset, a.yaw)) && (m.yaw - a.yaw - b.yaw).abs() < 1e-4, "{m:?}");
        assert!(c.root_motion("spine", 0.0, 0.5, false).is_zero(), "no tracks: no motion");
        // In place: x/z and the turn stay at the first key, the bob stays.
        let p = c.tracks[0].sample_in_place(0.5).unwrap();
        assert!((p.x - 0.5).abs() < 1e-5 && p.z.abs() < 1e-5 && (p.y - 0.9).abs() < 1e-5, "{p:?}");
        let r = c.tracks[1].sample_in_place(0.7).unwrap();
        assert!(yaw_of(Quat::new(r.x, r.y, r.z, r.w)).abs() < 1e-4, "{r:?}");
        assert!((wrap_angle(3.0 * FRAC_PI_4 * 4.0) + std::f32::consts::PI).abs() < 1e-4 || (wrap_angle(3.0 * FRAC_PI_4 * 4.0) - std::f32::consts::PI).abs() < 1e-4);
    }

    #[test]
    fn rest_pose_leaves_the_mesh_alone_and_a_turn_moves_it() {
        let skel = two_bones();
        skel.validate().unwrap();
        let mut mesh = Mesh::new();
        let v = |y: f32| Vertex { pos: Vec3::new(1.0, y, 0.0), normal: Vec3::new(1.0, 0.0, 0.0), ..Default::default() };
        mesh.vertices = vec![v(0.0), v(2.0), v(1.5)];
        mesh.indices = vec![0, 1, 2];
        mesh.skin = vec![
            SkinWeights { joints: [0, 0, 0, 0], weights: [1.0, 0.0, 0.0, 0.0] },
            SkinWeights { joints: [1, 0, 0, 0], weights: [1.0, 0.0, 0.0, 0.0] },
            SkinWeights { joints: [0, 1, 0, 0], weights: [0.5, 0.5, 0.0, 0.0] },
        ];
        let mut pal = Vec::new();
        let mut out = Mesh::new();
        skel.palette(&skel.rest_pose(), &mut pal);
        skin_mesh(&mesh, &pal, &mut out);
        for (a, b) in out.vertices.iter().zip(&mesh.vertices) {
            assert!((a.pos - b.pos).length() < 1e-5);
        }
        // Turn the tip 90° about Y: its vertex (1 m to the side of it) swings to -Z.
        let mut pose = skel.rest_pose();
        pose.local[1].r = Quat::from_axis_angle(Vec3::Y, std::f32::consts::FRAC_PI_2);
        skel.palette(&pose, &mut pal);
        skin_mesh(&mesh, &pal, &mut out);
        assert!((out.vertices[0].pos - Vec3::new(1.0, 0.0, 0.0)).length() < 1e-5, "root vertex stays");
        assert!((out.vertices[1].pos - Vec3::new(0.0, 2.0, -1.0)).length() < 1e-4, "{:?}", out.vertices[1].pos);
        assert!((out.vertices[1].normal - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-4);
        // Half-half vertex lands in between.
        assert!((out.vertices[2].pos - Vec3::new(0.5, 1.5, -0.5)).length() < 1e-4, "{:?}", out.vertices[2].pos);
        assert!(out.bounds_radius > 0.0);
    }

    #[test]
    fn tracks_sample_and_clips_pose_bones() {
        let q0 = Quat::IDENTITY;
        let q1 = Quat::from_axis_angle(Vec3::Y, 1.0);
        let rot = Track {
            target: "tip".into(),
            prop: TrackProp::Rotation,
            interp: Interp::Linear,
            times: vec![0.0, 1.0],
            values: vec![Vec4::new(q0.x, q0.y, q0.z, q0.w), Vec4::new(q1.x, q1.y, q1.z, q1.w)],
        };
        let pos = Track { target: "root".into(), prop: TrackProp::Position, interp: Interp::Step, times: vec![0.0, 0.5], values: vec![Vec4::ZERO, Vec4::new(2.0, 0.0, 0.0, 0.0)] };
        let ghost = Track { target: "nobody".into(), ..pos.clone() };
        let clip = Clip { name: "swing".into(), length: 1.0, tracks: vec![rot, pos, ghost], ..Default::default() };
        let skel = two_bones();
        let binding = clip.bind(&skel);
        assert_eq!(binding, vec![Some(1), Some(0), None]);
        let mut pose = skel.rest_pose();
        clip.apply(&binding, 0.5, &mut pose);
        let half = Quat::from_axis_angle(Vec3::Y, 0.5);
        assert!(pose.local[1].r.dot(half).abs() > 0.9999);
        assert_eq!(pose.local[0].t, Vec3::new(2.0, 0.0, 0.0), "step key at 0.5");
        clip.apply(&binding, 0.49, &mut pose);
        assert_eq!(pose.local[0].t, Vec3::ZERO, "step holds the earlier key");
        // Clamped outside the keys; child keeps its rest offset.
        clip.apply(&binding, 9.0, &mut pose);
        assert!(pose.local[1].r.dot(q1).abs() > 0.9999);
        assert_eq!(pose.local[1].t, Vec3::new(0.0, 1.0, 0.0));
        let bad = Skeleton { bones: vec![Bone { parent: Some(0), ..skel.bones[0].clone() }], map: Vec::new() };
        assert!(bad.validate().is_err());
    }
}

/// The rotation that turns direction `u` into direction `v`.
pub fn from_to(u: Vec3, v: Vec3) -> Quat {
    let (u, v) = (u.normalize_or_zero(), v.normalize_or_zero());
    let d = u.dot(v);
    if d > 0.999_999 {
        return Quat::IDENTITY;
    }
    if d < -0.999_999 {
        let axis = u.cross(if u.x.abs() < 0.9 { Vec3::X } else { Vec3::Y }).normalize_or_zero();
        return Quat::from_axis_angle(axis, std::f32::consts::PI);
    }
    let c = u.cross(v);
    Quat::new(c.x, c.y, c.z, 1.0 + d).normalize()
}

/// The rotation part of a transform (scale taken out).
pub fn rotation_of(m: &Mat4) -> Quat {
    let x = m.transform_vector(Vec3::X).normalize_or_zero();
    let y = m.transform_vector(Vec3::Y).normalize_or_zero();
    let z = m.transform_vector(Vec3::Z).normalize_or_zero();
    Quat::from_rotation_cols(x, y, z).normalize()
}

#[cfg(test)]
mod ik_tests {
    use super::*;

    fn arm() -> Skeleton {
        let bone = |name: &str, parent: Option<usize>, t: Vec3| Bone { name: name.into(), parent, rest: Trs { t, r: Quat::IDENTITY, s: Vec3::ONE }, inverse_bind: Mat4::IDENTITY, pre: Mat4::IDENTITY };
        Skeleton { bones: vec![bone("shoulder", None, Vec3::new(0.0, 1.5, 0.0)), bone("elbow", Some(0), Vec3::new(0.3, 0.0, 0.0)), bone("hand", Some(1), Vec3::new(0.3, 0.0, 0.0))], map: Vec::new() }
    }

    #[test]
    fn the_hand_reaches_the_target_and_bends_toward_the_pole() {
        let sk = arm();
        let mut pose = sk.rest_pose();
        let target = Vec3::new(0.2, 1.3, 0.25);
        assert!(sk.two_bone_ik(&mut pose, 2, target, Some(Vec3::new(0.3, 2.0, 0.0)), None, 1.0));
        let hand = sk.global_of(&pose, 2).transform_point(Vec3::ZERO);
        assert!((hand - target).length() < 1e-3, "{hand:?}");
        let elbow = sk.global_of(&pose, 1).transform_point(Vec3::ZERO);
        assert!(elbow.y > 1.5, "the elbow bends up, toward the pole: {elbow:?}");
        assert!(((elbow - Vec3::new(0.0, 1.5, 0.0)).length() - 0.3).abs() < 1e-4, "bones keep their length");
        // Too far: the arm points at it, stretched out.
        let mut far = sk.rest_pose();
        sk.two_bone_ik(&mut far, 2, Vec3::new(0.0, 1.5, 5.0), None, None, 1.0);
        let h = sk.global_of(&far, 2).transform_point(Vec3::ZERO);
        assert!((h - Vec3::new(0.0, 1.5, 0.6)).length() < 1e-2, "{h:?}");
        // Half influence: half way.
        let mut half = sk.rest_pose();
        sk.two_bone_ik(&mut half, 2, target, None, None, 0.5);
        let hh = sk.global_of(&half, 2).transform_point(Vec3::ZERO);
        assert!((hh - target).length() > 0.05 && (hh - Vec3::new(0.6, 1.5, 0.0)).length() > 0.05);
        // The hand's own turn follows the target's.
        let mut turned = sk.rest_pose();
        let r = Quat::from_axis_angle(Vec3::Y, 1.0);
        sk.two_bone_ik(&mut turned, 2, target, None, Some(r), 1.0);
        let got = rotation_of(&sk.global_of(&turned, 2));
        assert!(got.dot(r).abs() > 0.9999, "{got:?}");
        assert!(!sk.two_bone_ik(&mut sk.rest_pose(), 1, target, None, None, 1.0), "the elbow has only one bone above it");
    }
}

/// A bone name for matching across skeletons: no "mixamorig:"-style prefix,
/// lower case, letters and digits only ("mixamorig:Left_Arm" → "leftarm").
pub fn bone_key(name: &str) -> String {
    let base = name.rsplit([':', '|']).next().unwrap_or(name);
    base.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect()
}

/// The bone of `sk` called `name`, or with the same `bone_key`.
pub fn match_bone(sk: &Skeleton, name: &str) -> Option<usize> {
    // The skeleton's own bone map first (exact, then loose).
    if let Some((_, i)) = sk.map.iter().find(|(n, _)| n == name) {
        return Some(*i);
    }
    let key = bone_key(name);
    if !key.is_empty() {
        if let Some((_, i)) = sk.map.iter().find(|(n, _)| bone_key(n) == key) {
            return Some(*i);
        }
    }
    if let Some(i) = sk.find(name) {
        return Some(i);
    }
    if key.is_empty() {
        return None;
    }
    sk.bones.iter().position(|b| bone_key(&b.name) == key)
}

fn same_skeleton(a: &Skeleton, b: &Skeleton) -> bool {
    a.bones.len() == b.bones.len()
        && a.bones.iter().zip(&b.bones).all(|(x, y)| {
            x.name == y.name && x.parent == y.parent && (x.rest.t - y.rest.t).length() < 1e-4 && x.rest.r.dot(y.rest.r).abs() > 0.99999
        })
}

/// `clip` (made for skeleton `src`) fitted to skeleton `dst`: bones are
/// matched by name (`match_bone`), turns are carried over so each bone moves
/// the same way in the world from its rest pose, and the moving root bone's
/// (hips') positions are scaled by the size of the two skeletons. Other
/// position and scale tracks are left out (the target's own bone lengths
/// stay). None when `dst` is the same skeleton (nothing to do).
pub fn retarget_clip(clip: &Clip, src: &Skeleton, dst: &Skeleton) -> Option<Clip> {
    if same_skeleton(src, dst) {
        return None;
    }
    let (sp, dp) = (src.rest_pose(), dst.rest_pose());
    let src_rot: Vec<Quat> = (0..src.bones.len()).map(|i| rotation_of(&src.global_of(&sp, i))).collect();
    let dst_rot: Vec<Quat> = (0..dst.bones.len()).map(|i| rotation_of(&dst.global_of(&dp, i))).collect();
    let parent_rot = |sk: &Skeleton, rots: &[Quat], i: usize| match sk.bones[i].parent {
        Some(p) => rots[p],
        None => rotation_of(&sk.bones[i].pre),
    };
    let depth = |sk: &Skeleton, mut i: usize| {
        let mut d = 0;
        while let Some(p) = sk.bones[i].parent {
            i = p;
            d += 1;
        }
        d
    };
    // The moving root: the shallowest bone with a position track.
    let mover = clip
        .tracks
        .iter()
        .filter(|t| t.prop == TrackProp::Position)
        .filter_map(|t| src.find(&t.target))
        .filter(|&s| match_bone(dst, &src.bones[s].name).is_some())
        .min_by_key(|&s| depth(src, s));
    let mut out = Clip { name: clip.name.clone(), length: clip.length, looping: clip.looping, tracks: Vec::new(), events: clip.events.clone(), source: None };
    for t in &clip.tracks {
        let Some(s) = src.find(&t.target) else {
            // Not a bone (a node path): as it is.
            out.tracks.push(t.clone());
            continue;
        };
        let Some(d) = match_bone(dst, &t.target) else { continue };
        let l = (parent_rot(dst, &dst_rot, d).conjugate() * parent_rot(src, &src_rot, s)).normalize();
        let values: Vec<Vec4> = match t.prop {
            TrackProp::Rotation => {
                let r = (src_rot[s].conjugate() * dst_rot[d]).normalize();
                t.values
                    .iter()
                    .map(|v| {
                        let q = (l * Quat::new(v.x, v.y, v.z, v.w) * r).normalize();
                        Vec4::new(q.x, q.y, q.z, q.w)
                    })
                    .collect()
            }
            TrackProp::Position if mover == Some(s) => {
                let (st, dt) = (src.bones[s].rest.t, dst.bones[d].rest.t);
                let ratio = if st.length() > 1e-4 && dt.length() > 1e-4 { dt.length() / st.length() } else { 1.0 };
                t.values
                    .iter()
                    .map(|v| {
                        let p = dt + l.rotate(Vec3::new(v.x, v.y, v.z) - st) * ratio;
                        Vec4::new(p.x, p.y, p.z, 0.0)
                    })
                    .collect()
            }
            _ => continue,
        };
        out.tracks.push(Track { target: dst.bones[d].name.clone(), prop: t.prop, interp: t.interp, times: t.times.clone(), values });
    }
    Some(out)
}

#[cfg(test)]
mod retarget_tests {
    use super::*;

    fn bone(name: &str, parent: Option<usize>, t: Vec3, r: Quat) -> Bone {
        Bone { name: name.into(), parent, rest: Trs { t, r, s: Vec3::ONE }, inverse_bind: Mat4::IDENTITY, pre: Mat4::IDENTITY }
    }

    #[test]
    fn clips_move_other_skeletons_the_same_way_in_the_world() {
        // Source: hips 1 up, an arm along +x. Target: bigger (hips 2 up),
        // other names, and its arm bone's own axes turned (rest rotation).
        let src = Skeleton { bones: vec![bone("mixamorig:Hips", None, Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY), bone("mixamorig:LeftArm", Some(0), Vec3::new(0.2, 0.0, 0.0), Quat::IDENTITY), bone("mixamorig:LeftHand", Some(1), Vec3::new(0.5, 0.0, 0.0), Quat::IDENTITY)], map: Vec::new() };
        let turn = Quat::from_axis_angle(Vec3::Z, -std::f32::consts::FRAC_PI_2);
        let dst = Skeleton { bones: vec![bone("Hips", None, Vec3::new(0.0, 2.0, 0.0), Quat::IDENTITY), bone("Left_Arm", Some(0), Vec3::new(0.4, 0.0, 0.0), turn), bone("LeftHand", Some(1), Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY)], map: Vec::new() };
        assert_eq!(bone_key("mixamorig:Left_Arm"), "leftarm");
        assert_eq!(match_bone(&dst, "mixamorig:LeftArm"), Some(1));
        // The arm swings down 90° (about -z in the world); the hips move 0.5 forward.
        let down = Quat::from_axis_angle(Vec3::Z, -std::f32::consts::FRAC_PI_2);
        let clip = Clip {
            name: "Wave".into(),
            length: 1.0,
            looping: true,
            tracks: vec![
                Track { target: "mixamorig:LeftArm".into(), prop: TrackProp::Rotation, interp: Interp::Linear, times: vec![0.0, 1.0], values: vec![Vec4::new(0.0, 0.0, 0.0, 1.0), Vec4::new(down.x, down.y, down.z, down.w)] },
                Track { target: "mixamorig:Hips".into(), prop: TrackProp::Position, interp: Interp::Linear, times: vec![0.0, 1.0], values: vec![Vec4::new(0.0, 1.0, 0.0, 0.0), Vec4::new(0.0, 1.0, 0.5, 0.0)] },
                Track { target: "mixamorig:LeftHand".into(), prop: TrackProp::Position, interp: Interp::Linear, times: vec![0.0], values: vec![Vec4::new(9.0, 9.0, 9.0, 0.0)] },
                Track { target: "Ghost".into(), prop: TrackProp::Rotation, interp: Interp::Linear, times: vec![0.0], values: vec![Vec4::new(0.0, 0.0, 0.0, 1.0)] },
            ],
            events: Vec::new(),
            source: None,
        };
        let fit = retarget_clip(&clip, &src, &dst).unwrap();
        assert!(fit.tracks.iter().all(|t| t.target != "LeftHand"), "other bones keep their own lengths");
        assert!(fit.tracks.iter().any(|t| t.target == "Ghost"), "node tracks stay");
        let mut pose = dst.rest_pose();
        for t in &fit.tracks {
            let Some(b) = dst.find(&t.target) else { continue };
            let v = t.sample(1.0).unwrap();
            match t.prop {
                TrackProp::Rotation => pose.local[b].r = Quat::new(v.x, v.y, v.z, v.w),
                TrackProp::Position => pose.local[b].t = Vec3::new(v.x, v.y, v.z),
                _ => {}
            }
        }
        let at = |i: usize| dst.global_of(&pose, i).transform_point(Vec3::ZERO);
        // The hips moved forward twice as far (a skeleton twice as big)...
        assert!((at(0) - Vec3::new(0.0, 2.0, 1.0)).length() < 1e-4, "{:?}", at(0));
        // ...and the arm points down, like the source's, though its bone axes differ.
        let dir = (at(2) - at(1)).normalize_or_zero();
        assert!((dir - Vec3::new(0.0, -1.0, 0.0)).length() < 1e-4, "{dir:?}");
        // The same skeleton: nothing to do.
        assert!(retarget_clip(&clip, &src, &src.clone()).is_none());
    }

    #[test]
    fn a_bone_map_matches_bones_names_cannot() {
        let src = Skeleton { bones: vec![bone("mixamorig:Hips", None, Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY), bone("mixamorig:LeftArm", Some(0), Vec3::new(0.2, 0.0, 0.0), Quat::IDENTITY)], map: Vec::new() };
        let mut dst = Skeleton { bones: vec![bone("Bip01 Pelvis", None, Vec3::new(0.0, 1.0, 0.0), Quat::IDENTITY), bone("Bip01 L UpperArm", Some(0), Vec3::new(0.2, 0.0, 0.0), Quat::IDENTITY)], map: Vec::new() };
        assert_eq!(match_bone(&dst, "mixamorig:LeftArm"), None, "names alone do not match");
        let pairs = parse_bone_map("# mixamo -> this model\nmixamorig:Hips = Bip01 Pelvis\n  mixamorig:LeftArm = \"Bip01 L UpperArm\"  # arm\n\n").unwrap();
        assert_eq!(pairs.len(), 2);
        dst.set_map(&pairs).unwrap();
        assert_eq!(match_bone(&dst, "mixamorig:LeftArm"), Some(1));
        assert_eq!(match_bone(&dst, "LeftArm"), Some(1), "loose names too");
        let q = Quat::from_axis_angle(Vec3::Z, 0.5);
        let clip = Clip {
            name: "Wave".into(),
            length: 1.0,
            looping: true,
            tracks: vec![Track { target: "mixamorig:LeftArm".into(), prop: TrackProp::Rotation, interp: Interp::Linear, times: vec![0.0], values: vec![Vec4::new(q.x, q.y, q.z, q.w)] }],
            events: Vec::new(),
            source: None,
        };
        let fit = retarget_clip(&clip, &src, &dst).unwrap();
        assert_eq!(fit.tracks.len(), 1);
        assert_eq!(fit.tracks[0].target, "Bip01 L UpperArm");
        // Errors: no `=`, and a bone the model does not have.
        assert!(parse_bone_map("Hips Pelvis").unwrap_err().contains("line 1"));
        assert!(dst.set_map(&[("a".into(), "Nope".into())]).unwrap_err().contains("Nope"));
    }
}
