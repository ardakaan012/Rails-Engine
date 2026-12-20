//! Triangle mesh colliders (static ground, ramps, stairs, buildings): the
//! real triangles in world space, in a bounding volume tree so a shape or a
//! ray only looks at the triangles near it. Built once; queries allocate
//! nothing.

use crate::geom::{contact_triangle, ray_triangle, Manifold, Placed};
use crate::shapes::Aabb;
use rail_math::Vec3;

/// Most triangles per leaf.
const LEAF: usize = 4;
/// Deepest tree a query walks (median splits: ~2^60 triangles).
const STACK: usize = 64;

#[derive(Clone, Copy, Debug)]
struct Node {
    bounds: Aabb,
    /// Leaf: first index into `order`; inner: the right child (left is next).
    start: u32,
    /// Leaf: triangle count; inner: 0.
    count: u32,
}

#[derive(Clone, Debug, Default)]
pub struct TriMesh {
    tris: Vec<[Vec3; 3]>,
    order: Vec<u32>,
    nodes: Vec<Node>,
}

fn tri_bounds(t: &[Vec3; 3]) -> Aabb {
    Aabb { min: t[0].min(t[1]).min(t[2]), max: t[0].max(t[1]).max(t[2]) }
}

fn union(a: &Aabb, b: &Aabb) -> Aabb {
    Aabb { min: a.min.min(b.min), max: a.max.max(b.max) }
}

impl TriMesh {
    /// A collider from world-space triangles (counter-clockwise = front).
    /// Degenerate (zero-area) triangles are dropped.
    pub fn new(tris: Vec<[Vec3; 3]>) -> TriMesh {
        let tris: Vec<[Vec3; 3]> = tris.into_iter().filter(|t| (t[1] - t[0]).cross(t[2] - t[0]).length_sq() > 1e-14).collect();
        let mut m = TriMesh { order: (0..tris.len() as u32).collect(), tris, nodes: Vec::new() };
        if !m.tris.is_empty() {
            m.build(0, m.tris.len());
        }
        m
    }

    fn build(&mut self, start: usize, end: usize) -> usize {
        let idx = self.nodes.len();
        let bounds = self.order[start..end].iter().map(|&i| tri_bounds(&self.tris[i as usize])).reduce(|a, b| union(&a, &b)).unwrap_or(Aabb { min: Vec3::ZERO, max: Vec3::ZERO });
        self.nodes.push(Node { bounds, start: start as u32, count: (end - start) as u32 });
        if end - start <= LEAF {
            return idx;
        }
        // Split at the median along the longest side of the centers' box.
        let center = |t: &[Vec3; 3]| (t[0] + t[1] + t[2]) * (1.0 / 3.0);
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for &i in &self.order[start..end] {
            let c = center(&self.tris[i as usize]);
            lo = lo.min(c);
            hi = hi.max(c);
        }
        let size = hi - lo;
        let axis = if size.x >= size.y && size.x >= size.z { 0 } else if size.y >= size.z { 1 } else { 2 };
        let tris = &self.tris;
        self.order[start..end].sort_unstable_by(|&a, &b| center(&tris[a as usize]).get(axis).total_cmp(&center(&tris[b as usize]).get(axis)));
        let mid = (start + end) / 2;
        self.build(start, mid);
        let right = self.build(mid, end);
        self.nodes[idx].start = right as u32;
        self.nodes[idx].count = 0;
        idx
    }

    pub fn len(&self) -> usize {
        self.tris.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tris.is_empty()
    }

    pub fn triangles(&self) -> &[[Vec3; 3]] {
        &self.tris
    }

    /// The box around every triangle.
    pub fn bounds(&self) -> Option<Aabb> {
        self.nodes.first().map(|n| n.bounds)
    }

    /// Each triangle whose box overlaps `b`.
    pub fn query(&self, b: &Aabb, mut f: impl FnMut(&[Vec3; 3])) {
        if self.nodes.is_empty() {
            return;
        }
        let mut stack = [0u32; STACK];
        let mut top = 1;
        while top > 0 {
            top -= 1;
            let idx = stack[top];
            let n = self.nodes[idx as usize];
            if !n.bounds.overlaps(b) {
                continue;
            }
            if n.count > 0 {
                for &i in &self.order[n.start as usize..(n.start + n.count) as usize] {
                    let t = &self.tris[i as usize];
                    if tri_bounds(t).overlaps(b) {
                        f(t);
                    }
                }
            } else if top + 2 <= STACK {
                // Children: the right one, and the left one right after this node.
                stack[top] = n.start;
                stack[top + 1] = idx + 1;
                top += 2;
            }
        }
    }

    /// First triangle hit by the ray `o + d·t` (unit `d`): (t, normal).
    pub fn raycast(&self, o: Vec3, d: Vec3, max_t: f32) -> Option<(f32, Vec3)> {
        if self.nodes.is_empty() {
            return None;
        }
        let mut best: Option<(f32, Vec3)> = None;
        let mut stack = [0u32; STACK];
        let mut top = 1;
        while top > 0 {
            top -= 1;
            let idx = stack[top];
            let n = self.nodes[idx as usize];
            let reach = best.map_or(max_t, |b| b.0);
            if !ray_hits_box(o, d, &n.bounds, reach) {
                continue;
            }
            if n.count > 0 {
                for &i in &self.order[n.start as usize..(n.start + n.count) as usize] {
                    if let Some(h) = ray_triangle(o, d, best.map_or(max_t, |b| b.0), &self.tris[i as usize]) {
                        best = Some(h);
                    }
                }
            } else if top + 2 <= STACK {
                stack[top] = n.start;
                stack[top + 1] = idx + 1;
                top += 2;
            }
        }
        best
    }

    /// Contacts of a shape (A) with the mesh (B), deepest four kept.
    pub fn contacts(&self, s: &Placed, out: &mut Manifold) -> bool {
        out.clear();
        let mut one = Manifold::default();
        let b = s.aabb();
        self.query(&b, |t| {
            if contact_triangle(s, t, &mut one) {
                for c in one.contacts() {
                    out.push(*c);
                }
            }
        });
        out.n > 0
    }
}

fn ray_hits_box(o: Vec3, d: Vec3, b: &Aabb, max_t: f32) -> bool {
    let (mut t0, mut t1) = (0.0f32, max_t);
    for i in 0..3 {
        let (oo, dd, lo, hi) = (o.get(i), d.get(i), b.min.get(i), b.max.get(i));
        if dd.abs() < 1e-12 {
            if oo < lo || oo > hi {
                return false;
            }
        } else {
            let (mut a, mut c) = ((lo - oo) / dd, (hi - oo) / dd);
            if a > c {
                std::mem::swap(&mut a, &mut c);
            }
            t0 = t0.max(a);
            t1 = t1.min(c);
            if t0 > t1 {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Geom;
    use rail_math::Quat;

    /// A flat grid of `n × n` cells (two triangles each), facing up.
    fn grid(n: usize, size: f32) -> Vec<[Vec3; 3]> {
        let mut out = Vec::new();
        let s = size / n as f32;
        for i in 0..n {
            for j in 0..n {
                let (x, z) = (i as f32 * s - size * 0.5, j as f32 * s - size * 0.5);
                let (a, b, c, d) = (Vec3::new(x, 0.0, z), Vec3::new(x + s, 0.0, z), Vec3::new(x + s, 0.0, z + s), Vec3::new(x, 0.0, z + s));
                out.push([a, d, c]);
                out.push([a, c, b]);
            }
        }
        out
    }

    #[test]
    fn a_grid_finds_what_is_near() {
        let m = TriMesh::new(grid(40, 40.0));
        assert_eq!(m.len(), 3200);
        assert!(m.triangles().iter().all(|t| (t[1] - t[0]).cross(t[2] - t[0]).y > 0.0), "faces up");
        let mut seen = 0;
        m.query(&Aabb { min: Vec3::new(0.1, -1.0, 0.1), max: Vec3::new(0.9, 1.0, 0.9) }, |_| seen += 1);
        assert!((1..=8).contains(&seen), "only the triangles under the box: {seen}");
        // Rays: straight down onto the grid, anywhere; from below, nothing.
        for (x, z) in [(0.0, 0.0), (13.3, -7.7), (-19.9, 19.9)] {
            let (t, n) = m.raycast(Vec3::new(x, 5.0, z), -Vec3::Y, 100.0).unwrap();
            assert!((t - 5.0).abs() < 1e-4 && n.y > 0.999, "{x},{z}");
        }
        assert!(m.raycast(Vec3::new(0.0, -5.0, 0.0), Vec3::Y, 100.0).is_none());
        assert!(m.raycast(Vec3::new(50.0, 5.0, 0.0), -Vec3::Y, 100.0).is_none());
        // A sphere resting on it, between triangles: pushed straight up.
        let mut c = Manifold::default();
        for p in [Vec3::new(0.0, 0.45, 0.0), Vec3::new(0.5, 0.45, 0.5), Vec3::new(3.0, 0.45, 2.0)] {
            assert!(m.contacts(&Placed::new(Geom::Sphere { r: 0.5 }, p, Quat::IDENTITY), &mut c));
            assert!(c.contacts().iter().all(|x| x.normal.y > 0.99 && (x.depth - 0.05).abs() < 1e-3), "{p:?}: {:?}", c.contacts());
        }
        // A box on it: four corners.
        assert!(m.contacts(&Placed::new(Geom::Box { half: Vec3::splat(0.5) }, Vec3::new(0.3, 0.48, 0.3), Quat::IDENTITY), &mut c));
        assert_eq!(c.n, 4);
        assert!(TriMesh::new(Vec::new()).raycast(Vec3::ZERO, Vec3::Y, 1.0).is_none());
        assert_eq!(TriMesh::new(vec![[Vec3::ZERO, Vec3::ZERO, Vec3::X]]).len(), 0, "degenerate triangles go");
    }
}
