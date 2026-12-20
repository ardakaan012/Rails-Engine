//! Collision on the scene tree, shared by scripts (`move_and_collide`,
//! `move_and_slide`, `raycast`) and the runtime (area enter/exit, the
//! physics): shapes as they are (boxes turn with their node, spheres,
//! capsules; rail_physics::geom), and static Mesh shapes as their real
//! triangles (`MeshCollider`, built by the runtime). 2D shapes lie in the
//! XY plane; boxes get a small depth so they overlap there. The `*_box`
//! functions give world bounding boxes (editor, quick tests).

use crate::tree::{NodeId, NodeKind, SceneTree, Shape};
use rail_math::{Quat, Vec3};
pub use rail_physics::geom::{contact, ray_placed, ray_triangle, Contact, Geom, Manifold, Placed};
pub use rail_physics::shapes::Aabb as Aabb3;
pub use rail_physics::trimesh::TriMesh;
use std::sync::Arc;

/// A static body's Mesh shape: the body and its world-space triangles.
pub type MeshCollider = (NodeId, Arc<TriMesh>);

/// An axis-aligned box: (min, max).
pub type Aabb = (Vec3, Vec3);

/// Depth given to 2D shapes (pixels), so boxes in the same plane overlap.
const FLAT_DEPTH: f32 = 1.0;

/// World box of the local box `lo..hi` of node `n`.
pub fn world_box(tree: &SceneTree, n: NodeId, lo: Vec3, hi: Vec3) -> Option<Aabb> {
    let m = tree.global(n)?;
    let mut a = Vec3::splat(f32::MAX);
    let mut b = Vec3::splat(f32::MIN);
    for i in 0..8 {
        let c = Vec3::new(if i & 1 == 0 { lo.x } else { hi.x }, if i & 2 == 0 { lo.y } else { hi.y }, if i & 4 == 0 { lo.z } else { hi.z });
        let p = m.transform_point(c);
        a = Vec3::new(a.x.min(p.x), a.y.min(p.y), a.z.min(p.z));
        b = Vec3::new(b.x.max(p.x), b.y.max(p.y), b.z.max(p.z));
    }
    Some((a, b))
}

pub fn overlaps(a: Aabb, b: Aabb) -> bool {
    a.0.x < b.1.x && a.1.x > b.0.x && a.0.y < b.1.y && a.1.y > b.0.y && a.0.z < b.1.z && a.1.z > b.0.z
}

/// The body (or area) a collision shape belongs to: its parent.
pub fn owner_of(tree: &SceneTree, shape: NodeId) -> Option<NodeId> {
    tree.get(shape)?.parent()
}

/// Collision layer of a body node (all layers for anything else).
pub fn layer_of(tree: &SceneTree, n: NodeId) -> u32 {
    match tree.get(n).map(|x| x.kind) {
        Some(NodeKind::StaticBody { body } | NodeKind::RigidBody { body } | NodeKind::KinematicBody { body }) => body.layer,
        _ => u32::MAX,
    }
}

/// Collision mask of a body node (all layers for anything else).
pub fn mask_of(tree: &SceneTree, n: NodeId) -> u32 {
    match tree.get(n).map(|x| x.kind) {
        Some(NodeKind::StaticBody { body } | NodeKind::RigidBody { body } | NodeKind::KinematicBody { body }) => body.mask,
        Some(NodeKind::Area { mask, .. } | NodeKind::Area2D { mask, .. }) => mask,
        _ => u32::MAX,
    }
}

pub fn is_area(kind: &NodeKind) -> bool {
    matches!(kind, NodeKind::Area { .. } | NodeKind::Area2D { .. })
}

/// World box of an enabled, visible collision shape node.
pub fn shape_box(tree: &SceneTree, n: NodeId) -> Option<Aabb> {
    let node = tree.get(n)?;
    let NodeKind::CollisionShape { shape, flat, disabled: false } = node.kind else { return None };
    if !node.visible_in_tree() {
        return None;
    }
    let (mut lo, mut hi) = shape.bounds()?;
    if flat {
        lo.z = -FLAT_DEPTH;
        hi.z = FLAT_DEPTH;
    }
    world_box(tree, n, lo, hi)
}

/// World box of an area node's own size (Area: box, Area2D: rectangle).
pub fn area_box(tree: &SceneTree, n: NodeId) -> Option<Aabb> {
    let node = tree.get(n)?;
    if !node.visible_in_tree() {
        return None;
    }
    match node.kind {
        NodeKind::Area { half, .. } => world_box(tree, n, -half, half),
        NodeKind::Area2D { half, .. } => world_box(tree, n, Vec3::new(-half.x, -half.y, -FLAT_DEPTH), Vec3::new(half.x, half.y, FLAT_DEPTH)),
        _ => None,
    }
}

/// Boxes of a body or area: its CollisionShape children (and, for an area,
/// its own size).
pub fn boxes_of(tree: &SceneTree, n: NodeId) -> Vec<Aabb> {
    let mut out: Vec<Aabb> = tree.children(n).filter_map(|c| shape_box(tree, c)).collect();
    out.extend(area_box(tree, n));
    out
}

/// World position, rotation and scale of a node (rotation and scale from
/// its parent chain; exact for uniform scales).
pub fn world_trs(tree: &SceneTree, id: NodeId) -> (Vec3, Quat, Vec3) {
    let pos = tree.global(id).map(|g| g.transform_point(Vec3::ZERO)).unwrap_or(Vec3::ZERO);
    let mut rot = Quat::IDENTITY;
    let mut scale = Vec3::ONE;
    let mut cur = Some(id);
    while let Some(n) = cur {
        let Some(node) = tree.get(n) else { break };
        let t = node.local();
        rot = t.rot * rot;
        scale = scale.mul_elem(t.scale);
        cur = node.parent();
    }
    (pos, rot.normalize(), scale)
}

/// A scene shape at world scale `scale`. `flat`: a 2D shape (boxes get
/// a small depth). Mesh shapes: None (they are triangles: `MeshCollider`).
pub fn geom_of(shape: &Shape, scale: Vec3, flat: bool) -> Option<Geom> {
    let s = scale.abs();
    Some(match *shape {
        Shape::Box { half } => {
            let h = half.mul_elem(s).abs().max(Vec3::splat(0.005));
            Geom::Box { half: if flat { Vec3::new(h.x, h.y, FLAT_DEPTH) } else { h } }
        }
        Shape::Sphere { radius } => Geom::Sphere { r: (radius * if flat { s.x.max(s.y) } else { s.x.max(s.y).max(s.z) }).max(0.005) },
        Shape::Capsule { radius, height } => Geom::capsule((radius * if flat { s.x } else { s.x.max(s.z) }).max(0.005), height * s.y),
        Shape::Mesh => return None,
    })
}

/// An enabled, visible collision shape node, placed in the world.
pub fn placed_shape(tree: &SceneTree, n: NodeId) -> Option<Placed> {
    let node = tree.get(n)?;
    let NodeKind::CollisionShape { shape, flat, disabled: false } = node.kind else { return None };
    if !node.visible_in_tree() {
        return None;
    }
    let (pos, rot, scale) = world_trs(tree, n);
    Some(Placed::new(geom_of(&shape, scale, flat)?, pos, rot))
}

/// An area's own size (Area: box, Area2D: rectangle), placed in the world.
pub fn area_shape(tree: &SceneTree, n: NodeId) -> Option<Placed> {
    let node = tree.get(n)?;
    if !node.visible_in_tree() {
        return None;
    }
    let (pos, rot, scale) = world_trs(tree, n);
    let half = match node.kind {
        NodeKind::Area { half, .. } => half.mul_elem(scale).abs(),
        NodeKind::Area2D { half, .. } => Vec3::new((half.x * scale.x).abs(), (half.y * scale.y).abs(), FLAT_DEPTH),
        _ => return None,
    };
    Some(Placed::new(Geom::Box { half: half.max(Vec3::splat(0.005)) }, pos, rot))
}

/// Shapes of a body or area: its CollisionShape children (and, for an
/// area, its own size).
pub fn shapes_of(tree: &SceneTree, n: NodeId) -> Vec<Placed> {
    let mut out: Vec<Placed> = tree.children(n).filter_map(|c| placed_shape(tree, c)).collect();
    out.extend(area_shape(tree, n));
    out
}

/// Do two shapes overlap (touching is not overlapping)?
pub fn shapes_overlap(a: &Placed, b: &Placed) -> bool {
    let mut m = Manifold::default();
    contact(a, b, &mut m) && m.deepest().is_some_and(|c| c.depth > 1e-4)
}

/// Bodies whose shapes overlap the area `area` and are on a layer it
/// watches. `meshes`: static bodies' triangles (empty: Mesh shapes are not seen).
pub fn bodies_in_area_with(tree: &SceneTree, area: NodeId, meshes: &[MeshCollider]) -> Vec<NodeId> {
    let mine = shapes_of(tree, area);
    if mine.is_empty() {
        return Vec::new();
    }
    let mask = mask_of(tree, area);
    let mut out = Vec::new();
    let mut m = Manifold::default();
    for &id in tree.ordered() {
        let Some(node) = tree.get(id) else { continue };
        let is_body = matches!(node.kind, NodeKind::StaticBody { .. } | NodeKind::RigidBody { .. } | NodeKind::KinematicBody { .. });
        if !is_body || mask & layer_of(tree, id) == 0 {
            continue;
        }
        let theirs = shapes_of(tree, id);
        let hit = theirs.iter().any(|b| mine.iter().any(|a| shapes_overlap(a, b)))
            || meshes.iter().filter(|(b, _)| *b == id).any(|(_, tm)| mine.iter().any(|a| tm.contacts(a, &mut m)));
        if hit {
            out.push(id);
        }
    }
    out
}

/// `bodies_in_area_with`, without Mesh shapes.
pub fn bodies_in_area(tree: &SceneTree, area: NodeId) -> Vec<NodeId> {
    bodies_in_area_with(tree, area, &[])
}

/// World-space triangles of the meshes under a static body (its Mesh
/// shape), front faces kept for mirrored nodes.
pub fn mesh_triangles(tree: &SceneTree, meshes: &rail_render::MeshStore, body: NodeId) -> Vec<[Vec3; 3]> {
    let mut out = Vec::new();
    for m in tree.children(body) {
        let Some(node) = tree.get(m) else { continue };
        let NodeKind::MeshInstance { mesh, .. } = node.kind else { continue };
        let (Some(mesh), Some(g)) = (meshes.get(mesh), tree.global(m)) else { continue };
        // A mirroring scale turns the triangles over: keep their front.
        let (_, _, scale) = world_trs(tree, m);
        let mirrored = scale.x * scale.y * scale.z < 0.0;
        let at = |i: u32| mesh.vertices.get(i as usize).map(|v| g.transform_point(v.pos));
        for t in mesh.indices.chunks_exact(3) {
            if let (Some(a), Some(b), Some(c)) = (at(t[0]), at(t[1]), at(t[2])) {
                out.push(if mirrored { [a, c, b] } else { [a, b, c] });
            }
        }
    }
    out
}


/// The Mesh shapes of every static body in the tree, as the runtime builds
/// them (for tools that need them without a running game: the editor).
pub fn static_mesh_colliders(tree: &SceneTree, meshes: &rail_render::MeshStore) -> Vec<MeshCollider> {
    let mut out = Vec::new();
    for (id, node) in tree.iter() {
        if !matches!(node.kind, NodeKind::StaticBody { body } if !body.flat) {
            continue;
        }
        let has_mesh = tree.children(id).any(|c| matches!(tree.get(c).map(|n| n.kind), Some(NodeKind::CollisionShape { shape: Shape::Mesh, disabled: false, .. })));
        if has_mesh {
            let tris = mesh_triangles(tree, meshes, id);
            if !tris.is_empty() {
                out.push((id, Arc::new(TriMesh::new(tris))));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{Body, Shape, Transform};

    #[test]
    fn areas_see_bodies_on_their_layers() {
        let mut t = SceneTree::new(32);
        let r = t.root();
        let area = t.add(r, "area", NodeKind::Area { half: Vec3::splat(1.0), mask: 0b10 }, Transform::IDENTITY).unwrap();
        let shape = |t: &mut SceneTree, parent: NodeId| {
            t.add(parent, "s", NodeKind::CollisionShape { shape: Shape::Box { half: Vec3::splat(0.5) }, flat: false, disabled: false }, Transform::IDENTITY).unwrap();
        };
        let near = t.add(r, "near", NodeKind::RigidBody { body: Body { layer: 0b10, ..Body::DEFAULT } }, Transform::from_pos(Vec3::new(1.2, 0.0, 0.0))).unwrap();
        shape(&mut t, near);
        let other_layer = t.add(r, "other", NodeKind::RigidBody { body: Body::DEFAULT }, Transform::IDENTITY).unwrap();
        shape(&mut t, other_layer);
        let far = t.add(r, "far", NodeKind::KinematicBody { body: Body { layer: 0b10, ..Body::DEFAULT } }, Transform::from_pos(Vec3::new(5.0, 0.0, 0.0))).unwrap();
        shape(&mut t, far);
        t.update_transforms();
        assert_eq!(bodies_in_area(&t, area), vec![near]);
        // 2D: rectangles in the same plane overlap.
        let a2 = t.add(r, "a2", NodeKind::Area2D { half: rail_math::Vec2::new(10.0, 10.0), mask: u32::MAX }, Transform::from_pos(Vec3::new(100.0, 100.0, 0.0))).unwrap();
        let b2 = t.add(r, "b2", NodeKind::KinematicBody { body: Body::DEFAULT_2D }, Transform::from_pos(Vec3::new(105.0, 100.0, 0.0))).unwrap();
        t.add(b2, "s2", NodeKind::CollisionShape { shape: Shape::Box { half: Vec3::new(4.0, 4.0, 0.0) }, flat: true, disabled: false }, Transform::IDENTITY).unwrap();
        t.update_transforms();
        assert_eq!(bodies_in_area(&t, a2), vec![b2]);
    }

    #[test]
    fn areas_see_shapes_as_they_are() {
        let mut t = SceneTree::new(32);
        let r = t.root();
        let area = t.add(r, "area", NodeKind::Area { half: Vec3::splat(1.0), mask: u32::MAX }, Transform::IDENTITY).unwrap();
        // A ball whose box would reach the area's corner, but the ball does not.
        let ball = t.add(r, "ball", NodeKind::RigidBody { body: Body::DEFAULT }, Transform::from_pos(Vec3::new(1.6, 1.6, 0.0))).unwrap();
        t.add(ball, "s", NodeKind::CollisionShape { shape: Shape::Sphere { radius: 0.8 }, flat: false, disabled: false }, Transform::IDENTITY).unwrap();
        t.update_transforms();
        assert!(bodies_in_area(&t, area).is_empty(), "a sphere is round");
        t.set_local(ball, Transform::from_pos(Vec3::new(1.4, 1.4, 0.0)));
        t.update_transforms();
        assert_eq!(bodies_in_area(&t, area), vec![ball]);
        // A turned box: its corner reaches in.
        t.set_local(ball, Transform::from_pos(Vec3::new(5.0, 0.0, 0.0)));
        let turned = t.add(r, "turned", NodeKind::StaticBody { body: Body::DEFAULT }, Transform { pos: Vec3::new(1.65, 0.0, 0.0), rot: Quat::from_axis_angle(Vec3::Y, std::f32::consts::FRAC_PI_4), scale: Vec3::ONE }).unwrap();
        t.add(turned, "s", NodeKind::CollisionShape { shape: Shape::Box { half: Vec3::splat(0.5) }, flat: false, disabled: false }, Transform::IDENTITY).unwrap();
        t.update_transforms();
        assert_eq!(bodies_in_area(&t, area), vec![turned]);
        // A static mesh body: seen through its triangles.
        let ground = t.add(r, "ground", NodeKind::StaticBody { body: Body::DEFAULT }, Transform::IDENTITY).unwrap();
        let tri = TriMesh::new(vec![[Vec3::new(-5.0, -0.9, 5.0), Vec3::new(5.0, -0.9, 5.0), Vec3::new(0.0, -0.9, -5.0)]]);
        assert_eq!(bodies_in_area_with(&t, area, &[(ground, Arc::new(tri))]), vec![turned, ground]);
    }
}
