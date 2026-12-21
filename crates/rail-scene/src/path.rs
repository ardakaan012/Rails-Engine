//! Path3D and PathFollow3D: a smooth line through points, and nodes that
//! ride along it.
//!
//! A Path3D keeps its points in the node's text, one `x y z` per line, in
//! the node's own space (so they save, copy and undo like a Label's text).
//! The line goes through every point (Catmull-Rom); a `closed` path joins
//! the last point back to the first.

use crate::tree::{NodeId, NodeKind, SceneTree};
use rail_math::{Quat, Vec3};

/// Segments baked between two points.
const STEPS: usize = 16;

/// The points of a Path3D's text (lines that are not three numbers are
/// skipped).
pub fn parse_points(text: &str) -> Vec<Vec3> {
    text.lines()
        .filter_map(|l| {
            let mut it = l.split(|c: char| c.is_whitespace() || c == ',').filter(|s| !s.is_empty()).map(|s| s.parse::<f32>());
            match (it.next(), it.next(), it.next(), it.next()) {
                (Some(Ok(x)), Some(Ok(y)), Some(Ok(z)), None) if x.is_finite() && y.is_finite() && z.is_finite() => Some(Vec3::new(x, y, z)),
                _ => None,
            }
        })
        .collect()
}

/// Points as Path3D text.
pub fn points_text(points: &[Vec3]) -> String {
    let f = |v: f32| {
        let s = format!("{:.4}", v);
        let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
        if s == "-0" {
            "0".to_string()
        } else {
            s
        }
    };
    points.iter().map(|p| format!("{} {} {}", f(p.x), f(p.y), f(p.z))).collect::<Vec<_>>().join("\n")
}

/// A path baked into short straight pieces with their lengths.
#[derive(Clone, Debug, Default)]
pub struct BakedPath {
    pub points: Vec<Vec3>,
    /// Distance from the start to each baked point.
    pub dist: Vec<f32>,
    pub closed: bool,
}

fn catmull(p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3, t: f32) -> Vec3 {
    let (t2, t3) = (t * t, t * t * t);
    (p1 * 2.0 + (p2 - p0) * t + (p0 * 2.0 - p1 * 5.0 + p2 * 4.0 - p3) * t2 + (p1 * 3.0 - p0 - p2 * 3.0 + p3) * t3) * 0.5
}

impl BakedPath {
    pub fn new(ctrl: &[Vec3], closed: bool) -> BakedPath {
        let n = ctrl.len();
        let mut points = Vec::new();
        if n == 1 {
            points.push(ctrl[0]);
        } else if n >= 2 {
            let at = |i: isize| -> Vec3 {
                if closed {
                    ctrl[i.rem_euclid(n as isize) as usize]
                } else {
                    ctrl[i.clamp(0, n as isize - 1) as usize]
                }
            };
            let spans = if closed { n } else { n - 1 };
            for s in 0..spans as isize {
                for k in 0..STEPS {
                    points.push(catmull(at(s - 1), at(s), at(s + 1), at(s + 2), k as f32 / STEPS as f32));
                }
            }
            points.push(if closed { ctrl[0] } else { ctrl[n - 1] });
        }
        let mut dist = Vec::with_capacity(points.len());
        let mut d = 0.0;
        for (i, p) in points.iter().enumerate() {
            if i > 0 {
                d += (*p - points[i - 1]).length();
            }
            dist.push(d);
        }
        BakedPath { points, dist, closed }
    }

    /// Length of the whole path (meters, in the path's space).
    pub fn length(&self) -> f32 {
        self.dist.last().copied().unwrap_or(0.0)
    }

    /// Position and direction `d` meters along the path (clamped to the
    /// ends; a closed path wraps when `wrap`).
    pub fn sample(&self, d: f32, wrap: bool) -> (Vec3, Vec3) {
        let len = self.length();
        match self.points.len() {
            0 => return (Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0)),
            1 => return (self.points[0], Vec3::new(0.0, 0.0, -1.0)),
            _ => {}
        }
        let d = if wrap && len > 0.0 { d.rem_euclid(len) } else { d.clamp(0.0, len) };
        // The piece that holds `d`.
        let i = self.dist.partition_point(|&x| x <= d).clamp(1, self.points.len() - 1);
        let (a, b) = (self.points[i - 1], self.points[i]);
        let seg = self.dist[i] - self.dist[i - 1];
        let t = if seg > 1e-6 { ((d - self.dist[i - 1]) / seg).clamp(0.0, 1.0) } else { 0.0 };
        let dir = (b - a).normalize_or_zero();
        (a + (b - a) * t, if dir == Vec3::ZERO { Vec3::new(0.0, 0.0, -1.0) } else { dir })
    }
}

/// The baked path of a Path3D node (None: not a Path3D).
pub fn baked_path(tree: &SceneTree, id: NodeId) -> Option<BakedPath> {
    let NodeKind::Path3D { closed } = tree.get(id)?.kind else { return None };
    Some(BakedPath::new(&parse_points(tree.text(id)), closed))
}

/// A rotation whose -Z looks along `dir` (Y kept up where it can be).
pub fn facing(dir: Vec3) -> Quat {
    let z = -dir.normalize_or_zero();
    if z == Vec3::ZERO {
        return Quat::IDENTITY;
    }
    let up = if z.y.abs() > 0.999 { Vec3::Z } else { Vec3::Y };
    let x = up.cross(z).normalize_or_zero();
    let y = z.cross(x);
    Quat::from_rotation_cols(x, y, z)
}

/// Put every PathFollow3D that is a child of a Path3D where its
/// `progress` says (position, and rotation when `rotate`). Returns how many
/// moved. Call before `update_transforms`.
pub fn update_path_follows(tree: &mut SceneTree) -> usize {
    let follows: Vec<(NodeId, NodeId)> = tree
        .iter()
        .filter(|(_, n)| matches!(n.kind, NodeKind::PathFollow3D { .. }))
        .filter_map(|(id, n)| n.parent().map(|p| (id, p)))
        .filter(|(_, p)| tree.get(*p).is_some_and(|x| matches!(x.kind, NodeKind::Path3D { .. })))
        .collect();
    let mut cache: Vec<(NodeId, BakedPath)> = Vec::new();
    let mut moved = 0;
    for (id, parent) in follows {
        let Some(NodeKind::PathFollow3D { progress, looping, rotate }) = tree.get(id).map(|n| n.kind) else { continue };
        if !cache.iter().any(|(p, _)| *p == parent) {
            let Some(b) = baked_path(tree, parent) else { continue };
            cache.push((parent, b));
        }
        let Some((_, path)) = cache.iter().find(|(p, _)| *p == parent) else { continue };
        let (pos, dir) = path.sample(progress, looping);
        let Some(mut t) = tree.local(id) else { continue };
        let rot = if rotate { facing(dir) } else { t.rot };
        if (t.pos - pos).length_sq() > 1e-12 || (rotate && t.rot != rot) {
            t.pos = pos;
            t.rot = rot;
            tree.set_local(id, t);
            moved += 1;
        }
    }
    moved
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_parse_and_print() {
        let p = parse_points("0 0 0\n1, 2, 3\nbad line\n4 5\n-1.5 0 2");
        assert_eq!(p, vec![Vec3::ZERO, Vec3::new(1.0, 2.0, 3.0), Vec3::new(-1.5, 0.0, 2.0)]);
        assert_eq!(points_text(&p), "0 0 0\n1 2 3\n-1.5 0 2");
    }

    #[test]
    fn straight_path_is_walked_by_distance() {
        let b = BakedPath::new(&[Vec3::ZERO, Vec3::new(10.0, 0.0, 0.0)], false);
        assert!((b.length() - 10.0).abs() < 1e-3);
        let (p, d) = b.sample(2.5, false);
        assert!((p - Vec3::new(2.5, 0.0, 0.0)).length() < 1e-3 && (d - Vec3::X).length() < 1e-3);
        assert!((b.sample(99.0, false).0 - Vec3::new(10.0, 0.0, 0.0)).length() < 1e-3, "clamped at the end");
        assert!((b.sample(12.5, true).0 - Vec3::new(2.5, 0.0, 0.0)).length() < 1e-3, "wraps when looping");
        // A closed square goes through all four corners and comes back.
        let sq = [Vec3::ZERO, Vec3::new(4.0, 0.0, 0.0), Vec3::new(4.0, 0.0, 4.0), Vec3::new(0.0, 0.0, 4.0)];
        let c = BakedPath::new(&sq, true);
        assert!(c.length() > 16.0 && c.length() < 20.0, "{}", c.length());
        assert!(c.points.iter().any(|p| (*p - sq[2]).length() < 1e-4));
        assert!((c.sample(c.length(), false).0 - sq[0]).length() < 1e-3);
    }

    #[test]
    fn follow_nodes_ride_their_path() {
        let mut tree = SceneTree::new(16);
        let root = tree.root();
        let path = tree.add(root, "rail", NodeKind::Path3D { closed: false }, crate::Transform::IDENTITY).unwrap();
        tree.set_text(path, "0 0 0\n0 0 -10");
        let f = tree.add(path, "cart", NodeKind::PathFollow3D { progress: 4.0, looping: false, rotate: true }, crate::Transform::IDENTITY).unwrap();
        let loose = tree.add(root, "loose", NodeKind::PathFollow3D { progress: 4.0, looping: false, rotate: true }, crate::Transform::IDENTITY).unwrap();
        assert_eq!(update_path_follows(&mut tree), 1);
        let t = tree.local(f).unwrap();
        assert!((t.pos - Vec3::new(0.0, 0.0, -4.0)).length() < 1e-3, "{:?}", t.pos);
        // Facing along -Z: no turn.
        assert!((t.rot.rotate(Vec3::new(0.0, 0.0, -1.0)) - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-3);
        assert_eq!(tree.local(loose).unwrap().pos, Vec3::ZERO, "not under a Path3D: left alone");
        assert_eq!(update_path_follows(&mut tree), 0, "already there");
    }
}
