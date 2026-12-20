//! Particles3D nodes at run time: one `rail_fx::Emitter` per node, stepped
//! with the scene and drawn as camera-facing squares into the draw list
//! (both renderers draw them). Also the node's scene-file form.
//!
//! The node's `EmitterParams` stay the truth: scripts and the Inspector
//! change them on the node, and the emitters follow (a new `amount` resizes
//! the pool, `emitting` turning on starts a new cycle). A one-shot run turns
//! `emitting` off on the node when it ends and is reported in `finished`.

use crate::serialize::{num, read_v3, v3};
use crate::tree::{NodeId, NodeKind, SceneTree};
use rail_assets::Value;
use rail_fx::{EmitShape, Emitter, EmitterParams};
use rail_math::{Mat4, Vec3};
use rail_render::DrawList;

/// Script requests for one emitter (applied at the next step).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParticleRequest {
    /// Clear the particles and start the cycle again.
    Restart,
    /// Spawn this many at once.
    Burst(u32),
}

/// The emitters of a scene's Particles3D nodes.
#[derive(Default)]
pub struct SceneParticles {
    emitters: Vec<(NodeId, Emitter)>,
    pending: Vec<(NodeId, ParticleRequest)>,
    /// One-shot runs that ended in the last step (the node says `finished`).
    pub finished: Vec<NodeId>,
    seed: u32,
}

impl SceneParticles {
    /// Emitters for every Particles3D node in the tree.
    pub fn build(tree: &SceneTree) -> Self {
        let mut s = SceneParticles { seed: 0x5eed, ..Default::default() };
        s.add_missing(tree);
        s
    }

    /// Emitters for Particles3D nodes added since (spawned scenes).
    pub fn add_missing(&mut self, tree: &SceneTree) {
        for &id in tree.ordered() {
            let Some(NodeKind::Particles3D { params } | NodeKind::Particles2D { params }) = tree.get(id).map(|n| n.kind) else { continue };
            if self.emitters.iter().any(|(n, _)| *n == id) {
                continue;
            }
            self.seed = self.seed.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
            self.emitters.push((id, Emitter::new(&params, self.seed)));
        }
        let cap = self.emitters.len();
        self.pending.reserve(cap.saturating_sub(self.pending.capacity()));
        self.finished.reserve(cap.saturating_sub(self.finished.capacity()));
    }

    pub fn is_empty(&self) -> bool {
        self.emitters.is_empty()
    }

    /// Most particles all emitters can show at once (for draw list room).
    pub fn capacity(&self) -> usize {
        self.emitters.iter().map(|(_, e)| e.capacity()).sum()
    }

    /// Particles alive now (all emitters).
    pub fn live(&self) -> usize {
        self.emitters.iter().map(|(_, e)| e.len()).sum()
    }

    /// Particles alive on one node.
    pub fn live_of(&self, id: NodeId) -> usize {
        self.emitters.iter().find(|(n, _)| *n == id).map_or(0, |(_, e)| e.len())
    }

    /// Queue a restart or a burst for `id` (done at the next `update`).
    pub fn request(&mut self, id: NodeId, r: ParticleRequest) {
        self.pending.push((id, r));
    }

    /// Advance every emitter by `dt`. Emitters of removed nodes go away;
    /// one-shot emitters that ended turn the node's `emitting` off.
    pub fn update(&mut self, tree: &mut SceneTree, dt: f32) {
        self.finished.clear();
        self.emitters.retain(|(id, _)| matches!(tree.get(*id).map(|n| n.kind), Some(NodeKind::Particles3D { .. } | NodeKind::Particles2D { .. })));
        for i in 0..self.pending.len() {
            let (id, r) = self.pending[i];
            let Some(NodeKind::Particles3D { params } | NodeKind::Particles2D { params }) = tree.get(id).map(|n| n.kind) else { continue };
            let Some(xf) = tree.global(id) else { continue };
            if let Some((_, e)) = self.emitters.iter_mut().find(|(n, _)| *n == id) {
                match r {
                    ParticleRequest::Restart => e.restart(),
                    ParticleRequest::Burst(n) => e.burst(&params, &xf, n),
                }
            }
        }
        self.pending.clear();
        for (id, e) in &mut self.emitters {
            let Some(node) = tree.get_mut(*id) else { continue };
            let xf = *node.global();
            let (NodeKind::Particles3D { params } | NodeKind::Particles2D { params }) = &mut node.kind else { continue };
            e.fit(params);
            let (emitting, finished) = e.update(params, &xf, dt);
            params.emitting = emitting;
            if finished {
                self.finished.push(*id);
            }
        }
    }

    /// Advance for a preview (the editor's views): the tree is only read,
    /// so nothing of the scene changes. A one-shot emitter starts its next
    /// shot when the last one is gone, so it keeps showing what it does.
    /// Emitters for new Particles3D nodes are made here too.
    pub fn preview_update(&mut self, tree: &SceneTree, dt: f32) {
        self.finished.clear();
        self.emitters.retain(|(id, _)| matches!(tree.get(*id).map(|n| n.kind), Some(NodeKind::Particles3D { .. } | NodeKind::Particles2D { .. })));
        self.add_missing(tree);
        for i in 0..self.pending.len() {
            let (id, r) = self.pending[i];
            let Some(NodeKind::Particles3D { params } | NodeKind::Particles2D { params }) = tree.get(id).map(|n| n.kind) else { continue };
            let Some(xf) = tree.global(id) else { continue };
            if let Some((_, e)) = self.emitters.iter_mut().find(|(n, _)| *n == id) {
                match r {
                    ParticleRequest::Restart => e.restart(),
                    ParticleRequest::Burst(n) => e.burst(&params, &xf, n),
                }
            }
        }
        self.pending.clear();
        for (id, e) in &mut self.emitters {
            let Some(node) = tree.get(*id) else { continue };
            let (NodeKind::Particles3D { params } | NodeKind::Particles2D { params }) = node.kind else { continue };
            e.fit(&params);
            let (_, finished) = e.update(&params, node.global(), dt);
            if finished {
                e.restart();
            }
        }
    }

    /// Drop every emitter and its particles (they come back on the next
    /// `build` / `preview_update`).
    pub fn clear(&mut self) {
        self.emitters.clear();
        self.pending.clear();
        self.finished.clear();
    }

    /// Append the particles of visible nodes as squares facing the camera
    /// (`view`: the camera's view matrix; `look`: from
    /// `MeshLibrary::particle_look`, else plain solid quads). Returns how
    /// many were added.
    pub fn collect(&self, tree: &SceneTree, view: &Mat4, look: Option<rail_fx::ParticleLook>, list: &mut DrawList) -> usize {
        let inv = view.inverse();
        let right = inv.transform_vector(Vec3::X).normalize_or_zero();
        let up = inv.transform_vector(Vec3::Y).normalize_or_zero();
        let mut n = 0;
        for (id, e) in &self.emitters {
            let Some(node) = tree.get(*id) else { continue };
            let NodeKind::Particles3D { params } = &node.kind else { continue };
            if node.visible_in_tree() {
                n += e.draw(params, node.global(), right, up, look, list);
            }
        }
        n
    }

    /// Append the particles of visible Particles2D nodes as sprites for the
    /// 2D renderer (`dot`: the round image soft particles use).
    pub fn collect_2d(&self, tree: &SceneTree, dot: Option<rail_render::TextureHandle>, list: &mut rail_render::SpriteList) -> usize {
        let mut n = 0;
        for (id, e) in &self.emitters {
            let Some(node) = tree.get(*id) else { continue };
            let NodeKind::Particles2D { params } = &node.kind else { continue };
            if node.visible_in_tree() {
                let z = node.global().transform_point(Vec3::ZERO).z.clamp(i16::MIN as f32, i16::MAX as f32) as i16;
                n += e.sprites_2d(params, node.global(), dot, z, list);
            }
        }
        n
    }
}

/// A new CPUParticles2D's settings: pixels, falling down the screen.
pub fn default_params_2d() -> EmitterParams {
    EmitterParams {
        amount: 32,
        direction: Vec3::new(0.0, -1.0, 0.0),
        spread: 30.0,
        speed_min: 60.0,
        speed_max: 120.0,
        gravity: Vec3::new(0.0, 98.0, 0.0),
        size: 10.0,
        size_end: 3.0,
        opacity_end: 0.0,
        soft: true,
        shape: EmitShape::Point,
        ..EmitterParams::default()
    }
}

fn shape_name(s: &EmitShape) -> &'static str {
    match s {
        EmitShape::Point => "Point",
        EmitShape::Sphere { .. } => "Sphere",
        EmitShape::Box { .. } => "Box",
        EmitShape::Ring { .. } => "Ring",
    }
}

/// `Particles3D(..)` for a scene file: only what differs from a new node.
pub(crate) fn params_to_value(p: &EmitterParams) -> Value {
    params_to_value_as(p, "Particles3D", &EmitterParams::default())
}

/// Particles of `kind` (Particles3D / Particles2D) against its defaults.
pub(crate) fn params_to_value_as(p: &EmitterParams, kind: &str, d: &EmitterParams) -> Value {
    let d = *d;
    let mut f: Vec<(&str, Value)> = Vec::new();
    if p.emitting != d.emitting {
        f.push(("emitting", Value::Bool(p.emitting)));
    }
    f.push(("amount", Value::num(p.amount)));
    f.push(("lifetime", Value::num(p.lifetime)));
    if p.one_shot {
        f.push(("one_shot", Value::Bool(true)));
    }
    let nums = [
        ("explosiveness", p.explosiveness, d.explosiveness),
        ("randomness", p.randomness, d.randomness),
        ("spread", p.spread, d.spread),
        ("speed_min", p.speed_min, d.speed_min),
        ("speed_max", p.speed_max, d.speed_max),
        ("damping", p.damping, d.damping),
        ("size", p.size, d.size),
        ("size_end", p.size_end, d.size_end),
        ("opacity", p.opacity, d.opacity),
        ("opacity_end", p.opacity_end, d.opacity_end),
    ];
    for (k, v, dv) in nums {
        if v != dv {
            f.push((k, Value::num(v)));
        }
    }
    let shape = match p.shape {
        EmitShape::Point => None,
        EmitShape::Sphere { radius } | EmitShape::Ring { radius } => Some(Value::st(shape_name(&p.shape), vec![("radius", Value::num(radius))])),
        EmitShape::Box { half } => Some(Value::st("Box", vec![("half", v3(half))])),
    };
    if let Some(s) = shape {
        f.push(("shape", s));
    }
    let vecs = [("direction", p.direction, d.direction), ("gravity", p.gravity, d.gravity), ("color", p.color, d.color), ("color_end", p.color_end, d.color_end)];
    for (k, v, dv) in vecs {
        if v != dv {
            f.push((k, v3(v)));
        }
    }
    if p.soft != d.soft {
        f.push(("soft", Value::Bool(p.soft)));
    }
    if p.size_curve != d.size_curve {
        f.push(("size_curve", Value::tup(&p.size_curve)));
    }
    if p.use_gradient {
        f.push(("use_gradient", Value::Bool(true)));
    }
    if p.use_gradient || p.gradient != d.gradient {
        let ch = |c: u32, s: u32| ((c >> s) & 0xff) as f32 / 255.0;
        f.push(("gradient", Value::List(p.gradient.iter().map(|c| Value::tup(&[ch(*c, 16), ch(*c, 8), ch(*c, 0), ch(*c, 24)])).collect())));
    }
    if p.local_coords {
        f.push(("local_coords", Value::Bool(true)));
    }
    Value::st(kind, f)
}

/// Read `Particles3D(..)` (missing fields: a new node's values).
pub(crate) fn params_from_value(v: &Value) -> Result<EmitterParams, String> {
    params_from_value_with(v, &EmitterParams::default())
}

/// Read particles with `d` for what is not written.
pub(crate) fn params_from_value_with(v: &Value, d: &EmitterParams) -> Result<EmitterParams, String> {
    let d = *d;
    let f = |k: &str| v.get(k);
    let flag = |k: &str, def: bool| f(k).and_then(|b| b.as_bool()).unwrap_or(def);
    let field = |k: &str, def: f32| num(f(k), def).map_err(|e| format!("Particles3D {k}: {e}"));
    let vec = |k: &str, def: Vec3| read_v3(f(k), def).map_err(|e| format!("Particles3D {k}: {e}"));
    let shape = match f("shape") {
        None => EmitShape::Point,
        Some(s) => {
            let g = |k: &str| s.get(k);
            match s.name().unwrap_or("") {
                "Point" => EmitShape::Point,
                "Sphere" => EmitShape::Sphere { radius: num(g("radius"), 0.5)? },
                "Ring" => EmitShape::Ring { radius: num(g("radius"), 0.5)? },
                "Box" => EmitShape::Box { half: read_v3(g("half"), Vec3::splat(0.5))? },
                other => return Err(format!("Particles3D: unknown shape '{other}' (Point, Sphere, Box or Ring)")),
            }
        }
    };
    let amount = match f("amount") {
        None => d.amount,
        Some(a) => a.as_f32().ok_or("Particles3D amount: expected a number")?.max(1.0) as u32,
    };
    Ok(EmitterParams {
        emitting: flag("emitting", d.emitting),
        amount,
        lifetime: field("lifetime", d.lifetime)?,
        one_shot: flag("one_shot", d.one_shot),
        explosiveness: field("explosiveness", d.explosiveness)?,
        randomness: field("randomness", d.randomness)?,
        shape,
        direction: vec("direction", d.direction)?,
        spread: field("spread", d.spread)?,
        speed_min: field("speed_min", d.speed_min)?,
        speed_max: field("speed_max", d.speed_max)?,
        gravity: vec("gravity", d.gravity)?,
        damping: field("damping", d.damping)?,
        size: field("size", d.size)?,
        size_end: field("size_end", d.size_end)?,
        color: vec("color", d.color)?,
        color_end: vec("color_end", d.color_end)?,
        opacity: field("opacity", d.opacity)?,
        opacity_end: field("opacity_end", d.opacity_end)?,
        soft: flag("soft", d.soft),
        local_coords: flag("local_coords", d.local_coords),
        size_curve: match f("size_curve") {
            Some(c) => c.floats::<4>().ok_or("Particles size_curve: four numbers, like (1, 1.5, 1, 0)")?,
            None => d.size_curve,
        },
        gradient: match f("gradient") {
            Some(Value::List(stops)) if stops.len() == 4 => {
                let mut g = [0u32; 4];
                for (i, s) in stops.iter().enumerate() {
                    let c = s.floats::<4>().ok_or("Particles gradient: four colors (r, g, b, a)")?;
                    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
                    g[i] = b(c[3]) << 24 | b(c[0]) << 16 | b(c[1]) << 8 | b(c[2]);
                }
                g
            }
            Some(_) => return Err("Particles gradient: a list of four colors (r, g, b, a)".into()),
            None => d.gradient,
        },
        use_gradient: flag("use_gradient", d.use_gradient),
    }
    .sanitized())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_curves_and_gradients_round_trip() {
        let p = EmitterParams { size_curve: [0.5, 2.0, 1.0, 0.0], use_gradient: true, gradient: [0xffff_0000, 0xff00_ff00, 0x8000_00ff, 0x0000_0000], ..EmitterParams::default() };
        let v = params_to_value(&p);
        let back = params_from_value(&v).unwrap();
        assert_eq!((back.size_curve, back.use_gradient), (p.size_curve, true));
        for (a, b) in back.gradient.iter().zip(p.gradient.iter()) {
            assert_eq!(a, b);
        }
        let plain = params_to_value(&EmitterParams::default());
        let text = rail_assets::to_ron(&plain);
        assert!(!text.contains("size_curve") && !text.contains("gradient"), "defaults are not written: {text}");
    }
    use crate::tree::Transform;
    use rail_render::DrawCmd;

    fn tree_with(params: EmitterParams) -> (SceneTree, NodeId) {
        let mut t = SceneTree::new(16);
        let r = t.root();
        let id = t.add(r, "sparks", NodeKind::Particles3D { params }, Transform::IDENTITY).unwrap();
        t.update_transforms();
        (t, id)
    }

    #[test]
    fn nodes_emit_draw_and_hide() {
        let (mut t, id) = tree_with(EmitterParams { amount: 16, explosiveness: 1.0, ..Default::default() });
        let mut s = SceneParticles::build(&t);
        assert_eq!(s.capacity(), 16);
        s.update(&mut t, 1.0 / 60.0);
        assert_eq!(s.live_of(id), 16);
        let mut list = DrawList::with_capacity(64);
        assert_eq!(s.collect(&t, &Mat4::IDENTITY, None, &mut list), 16);
        assert!(list.cmds().iter().all(|c| matches!(c, DrawCmd::Quad { .. })));
        t.set_visible(id, false);
        t.update_transforms();
        list.clear();
        assert_eq!(s.collect(&t, &Mat4::IDENTITY, None, &mut list), 0);
    }

    #[test]
    fn one_shot_turns_the_node_off_and_reports_finished() {
        let (mut t, id) = tree_with(EmitterParams { amount: 4, lifetime: 0.2, one_shot: true, explosiveness: 1.0, ..Default::default() });
        let mut s = SceneParticles::build(&t);
        let mut done = false;
        for _ in 0..60 {
            s.update(&mut t, 1.0 / 60.0);
            done |= s.finished.contains(&id);
        }
        assert!(done);
        let Some(NodeKind::Particles3D { params } | NodeKind::Particles2D { params }) = t.get(id).map(|n| n.kind) else { panic!() };
        assert!(!params.emitting);
        // A script turns it back on: a new shot.
        if let Some(NodeKind::Particles3D { params } | NodeKind::Particles2D { params }) = t.get_mut(id).map(|n| &mut n.kind) {
            params.emitting = true;
        }
        s.update(&mut t, 1.0 / 60.0);
        assert_eq!(s.live_of(id), 4);
    }

    #[test]
    fn requests_amount_changes_and_removed_nodes() {
        let (mut t, id) = tree_with(EmitterParams { emitting: false, amount: 10, ..Default::default() });
        let mut s = SceneParticles::build(&t);
        s.request(id, ParticleRequest::Burst(6));
        s.update(&mut t, 1.0 / 60.0);
        assert_eq!(s.live_of(id), 6);
        s.request(id, ParticleRequest::Restart);
        s.update(&mut t, 1.0 / 60.0);
        assert_eq!(s.live_of(id), 0);
        if let Some(NodeKind::Particles3D { params } | NodeKind::Particles2D { params }) = t.get_mut(id).map(|n| &mut n.kind) {
            params.amount = 100;
        }
        s.update(&mut t, 1.0 / 60.0);
        assert_eq!(s.capacity(), 100);
        t.remove(id);
        s.update(&mut t, 1.0 / 60.0);
        assert!(s.is_empty());
    }

    #[test]
    fn previews_leave_the_tree_alone_and_repeat_one_shots() {
        let (t, id) = tree_with(EmitterParams { amount: 4, lifetime: 0.2, one_shot: true, explosiveness: 1.0, ..Default::default() });
        let mut s = SceneParticles::default();
        s.preview_update(&t, 1.0 / 60.0);
        assert_eq!(s.live_of(id), 4, "new nodes get emitters");
        let mut shots = 0;
        let mut was = 4;
        for _ in 0..120 {
            s.preview_update(&t, 1.0 / 60.0);
            let now = s.live_of(id);
            if now > was {
                shots += 1;
            }
            was = now;
        }
        assert!(shots >= 2, "{shots}");
        let Some(NodeKind::Particles3D { params } | NodeKind::Particles2D { params }) = t.get(id).map(|n| n.kind) else { panic!() };
        assert!(params.emitting, "the scene is not changed");
    }

    #[test]
    fn scene_file_round_trip_keeps_only_changes() {
        let p = EmitterParams {
            amount: 200,
            lifetime: 2.5,
            one_shot: true,
            shape: EmitShape::Box { half: Vec3::new(1.0, 0.1, 2.0) },
            color: Vec3::new(1.0, 0.5, 0.1),
            gravity: Vec3::ZERO,
            local_coords: true,
            opacity_end: 0.25,
            soft: false,
            ..Default::default()
        };
        let v = params_to_value(&p);
        let text = rail_assets::to_ron(&v);
        assert!(!text.contains("spread"), "{text}");
        assert_eq!(params_from_value(&rail_assets::parse_ron(&text).unwrap()).unwrap(), p);
        let ring = rail_assets::parse_ron("Particles3D(shape: Ring(radius: 2), amount: 0, lifetime: -3)").unwrap();
        let q = params_from_value(&ring).unwrap();
        assert_eq!(q.shape, EmitShape::Ring { radius: 2.0 });
        assert_eq!(q.amount, 1);
        assert!(q.lifetime > 0.0);
        assert!(params_from_value(&rail_assets::parse_ron("Particles3D(shape: Cone)").unwrap()).is_err());
        // The look is made once per library and mesh store.
        let mut lib = crate::MeshLibrary::new(".");
        let mut store = rail_render::MeshStore::new();
        let a = lib.particle_look(&mut store);
        assert_eq!(lib.particle_look(&mut store), a);
        assert_eq!(store.len(), 1);
        assert!(lib.textures().get(a.soft_dot.unwrap()).is_some());
        let mut other = rail_render::MeshStore::new();
        other.add(rail_render::Mesh::cuboid(Vec3::ONE, Vec3::ONE));
        other.add(rail_render::Mesh::cuboid(Vec3::ONE, Vec3::ONE));
        let b = lib.particle_look(&mut other);
        assert_eq!(b.soft_dot, a.soft_dot, "one texture");
        assert!(other.get(b.square).is_some_and(|m| m.vertices.len() == 4));
    }
}
