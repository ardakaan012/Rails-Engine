//! Editing a Path3D's points in the 3D view: find the point under the
//! mouse, drag it (along the ground, or up and down), add and remove points.

use crate::scene::EditScene;
use crate::viewport::Projector;
use rail_math::Vec3;
use rail_scene::path::{parse_points, points_text};
use rail_scene::{NodeId, NodeKind};

/// How near (view pixels) the mouse must be to grab a point.
pub const GRAB_PX: f32 = 9.0;

impl EditScene {
    /// The points of a Path3D in the world.
    pub fn path_points_world(&self, id: NodeId) -> Vec<Vec3> {
        if !matches!(self.kind_of(id), Some(NodeKind::Path3D { .. })) {
            return Vec::new();
        }
        let g = self.global(id);
        parse_points(self.tree.text(id)).iter().map(|p| g.transform_point(*p)).collect()
    }

    /// The point of Path3D `id` nearest to view position (u, v), if near enough.
    pub fn path_point_at(&self, id: NodeId, pr: &Projector, at: (f32, f32)) -> Option<usize> {
        self.path_points_world(id)
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                let (s, _) = pr.segment(*p, *p)?;
                let d = ((s.0 - at.0).powi(2) + (s.1 - at.1).powi(2)).sqrt();
                (d <= GRAB_PX).then_some((i, d))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// Put point `i` of Path3D `id` at a world position (one undo step per `key`).
    pub fn move_path_point(&mut self, id: NodeId, i: usize, world: Vec3, key: u64) {
        let mut pts = parse_points(self.tree.text(id));
        let Some(p) = pts.get_mut(i) else { return };
        *p = self.global(id).inverse().transform_point(world);
        self.set_text(id, &points_text(&pts), key);
    }

    /// Add a point at a world position: after the end of the path, or
    /// between the two neighbors it is nearest to. Returns its index.
    pub fn add_path_point(&mut self, id: NodeId, world: Vec3, key: u64) -> Option<usize> {
        if !matches!(self.kind_of(id), Some(NodeKind::Path3D { .. })) {
            return None;
        }
        let mut pts = parse_points(self.tree.text(id));
        let p = self.global(id).inverse().transform_point(world);
        // Between two points when it is near that segment, else at the end.
        let mut at = pts.len();
        let mut best = f32::MAX;
        for k in 0..pts.len().saturating_sub(1) {
            let (a, b) = (pts[k], pts[k + 1]);
            let ab = b - a;
            let t = ((p - a).dot(ab) / ab.length_sq().max(1e-8)).clamp(0.0, 1.0);
            let d = (a + ab * t - p).length();
            if t > 0.0 && t < 1.0 && d < best {
                best = d;
                at = k + 1;
            }
        }
        if best > 1.0 {
            at = pts.len();
        }
        pts.insert(at, p);
        self.set_text(id, &points_text(&pts), key);
        Some(at)
    }

    /// Remove point `i` of Path3D `id`.
    pub fn remove_path_point(&mut self, id: NodeId, i: usize, key: u64) {
        let mut pts = parse_points(self.tree.text(id));
        if i < pts.len() {
            pts.remove(i);
            self.set_text(id, &points_text(&pts), key);
        }
    }
}

/// Where a ray meets the plane through `p` facing `n` (None: parallel or behind).
pub fn ray_plane(o: Vec3, d: Vec3, p: Vec3, n: Vec3) -> Option<Vec3> {
    let den = d.dot(n);
    if den.abs() < 1e-6 {
        return None;
    }
    let t = (p - o).dot(n) / den;
    (t > 0.0).then(|| o + d * t)
}

/// Where a dragged point goes for a mouse ray: along the flat ground
/// through it, or (`vertical`) straight up and down on a plane facing the
/// camera. `snap`: to 0.1 m.
pub fn drag_point(o: Vec3, d: Vec3, from: Vec3, vertical: bool, snap: bool) -> Option<Vec3> {
    let mut p = if vertical {
        let n = Vec3::new(d.x, 0.0, d.z).normalize_or_zero();
        let n = if n == Vec3::ZERO { Vec3::Z } else { n };
        let hit = ray_plane(o, d, from, n)?;
        Vec3::new(from.x, hit.y, from.z)
    } else {
        ray_plane(o, d, from, Vec3::Y)?
    };
    if snap {
        p = Vec3::new((p.x * 10.0).round() / 10.0, (p.y * 10.0).round() / 10.0, (p.z * 10.0).round() / 10.0);
    }
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nodes::NewNode;
    use crate::scene::SceneTemplate;

    #[test]
    fn path_points_are_found_moved_added_and_removed() {
        let mut s = EditScene::new(SceneTemplate::ThreeD, std::env::temp_dir());
        let root = s.root;
        let p = s.add_node(root, NewNode::Path3D).unwrap();
        let k = s.fresh_key();
        s.set_text(p, "0 0 0\n4 0 0\n8 0 0", k);
        s.end_change();
        let k = s.fresh_key();
        s.set_local(p, rail_scene::Transform::from_pos(Vec3::new(0.0, 1.0, 0.0)), k);
        s.end_change();
        assert_eq!(s.path_points_world(p)[1], Vec3::new(4.0, 1.0, 0.0));
        // Seen from above: the middle point is under the mouse.
        let cam = crate::viewport::OrbitCamera { target: Vec3::new(4.0, 0.0, 0.0), yaw: 0.0, pitch: -1.5, distance: 20.0, ..Default::default() };
        let pr = Projector::new(&cam, 400.0, 300.0);
        let (scr, _) = pr.segment(Vec3::new(4.0, 1.0, 0.0), Vec3::new(4.0, 1.0, 0.0)).unwrap();
        assert_eq!(s.path_point_at(p, &pr, (scr.0 + 3.0, scr.1)), Some(1));
        assert_eq!(s.path_point_at(p, &pr, (scr.0 + 60.0, scr.1 + 60.0)), None);
        // Dragged along the ground: the point moves in the node's own space.
        let (o, d) = cam.ray(scr.0 + 20.0, scr.1, 400.0, 300.0);
        let to = drag_point(o, d, Vec3::new(4.0, 1.0, 0.0), false, true).unwrap();
        assert_eq!(to.y, 1.0);
        let k = s.fresh_key();
        s.move_path_point(p, 1, to, k);
        s.move_path_point(p, 1, to + Vec3::new(0.0, 0.0, 1.0), k);
        s.end_change();
        let pts = rail_scene::path::parse_points(s.tree.text(p));
        assert!((pts[1] - (to + Vec3::new(0.0, -1.0, 1.0))).length() < 1e-3, "{pts:?}");
        s.undo();
        assert_eq!(rail_scene::path::parse_points(s.tree.text(p))[1], Vec3::new(4.0, 0.0, 0.0), "one undo step for the drag");
        // Up and down.
        let up = drag_point(o, d, Vec3::new(4.0, 1.0, 0.0), true, false).unwrap();
        assert_eq!((up.x, up.z), (4.0, 0.0));
        // Added near a segment: between its points; far away: at the end.
        let k = s.fresh_key();
        assert_eq!(s.add_path_point(p, Vec3::new(2.0, 1.3, 0.2), k), Some(1));
        assert_eq!(s.add_path_point(p, Vec3::new(20.0, 1.0, 9.0), k), Some(4));
        s.remove_path_point(p, 1, k);
        s.end_change();
        assert_eq!(rail_scene::path::parse_points(s.tree.text(p)).len(), 4);
    }
}
