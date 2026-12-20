//! Shapes and contacts for scenes: spheres, capsules, turning boxes and
//! triangles (of mesh colliders). Used by the rigid-body solver
//! (`rigid`) and by scene queries (character moves, rays, areas).
//!
//! A contact's `normal` points from B to A: moving A by `normal * depth`
//! separates the two. Contacts go into a fixed-size [`Manifold`] (no
//! allocation).

use crate::shapes::{ray_obb, Aabb, Obb};
use rail_math::{Quat, Vec3};

/// A shape around its own origin (the collision shape node's position).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Geom {
    Sphere { r: f32 },
    /// Along the local Y axis: `half` is half the length of the straight
    /// part (the round ends add `r` each).
    Capsule { r: f32, half: f32 },
    Box { half: Vec3 },
}

impl Geom {
    /// A capsule from its total height (round ends included), as in scenes.
    pub fn capsule(radius: f32, height: f32) -> Geom {
        Geom::Capsule { r: radius.max(0.001), half: (height * 0.5 - radius).max(0.0) }
    }

    /// Volume (for splitting a body's mass between its shapes).
    pub fn volume(&self) -> f32 {
        match *self {
            Geom::Sphere { r } => 4.18879 * r * r * r,
            Geom::Capsule { r, half } => 4.18879 * r * r * r + std::f32::consts::PI * r * r * half * 2.0,
            Geom::Box { half } => 8.0 * half.x * half.y * half.z,
        }
    }

    /// Diagonal of the inertia tensor for `mass`, around the shape's center.
    pub fn inertia(&self, mass: f32) -> Vec3 {
        match *self {
            Geom::Sphere { r } => Vec3::splat(0.4 * mass * r * r),
            Geom::Capsule { r, half } => {
                // A cylinder with half-sphere ends, close enough for games.
                let h = 2.0 * half + 2.0 * r;
                let side = mass * (3.0 * r * r + h * h) / 12.0;
                Vec3::new(side, 0.5 * mass * r * r, side)
            }
            Geom::Box { half } => {
                let (x, y, z) = (4.0 * half.x * half.x, 4.0 * half.y * half.y, 4.0 * half.z * half.z);
                Vec3::new(mass * (y + z) / 12.0, mass * (x + z) / 12.0, mass * (x + y) / 12.0)
            }
        }
    }
}

/// A shape placed in the world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub geom: Geom,
    pub pos: Vec3,
    pub rot: Quat,
}

impl Placed {
    pub fn new(geom: Geom, pos: Vec3, rot: Quat) -> Placed {
        Placed { geom, pos, rot }
    }

    /// Round shapes: their core segment (a point for spheres) and radius.
    pub fn core(&self) -> Option<(Vec3, Vec3, f32)> {
        match self.geom {
            Geom::Sphere { r } => Some((self.pos, self.pos, r)),
            Geom::Capsule { r, half } => {
                let up = self.rot.rotate(Vec3::Y) * half;
                Some((self.pos - up, self.pos + up, r))
            }
            Geom::Box { .. } => None,
        }
    }

    pub fn obb(&self) -> Option<Obb> {
        match self.geom {
            Geom::Box { half } => Some(Obb::new(self.pos, half, self.rot)),
            _ => None,
        }
    }

    pub fn aabb(&self) -> Aabb {
        match self.geom {
            Geom::Box { half } => Obb::new(self.pos, half, self.rot).aabb(),
            _ => {
                let (a, b, r) = self.core().unwrap_or((self.pos, self.pos, 0.0));
                Aabb { min: a.min(b) - Vec3::splat(r), max: a.max(b) + Vec3::splat(r) }
            }
        }
    }

    /// The same shape moved by `d`.
    pub fn moved(&self, d: Vec3) -> Placed {
        Placed { pos: self.pos + d, ..*self }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Contact {
    pub point: Vec3,
    /// From B to A (unit).
    pub normal: Vec3,
    pub depth: f32,
}

/// Up to four contacts between two shapes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Manifold {
    pub n: usize,
    pub pts: [Contact; 4],
}

impl Manifold {
    pub fn clear(&mut self) {
        self.n = 0;
    }
    pub fn contacts(&self) -> &[Contact] {
        &self.pts[..self.n]
    }
    pub fn deepest(&self) -> Option<Contact> {
        self.contacts().iter().copied().max_by(|a, b| a.depth.total_cmp(&b.depth))
    }
    /// Add a contact; when full, a shallower one makes room only if this is deeper.
    pub fn push(&mut self, c: Contact) {
        if c.depth.is_nan() || c.depth <= 0.0 || !c.normal.x.is_finite() {
            return;
        }
        // The same point twice (round shapes give several candidates).
        if let Some(o) = self.pts[..self.n].iter_mut().find(|o| (o.point - c.point).length_sq() < 1e-6) {
            if c.depth > o.depth {
                *o = c;
            }
            return;
        }
        if self.n < 4 {
            self.pts[self.n] = c;
            self.n += 1;
        } else if let Some(min) = (0..4).min_by(|&a, &b| self.pts[a].depth.total_cmp(&self.pts[b].depth)) {
            if self.pts[min].depth < c.depth {
                self.pts[min] = c;
            }
        }
    }
    /// Swap A and B (normals flip).
    pub fn flip(&mut self) {
        for c in &mut self.pts[..self.n] {
            c.normal = -c.normal;
        }
    }
}

// ---------------------------------------------------------------- closest points

/// Closest point to `p` on the segment `a..b`, and its parameter (0..1).
pub fn closest_on_segment(p: Vec3, a: Vec3, b: Vec3) -> (Vec3, f32) {
    let ab = b - a;
    let l = ab.length_sq();
    if l < 1e-12 {
        return (a, 0.0);
    }
    let t = ((p - a).dot(ab) / l).clamp(0.0, 1.0);
    (a + ab * t, t)
}

/// Closest points between segments `p1..q1` and `p2..q2` (Ericson).
pub fn closest_segments(p1: Vec3, q1: Vec3, p2: Vec3, q2: Vec3) -> (Vec3, Vec3) {
    let (d1, d2, r) = (q1 - p1, q2 - p2, p1 - p2);
    let (a, e, f) = (d1.length_sq(), d2.length_sq(), d2.dot(r));
    let (s, t);
    if a < 1e-12 && e < 1e-12 {
        return (p1, p2);
    }
    if a < 1e-12 {
        s = 0.0;
        t = (f / e).clamp(0.0, 1.0);
    } else {
        let c = d1.dot(r);
        if e < 1e-12 {
            t = 0.0;
            s = (-c / a).clamp(0.0, 1.0);
        } else {
            let b = d1.dot(d2);
            let den = a * e - b * b;
            let mut ss = if den > 1e-12 { ((b * f - c * e) / den).clamp(0.0, 1.0) } else { 0.0 };
            let mut tt = (b * ss + f) / e;
            if tt < 0.0 {
                tt = 0.0;
                ss = (-c / a).clamp(0.0, 1.0);
            } else if tt > 1.0 {
                tt = 1.0;
                ss = ((b - c) / a).clamp(0.0, 1.0);
            }
            s = ss;
            t = tt;
        }
    }
    (p1 + d1 * s, p2 + d2 * t)
}

/// Closest point to `p` in (or on) the box.
pub fn closest_on_box(p: Vec3, b: &Obb) -> Vec3 {
    let d = p - b.center;
    let mut out = b.center;
    for i in 0..3 {
        let ax = b.axes[i];
        let h = b.half.get(i);
        out += ax * d.dot(ax).clamp(-h, h);
    }
    out
}

/// Closest point on triangle `a b c` to `p` (Ericson), and whether it is
/// inside the face (not on an edge or a corner).
pub fn closest_on_triangle(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> (Vec3, bool) {
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return (a, false);
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return (b, false);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return (a + ab * (d1 / (d1 - d3)), false);
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return (c, false);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return (a + ac * (d2 / (d2 - d6)), false);
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        return (b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6))), false);
    }
    let den = 1.0 / (va + vb + vc);
    (a + ab * (vb * den) + ac * (vc * den), true)
}

/// Closest points between a segment and a triangle: (on segment, on triangle).
pub fn closest_segment_triangle(p: Vec3, q: Vec3, t: &[Vec3; 3]) -> (Vec3, Vec3) {
    let n = (t[1] - t[0]).cross(t[2] - t[0]);
    // The segment goes through the face: distance 0 there.
    let (dp, dq) = ((p - t[0]).dot(n), (q - t[0]).dot(n));
    if dp * dq < 0.0 {
        let x = p + (q - p) * (dp / (dp - dq));
        let (on, inside) = closest_on_triangle(x, t[0], t[1], t[2]);
        if inside {
            return (x, on);
        }
    }
    let mut best = {
        let (on, _) = closest_on_triangle(p, t[0], t[1], t[2]);
        (p, on)
    };
    let mut consider = |a: Vec3, b: Vec3| {
        if (a - b).length_sq() < (best.0 - best.1).length_sq() {
            best = (a, b);
        }
    };
    let (on, _) = closest_on_triangle(q, t[0], t[1], t[2]);
    consider(q, on);
    for i in 0..3 {
        let (s, e) = closest_segments(p, q, t[i], t[(i + 1) % 3]);
        consider(s, e);
    }
    best
}

/// Some unit vector at a right angle to `n`.
fn any_perpendicular(n: Vec3) -> Vec3 {
    let a = if n.x.abs() < 0.6 { Vec3::X } else { Vec3::Y };
    n.cross(a).normalize_or_zero()
}

// ---------------------------------------------------------------- contacts

/// Contacts between two placed shapes (normal from B to A). Clears `out`
/// first; true when they touch.
pub fn contact(a: &Placed, b: &Placed, out: &mut Manifold) -> bool {
    out.clear();
    match (a.core(), b.core(), a.obb(), b.obb()) {
        (Some(ca), Some(cb), _, _) => round_round(ca, cb, out),
        (Some(ca), None, _, Some(ob)) => round_box(ca, &ob, out),
        (None, Some(cb), Some(oa), _) => {
            round_box(cb, &oa, out);
            out.flip();
        }
        (None, None, Some(oa), Some(ob)) => box_box(&oa, &ob, out),
        _ => {}
    }
    out.n > 0
}

/// Contacts between a placed shape (A) and a triangle (B). Triangles are
/// one-sided: they push only out of their front (counter-clockwise) side.
pub fn contact_triangle(a: &Placed, t: &[Vec3; 3], out: &mut Manifold) -> bool {
    out.clear();
    let n = (t[1] - t[0]).cross(t[2] - t[0]).normalize_or_zero();
    if n == Vec3::ZERO {
        return false;
    }
    match (a.core(), a.obb()) {
        (Some(c), _) => round_triangle(c, t, n, out),
        (None, Some(o)) => box_triangle(&o, t, n, out),
        _ => {}
    }
    out.n > 0
}

type Core = (Vec3, Vec3, f32);

fn sphere_pair(pa: Vec3, ra: f32, pb: Vec3, rb: f32, fallback: Vec3, out: &mut Manifold) {
    let d = pa - pb;
    let l = d.length();
    let r = ra + rb;
    if l >= r {
        return;
    }
    let n = if l > 1e-6 { d * (1.0 / l) } else { fallback };
    out.push(Contact { point: pb + n * (rb - (r - l) * 0.5), normal: n, depth: r - l });
}

fn round_round((a0, a1, ra): Core, (b0, b1, rb): Core, out: &mut Manifold) {
    let (pa, pb) = closest_segments(a0, a1, b0, b1);
    // Coincident cores: push apart sideways (up when we can't tell).
    let side = {
        let s = (a1 - a0).cross(b1 - b0);
        if s.length_sq() > 1e-8 { s.normalize_or_zero() } else { any_perpendicular((a1 - a0).normalize_or_zero()) }
    };
    let fallback = if side == Vec3::ZERO { Vec3::Y } else { side };
    sphere_pair(pa, ra, pb, rb, fallback, out);
    // Lying side by side: the ends too, so capsules rest steadily.
    if (a1 - a0).length_sq() > 1e-8 || (b1 - b0).length_sq() > 1e-8 {
        for p in [a0, a1] {
            let (q, _) = closest_on_segment(p, b0, b1);
            sphere_pair(p, ra, q, rb, fallback, out);
        }
        for q in [b0, b1] {
            let (p, _) = closest_on_segment(q, a0, a1);
            sphere_pair(p, ra, q, rb, fallback, out);
        }
    }
}

/// Signed distance-to-box minimum along a segment: the segment point
/// closest to the box (distance is convex along a segment).
fn segment_box_closest(a: Vec3, b: Vec3, o: &Obb) -> (Vec3, Vec3) {
    let dist = |t: f32| {
        let p = a + (b - a) * t;
        (p - closest_on_box(p, o)).length_sq()
    };
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    if (b - a).length_sq() > 1e-10 {
        for _ in 0..40 {
            let m1 = lo + (hi - lo) / 3.0;
            let m2 = hi - (hi - lo) / 3.0;
            if dist(m1) <= dist(m2) {
                hi = m2;
            } else {
                lo = m1;
            }
        }
    }
    let p = a + (b - a) * ((lo + hi) * 0.5);
    (p, closest_on_box(p, o))
}

fn round_box((a, b, r): Core, o: &Obb, out: &mut Manifold) {
    let (p, q) = segment_box_closest(a, b, o);
    let d = (p - q).length();
    if d > 1e-5 {
        if d < r {
            let n = (p - q) * (1.0 / d);
            out.push(Contact { point: q, normal: n, depth: r - d });
        }
        // The ends too (a capsule lying on a box rests on both).
        if (b - a).length_sq() > 1e-8 {
            for e in [a, b] {
                let q = closest_on_box(e, o);
                let l = (e - q).length();
                if l > 1e-5 && l < r {
                    out.push(Contact { point: q, normal: (e - q) * (1.0 / l), depth: r - l });
                }
            }
        }
        return;
    }
    // The core is inside the box: the axis it overlaps least along.
    let mid = (a + b) * 0.5;
    let dir = (b - a).normalize_or_zero();
    let mut best: Option<(f32, Vec3)> = None;
    let mut test = |l: Vec3| {
        let l = l.normalize_or_zero();
        if l == Vec3::ZERO {
            return;
        }
        let rb = (0..3).map(|i| (o.half.get(i) * o.axes[i].dot(l)).abs()).sum::<f32>();
        let (sa, sb) = (a.dot(l), b.dot(l));
        let c = o.center.dot(l);
        let overlap = (sa.max(sb) - (c - rb)).min((c + rb) - sa.min(sb));
        if best.is_none_or(|(x, _)| overlap < x) {
            let sign = if (mid - o.center).dot(l) >= 0.0 { 1.0 } else { -1.0 };
            best = Some((overlap, l * sign));
        }
    };
    for i in 0..3 {
        test(o.axes[i]);
        if dir != Vec3::ZERO {
            test(dir.cross(o.axes[i]));
        }
    }
    if let Some((overlap, n)) = best {
        out.push(Contact { point: p, normal: n, depth: overlap + r });
    }
}

fn box_corners(o: &Obb) -> [Vec3; 8] {
    let mut c = [Vec3::ZERO; 8];
    for (i, p) in c.iter_mut().enumerate() {
        let s = |bit: usize, k: usize| if i & bit == 0 { -o.half.get(k) } else { o.half.get(k) };
        *p = o.center + o.axes[0] * s(1, 0) + o.axes[1] * s(2, 1) + o.axes[2] * s(4, 2);
    }
    c
}

/// Half the box's size along unit axis `l`.
fn box_radius(o: &Obb, l: Vec3) -> f32 {
    (0..3).map(|i| (o.half.get(i) * o.axes[i].dot(l)).abs()).sum()
}

fn box_box(a: &Obb, b: &Obb, out: &mut Manifold) {
    let d = a.center - b.center;
    // (overlap, unit axis from B to A, kind: 0..3 face of A, 3..6 face of B, 6.. edge i*3+j)
    let mut best: Option<(f32, Vec3, usize)> = None;
    let mut test = |l: Vec3, kind: usize, bias: f32| -> bool {
        let len = l.length();
        if len < 1e-5 {
            return true;
        }
        let l = l * (1.0 / len);
        let overlap = box_radius(a, l) + box_radius(b, l) - d.dot(l).abs();
        if overlap < 0.0 {
            return false;
        }
        let n = if d.dot(l) >= 0.0 { l } else { -l };
        if best.is_none_or(|(x, _, _)| overlap * bias < x) {
            best = Some((overlap * bias, n, kind));
        }
        true
    };
    for i in 0..3 {
        if !test(a.axes[i], i, 1.0) || !test(b.axes[i], 3 + i, 1.0) {
            return;
        }
    }
    for i in 0..3 {
        for j in 0..3 {
            // Edges only when clearly better than a face (steadier stacks).
            if !test(a.axes[i].cross(b.axes[j]), 6 + i * 3 + j, 1.08) {
                return;
            }
        }
    }
    let Some((_, n, kind)) = best else { return };
    if kind >= 6 {
        // Edge against edge: one point between the two edges.
        let (i, j) = ((kind - 6) / 3, (kind - 6) % 3);
        let edge = |o: &Obb, axis: usize, toward: Vec3| {
            let mut c = o.center;
            for k in 0..3 {
                if k != axis {
                    let s = if o.axes[k].dot(toward) >= 0.0 { 1.0 } else { -1.0 };
                    c += o.axes[k] * (o.half.get(k) * s);
                }
            }
            let e = o.axes[axis] * o.half.get(axis);
            (c - e, c + e)
        };
        let (a0, a1) = edge(a, i, -n);
        let (b0, b1) = edge(b, j, n);
        let (pa, pb) = closest_segments(a0, a1, b0, b1);
        let depth = box_radius(a, n) + box_radius(b, n) - d.dot(n).abs();
        out.push(Contact { point: (pa + pb) * 0.5, normal: n, depth });
        return;
    }
    // A face against the other box: clip the other's face to it.
    let (reference, incident, ref_n) = if kind < 3 { (a, b, -n) } else { (b, a, n) };
    let axis = kind % 3;
    let ref_center = reference.center + ref_n * reference.half.get(axis);
    // The incident box's face that looks most against the reference face.
    let (mut inc_axis, mut inc_dot) = (0, 0.0f32);
    for k in 0..3 {
        let dd = incident.axes[k].dot(ref_n);
        if dd.abs() > inc_dot.abs() {
            inc_axis = k;
            inc_dot = dd;
        }
    }
    let inc_n = incident.axes[inc_axis] * if inc_dot > 0.0 { -1.0 } else { 1.0 };
    let inc_c = incident.center + inc_n * incident.half.get(inc_axis);
    let (u, v) = ((inc_axis + 1) % 3, (inc_axis + 2) % 3);
    let (eu, ev) = (incident.axes[u] * incident.half.get(u), incident.axes[v] * incident.half.get(v));
    let mut poly = [Vec3::ZERO; 16];
    let mut count = 4;
    poly[..4].copy_from_slice(&[inc_c + eu + ev, inc_c - eu + ev, inc_c - eu - ev, inc_c + eu - ev]);
    // Clip against the reference face's four sides.
    let (ru, rv) = ((axis + 1) % 3, (axis + 2) % 3);
    for (side, h) in [(reference.axes[ru], reference.half.get(ru)), (reference.axes[rv], reference.half.get(rv))] {
        for sign in [1.0f32, -1.0] {
            let pn = side * sign;
            let off = pn.dot(reference.center) + h;
            let mut next = [Vec3::ZERO; 16];
            let mut m = 0;
            for k in 0..count {
                let (p, q) = (poly[k], poly[(k + 1) % count]);
                let (dp, dq) = (pn.dot(p) - off, pn.dot(q) - off);
                if dp <= 0.0 && m < 16 {
                    next[m] = p;
                    m += 1;
                }
                if dp * dq < 0.0 && m < 16 {
                    next[m] = p + (q - p) * (dp / (dp - dq));
                    m += 1;
                }
            }
            poly = next;
            count = m;
            if count == 0 {
                return;
            }
        }
    }
    // Either way the normal points from B to A.
    let normal = n;
    for p in &poly[..count] {
        let depth = -(*p - ref_center).dot(ref_n);
        if depth > 0.0 {
            // The point on the incident box (B's or A's), as the normal says.
            out.push(Contact { point: *p, normal, depth });
        }
    }
}

fn round_triangle((a, b, r): Core, t: &[Vec3; 3], n: Vec3, out: &mut Manifold) {
    let mut one = |p: Vec3, q: Vec3| {
        let along = (p - t[0]).dot(n);
        // One-sided: from behind the face, nothing.
        if along < 0.0 {
            return;
        }
        let dv = p - q;
        let l = dv.length();
        if l >= r {
            return;
        }
        let edge_n = if l > 1e-6 { dv * (1.0 / l) } else { n };
        // Next to a face of the same mesh, an edge contact would bump: when
        // the face's own push is at least as deep, use the face's normal.
        let (normal, depth) = if edge_n.dot(n) > 0.7 && r - along >= r - l - 1e-4 { (n, (r - l).min(r - along)) } else { (edge_n, r - l) };
        out.push(Contact { point: q, normal, depth });
    };
    let (p, q) = closest_segment_triangle(a, b, t);
    one(p, q);
    if (b - a).length_sq() > 1e-8 {
        for e in [a, b] {
            let (q, _) = closest_on_triangle(e, t[0], t[1], t[2]);
            one(e, q);
        }
    }
}

fn box_triangle(o: &Obb, t: &[Vec3; 3], n: Vec3, out: &mut Manifold) {
    if (o.center - t[0]).dot(n) < 0.0 {
        return;
    }
    let edges = [t[1] - t[0], t[2] - t[1], t[0] - t[2]];
    let mut best: Option<(f32, Vec3, bool)> = None;
    let mut test = |l: Vec3, face: bool, bias: f32| -> bool {
        let len = l.length();
        if len < 1e-5 {
            return true;
        }
        let l = l * (1.0 / len);
        let rb = box_radius(o, l);
        let c = o.center.dot(l);
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for p in t {
            lo = lo.min(p.dot(l));
            hi = hi.max(p.dot(l));
        }
        let overlap = (c + rb - lo).min(hi - (c - rb));
        if overlap < 0.0 {
            return false;
        }
        // From the triangle toward the box.
        let dir = if c - (lo + hi) * 0.5 >= 0.0 { l } else { -l };
        if best.is_none_or(|(x, _, _)| overlap * bias < x) {
            best = Some((overlap * bias, dir, face));
        }
        true
    };
    if !test(n, true, 1.0) {
        return;
    }
    for i in 0..3 {
        if !test(o.axes[i], false, 1.05) {
            return;
        }
    }
    for e in &edges {
        for i in 0..3 {
            if !test(o.axes[i].cross(*e), false, 1.1) {
                return;
            }
        }
    }
    let Some((_, normal, _)) = best else { return };
    // Box corners behind the triangle's plane, over the triangle.
    let plane = t[0].dot(n);
    for c in box_corners(o) {
        let below = plane - c.dot(n);
        if below > 0.0 {
            let (q, inside) = closest_on_triangle(c, t[0], t[1], t[2]);
            if inside || (q - (c + n * below)).length_sq() < 1e-6 {
                out.push(Contact { point: c, normal: if normal.dot(n) > 0.7 { n } else { normal }, depth: below.min(box_radius(o, n) * 2.0) });
            }
        }
    }
    // Triangle corners inside the box.
    if out.n == 0 {
        for p in t {
            let l = *p - o.center;
            if (0..3).all(|i| l.dot(o.axes[i]).abs() <= o.half.get(i)) {
                let depth = box_radius(o, normal) - l.dot(-normal);
                out.push(Contact { point: *p, normal, depth });
            }
        }
    }
    if out.n == 0 {
        // Edge crossings: one point, the box's deepest corner toward the triangle.
        let mut deepest = o.center;
        for c in box_corners(o) {
            if c.dot(-normal) > deepest.dot(-normal) {
                deepest = c;
            }
        }
        let (lo, hi) = t.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| (lo.min(p.dot(normal)), hi.max(p.dot(normal))));
        let depth = (hi - deepest.dot(normal)).min(o.center.dot(normal) + box_radius(o, normal) - lo);
        out.push(Contact { point: deepest, normal, depth });
    }
}

// ---------------------------------------------------------------- rays

/// First hit of the ray `o + d·t` (unit `d`, `t <= max_t`) on a shape:
/// (distance, surface normal).
pub fn ray_placed(o: Vec3, d: Vec3, max_t: f32, s: &Placed) -> Option<(f32, Vec3)> {
    if let Some(b) = s.obb() {
        return ray_obb(o, d, &b, max_t).map(|h| (h.t, h.normal));
    }
    let (a, b, r) = s.core()?;
    let mut best: Option<(f32, Vec3)> = None;
    let mut keep = |t: f32, n: Vec3| {
        if (0.0..=max_t).contains(&t) && best.is_none_or(|(x, _)| t < x) {
            best = Some((t, n.normalize_or_zero()));
        }
    };
    // The end spheres.
    for c in [a, b] {
        let m = o - c;
        let bb = m.dot(d);
        let cc = m.length_sq() - r * r;
        let disc = bb * bb - cc;
        if disc >= 0.0 {
            let t = if cc <= 0.0 { 0.0 } else { -bb - disc.sqrt() };
            keep(t, o + d * t - c);
        }
    }
    // The straight part (a cylinder between the ends).
    let axis = b - a;
    let len = axis.length();
    if len > 1e-6 {
        let ax = axis * (1.0 / len);
        let m = o - a;
        let (dd, mm) = (d - ax * d.dot(ax), m - ax * m.dot(ax));
        let qa = dd.length_sq();
        if qa > 1e-12 {
            let qb = 2.0 * dd.dot(mm);
            let qc = mm.length_sq() - r * r;
            let disc = qb * qb - 4.0 * qa * qc;
            if disc >= 0.0 {
                let t = if qc <= 0.0 { 0.0 } else { (-qb - disc.sqrt()) / (2.0 * qa) };
                let p = o + d * t;
                let h = (p - a).dot(ax);
                if (0.0..=len).contains(&h) {
                    keep(t, p - (a + ax * h));
                }
            }
        }
    }
    best
}

/// Ray against a triangle (front side only): (distance, normal).
pub fn ray_triangle(o: Vec3, d: Vec3, max_t: f32, t: &[Vec3; 3]) -> Option<(f32, Vec3)> {
    let (e1, e2) = (t[1] - t[0], t[2] - t[0]);
    let p = d.cross(e2);
    let det = e1.dot(p);
    // Only hits on the front (the ray goes against the normal).
    if det < 1e-9 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - t[0];
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let dist = e2.dot(q) * inv;
    (0.0..=max_t).contains(&dist).then(|| (dist, e1.cross(e2).normalize_or_zero()))
}

/// Do two shapes overlap by more than `slop`?
pub fn overlaps(a: &Placed, b: &Placed, slop: f32) -> bool {
    let mut m = Manifold::default();
    contact(a, b, &mut m) && m.deepest().is_some_and(|c| c.depth > slop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 2e-3
    }
    fn vclose(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 2e-3
    }
    fn at(g: Geom, p: Vec3) -> Placed {
        Placed::new(g, p, Quat::IDENTITY)
    }
    const S: Geom = Geom::Sphere { r: 0.5 };
    const B: Geom = Geom::Box { half: Vec3 { x: 0.5, y: 0.5, z: 0.5 } };

    #[test]
    fn spheres_and_capsules() {
        let mut m = Manifold::default();
        assert!(contact(&at(S, Vec3::new(0.0, 0.9, 0.0)), &at(S, Vec3::ZERO), &mut m));
        let c = m.deepest().unwrap();
        assert!(vclose(c.normal, Vec3::Y) && close(c.depth, 0.1));
        assert!(!contact(&at(S, Vec3::new(0.0, 1.1, 0.0)), &at(S, Vec3::ZERO), &mut m));
        // A capsule lying on its side on another: two contacts (its ends).
        let lying = Placed::new(Geom::capsule(0.5, 3.0), Vec3::new(0.0, 0.95, 0.0), Quat::from_axis_angle(Vec3::Z, std::f32::consts::FRAC_PI_2));
        let floor = Placed::new(Geom::capsule(0.5, 3.0), Vec3::ZERO, Quat::from_axis_angle(Vec3::Z, std::f32::consts::FRAC_PI_2));
        assert!(contact(&lying, &floor, &mut m));
        assert!(m.n >= 2 && m.contacts().iter().all(|c| vclose(c.normal, Vec3::Y) && close(c.depth, 0.05)));
        // Standing capsule over a sphere: pushed up.
        let up = Placed::new(Geom::capsule(0.3, 2.0), Vec3::new(0.0, 1.45, 0.0), Quat::IDENTITY);
        assert!(contact(&up, &at(S, Vec3::ZERO), &mut m));
        assert!(vclose(m.deepest().unwrap().normal, Vec3::Y));
    }

    #[test]
    fn round_shapes_on_boxes() {
        let mut m = Manifold::default();
        let floor = at(Geom::Box { half: Vec3::new(5.0, 0.5, 5.0) }, Vec3::ZERO);
        assert!(contact(&at(S, Vec3::new(1.0, 0.9, 0.0)), &floor, &mut m));
        let c = m.deepest().unwrap();
        assert!(vclose(c.normal, Vec3::Y) && close(c.depth, 0.1), "{c:?}");
        // The other way round: the normal flips.
        assert!(contact(&floor, &at(S, Vec3::new(1.0, 0.9, 0.0)), &mut m));
        assert!(vclose(m.deepest().unwrap().normal, -Vec3::Y));
        // A capsule lying on the box rests on both ends.
        let lying = Placed::new(Geom::capsule(0.25, 2.0), Vec3::new(0.0, 0.74, 0.0), Quat::from_axis_angle(Vec3::X, std::f32::consts::FRAC_PI_2));
        assert!(contact(&lying, &floor, &mut m));
        assert!(m.n >= 2 && m.contacts().iter().all(|c| c.normal.y > 0.99), "{:?}", m.contacts());
        // A sphere's center inside the box: out through the nearest face.
        assert!(contact(&at(S, Vec3::new(4.8, 0.3, 0.0)), &floor, &mut m));
        let c = m.deepest().unwrap();
        assert!(vclose(c.normal, Vec3::Y) || vclose(c.normal, Vec3::X), "{c:?}");
        // A turned box: the sphere at its corner side.
        let turned = Placed::new(B, Vec3::ZERO, Quat::from_axis_angle(Vec3::Y, std::f32::consts::FRAC_PI_4));
        assert!(contact(&at(S, Vec3::new(1.1, 0.0, 0.0)), &turned, &mut m), "corner reaches out to 0.707");
        assert!(!contact(&at(S, Vec3::new(1.25, 0.0, 0.0)), &turned, &mut m));
    }

    #[test]
    fn boxes_rest_on_boxes_with_four_points() {
        let mut m = Manifold::default();
        let floor = at(Geom::Box { half: Vec3::new(5.0, 0.5, 5.0) }, Vec3::ZERO);
        let crate_ = at(B, Vec3::new(0.0, 0.98, 0.0));
        assert!(contact(&crate_, &floor, &mut m));
        assert_eq!(m.n, 4, "{:?}", m.contacts());
        assert!(m.contacts().iter().all(|c| vclose(c.normal, Vec3::Y) && close(c.depth, 0.02)));
        assert!(m.contacts().iter().all(|c| close(c.point.y.abs(), 0.48) || close(c.point.y, 0.5)));
        // Turned 45° about Y on the floor: still a face contact, 4 points.
        let turned = Placed::new(B, Vec3::new(0.0, 0.98, 0.0), Quat::from_axis_angle(Vec3::Y, std::f32::consts::FRAC_PI_4));
        assert!(contact(&turned, &floor, &mut m));
        assert_eq!(m.n, 4);
        // Tipped onto an edge: fewer points, still up.
        let tipped = Placed::new(B, Vec3::new(0.0, 1.2, 0.0), Quat::from_axis_angle(Vec3::Z, std::f32::consts::FRAC_PI_4));
        assert!(contact(&tipped, &floor, &mut m));
        assert!(m.n >= 1 && m.contacts().iter().all(|c| c.normal.y > 0.99), "{:?}", m.contacts());
        // Side by side, apart and touching.
        assert!(!contact(&at(B, Vec3::new(1.01, 0.0, 0.0)), &at(B, Vec3::ZERO), &mut m));
        assert!(contact(&at(B, Vec3::new(0.95, 0.0, 0.0)), &at(B, Vec3::ZERO), &mut m));
        assert!(vclose(m.deepest().unwrap().normal, Vec3::X) && close(m.deepest().unwrap().depth, 0.05));
    }

    #[test]
    fn shapes_on_triangles() {
        let mut m = Manifold::default();
        // A floor triangle facing up (counter-clockwise seen from above).
        let t = [Vec3::new(-5.0, 0.0, 5.0), Vec3::new(5.0, 0.0, 5.0), Vec3::new(0.0, 0.0, -5.0)];
        assert!(contact_triangle(&at(S, Vec3::new(0.0, 0.4, 0.0)), &t, &mut m));
        assert!(vclose(m.deepest().unwrap().normal, Vec3::Y) && close(m.deepest().unwrap().depth, 0.1));
        // From below: one-sided, nothing.
        assert!(!contact_triangle(&at(S, Vec3::new(0.0, -0.4, 0.0)), &t, &mut m));
        // A box resting on it: its four bottom corners.
        assert!(contact_triangle(&at(B, Vec3::new(0.0, 0.45, 0.0)), &t, &mut m));
        assert_eq!(m.n, 4);
        assert!(m.contacts().iter().all(|c| vclose(c.normal, Vec3::Y) && close(c.depth, 0.05)));
        // A standing capsule: up.
        let cap = Placed::new(Geom::capsule(0.3, 1.8), Vec3::new(1.0, 0.85, 0.0), Quat::IDENTITY);
        assert!(contact_triangle(&cap, &t, &mut m));
        assert!(vclose(m.deepest().unwrap().normal, Vec3::Y) && close(m.deepest().unwrap().depth, 0.05));
        // A ramp (rising toward -z): pushed out along its slope.
        let ramp = [Vec3::new(-5.0, 0.0, 5.0), Vec3::new(5.0, 0.0, 5.0), Vec3::new(0.0, 5.0, -5.0)];
        let n = (ramp[1] - ramp[0]).cross(ramp[2] - ramp[0]).normalize();
        assert!(n.y > 0.8 && n.z > 0.3);
        assert!(contact_triangle(&at(S, Vec3::new(0.0, 2.5, 0.0) + n * 0.4), &ramp, &mut m));
        assert!(vclose(m.deepest().unwrap().normal, n));
        // Next to a face, on the shared edge of a neighbor: no sideways bump.
        let left = [Vec3::new(-4.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 0.0, -4.0)];
        assert!(contact_triangle(&at(S, Vec3::new(0.2, 0.45, -0.5)), &left, &mut m));
        assert!(m.contacts().iter().all(|c| c.normal.y > 0.99), "{:?}", m.contacts());
    }

    #[test]
    fn rays_hit_every_shape() {
        let down = -Vec3::Y;
        let o = Vec3::new(0.0, 10.0, 0.0);
        let (t, n) = ray_placed(o, down, 100.0, &at(S, Vec3::ZERO)).unwrap();
        assert!(close(t, 9.5) && vclose(n, Vec3::Y));
        let (t, _) = ray_placed(o, down, 100.0, &Placed::new(Geom::capsule(0.5, 3.0), Vec3::ZERO, Quat::IDENTITY)).unwrap();
        assert!(close(t, 8.5));
        // A capsule lying across the ray: its side.
        let lying = Placed::new(Geom::capsule(0.5, 3.0), Vec3::ZERO, Quat::from_axis_angle(Vec3::Z, std::f32::consts::FRAC_PI_2));
        let (t, n) = ray_placed(Vec3::new(0.7, 10.0, 0.0), down, 100.0, &lying).unwrap();
        assert!(close(t, 9.5) && vclose(n, Vec3::Y));
        assert!(ray_placed(Vec3::new(2.1, 10.0, 0.0), down, 100.0, &lying).is_none());
        let (t, _) = ray_placed(o, down, 100.0, &at(B, Vec3::ZERO)).unwrap();
        assert!(close(t, 9.5));
        let tri = [Vec3::new(-1.0, 0.0, 1.0), Vec3::new(1.0, 0.0, 1.0), Vec3::new(0.0, 0.0, -1.0)];
        let (t, n) = ray_triangle(o, down, 100.0, &tri).unwrap();
        assert!(close(t, 10.0) && vclose(n, Vec3::Y));
        assert!(ray_triangle(-o, Vec3::Y, 100.0, &tri).is_none(), "from behind");
        assert!(ray_placed(o, down, 5.0, &at(S, Vec3::ZERO)).is_none(), "too far");
    }
}
