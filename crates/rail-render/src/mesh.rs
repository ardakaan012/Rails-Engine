//! Low-poly meshes with per-vertex color and texture coordinates. Built
//! once at load time.

use rail_math::{Vec2, Vec3, PI, TAU};

#[derive(Clone, Copy, Debug, Default)]
pub struct Vertex {
    pub pos: Vec3,
    pub normal: Vec3,
    /// Linear RGB, 0..1.
    pub color: Vec3,
    /// Texture coordinates: (0, 0) top-left of the image, (1, 1) bottom-right;
    /// outside 0..1 the texture repeats.
    pub uv: Vec2,
}

#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// Bounding sphere in model space (for frustum culling).
    pub bounds_center: Vec3,
    pub bounds_radius: f32,
    /// Bone weights per vertex (empty, or one per vertex) for skinned
    /// meshes; see `anim::skin_mesh`.
    pub skin: Vec<crate::anim::SkinWeights>,
    /// Parts drawn with their own material (a model's materials). Empty:
    /// the whole mesh is one surface with the node's material.
    pub surfaces: Vec<SubMesh>,
    /// Tangent per vertex for normal maps (xyz: the direction of +u, w: ±1
    /// as glTF: bitangent = w × (normal × tangent) points up in the image,
    /// where a normal map's green points). Empty: none
    /// (the GPU makes them when it uploads the mesh, `compute_tangents`).
    pub tangents: Vec<rail_math::Vec4>,
}

/// Triangles `indices[first .. first + count]` of a mesh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndexRange {
    pub first: u32,
    pub count: u32,
}

impl IndexRange {
    /// Every triangle of the mesh.
    pub const ALL: IndexRange = IndexRange { first: 0, count: u32::MAX };

    /// The range inside a mesh of `len` indices, whole triangles only.
    pub fn clamp(self, len: usize) -> std::ops::Range<usize> {
        let first = (self.first as usize).min(len) / 3 * 3;
        let end = first.saturating_add(self.count as usize).min(len);
        first..first + (end - first) / 3 * 3
    }
}

/// A part of a mesh with its own material (None: plain).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubMesh {
    pub range: IndexRange,
    pub material: Option<crate::MaterialHandle>,
}

impl Mesh {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tri_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// Recompute the bounding sphere (centre of AABB, max distance).
    pub fn finish(mut self) -> Self {
        self.recompute_bounds();
        self
    }

    pub fn recompute_bounds(&mut self) {
        if self.vertices.is_empty() {
            return;
        }
        let mut lo = Vec3::splat(f32::MAX);
        let mut hi = Vec3::splat(f32::MIN);
        for v in &self.vertices {
            lo = lo.min(v.pos);
            hi = hi.max(v.pos);
        }
        let c = (lo + hi) * 0.5;
        let r = self.vertices.iter().map(|v| (v.pos - c).length()).fold(0.0, f32::max);
        self.bounds_center = c;
        self.bounds_radius = r;
    }

    /// Append a triangle with its own (flat) vertices. Counter-clockwise = front.
    pub fn push_tri(&mut self, a: Vec3, b: Vec3, c: Vec3, color: Vec3) {
        let n = (b - a).cross(c - a).normalize_or_zero();
        let base = self.vertices.len() as u32;
        for (p, uv) in [(a, Vec2::new(0.0, 1.0)), (b, Vec2::new(1.0, 1.0)), (c, Vec2::new(1.0, 0.0))] {
            self.vertices.push(Vertex { pos: p, normal: n, color, uv });
        }
        self.indices.extend_from_slice(&[base, base + 1, base + 2]);
    }

    /// Append a quad a-b-c-d (counter-clockwise seen from the front).
    pub fn push_quad(&mut self, a: Vec3, b: Vec3, c: Vec3, d: Vec3, color: Vec3) {
        let n = (b - a).cross(c - a).normalize_or_zero();
        let base = self.vertices.len() as u32;
        // The whole image on the quad: a bottom-left, b bottom-right, c top-right, d top-left.
        for (p, uv) in [(a, Vec2::new(0.0, 1.0)), (b, Vec2::new(1.0, 1.0)), (c, Vec2::new(1.0, 0.0)), (d, Vec2::new(0.0, 0.0))] {
            self.vertices.push(Vertex { pos: p, normal: n, color, uv });
        }
        self.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// A 1 × 1 card in the XY plane, centered, facing +Z (with a back face):
    /// the whole image on it, top-left at (-0.5, 0.5). Sprite3D, Label3D.
    pub fn card() -> Self {
        let (bl, br, tr, tl) = (Vec3::new(-0.5, -0.5, 0.0), Vec3::new(0.5, -0.5, 0.0), Vec3::new(0.5, 0.5, 0.0), Vec3::new(-0.5, 0.5, 0.0));
        let mut m = Mesh::new();
        m.push_quad(bl, br, tr, tl, Vec3::ONE);
        // The back shows the image mirrored, like a card seen from behind.
        m.push_quad(br, bl, tl, tr, Vec3::ONE);
        m.finish()
    }

    /// Tangents from the triangles' texture coordinates (see `tangents`):
    /// each vertex gets the average of its triangles', made at right angles
    /// to its normal. Vertices without usable texture coordinates get one
    /// at right angles to the normal anyway.
    pub fn compute_tangents(&mut self) {
        let n = self.vertices.len();
        let mut tan = vec![Vec3::ZERO; n];
        let mut bit = vec![Vec3::ZERO; n];
        for t in self.indices.chunks_exact(3) {
            let (i0, i1, i2) = (t[0] as usize, t[1] as usize, t[2] as usize);
            if i0 >= n || i1 >= n || i2 >= n {
                continue;
            }
            let (a, b, c) = (&self.vertices[i0], &self.vertices[i1], &self.vertices[i2]);
            let (e1, e2) = (b.pos - a.pos, c.pos - a.pos);
            let (du1, dv1, du2, dv2) = (b.uv.x - a.uv.x, b.uv.y - a.uv.y, c.uv.x - a.uv.x, c.uv.y - a.uv.y);
            let det = du1 * dv2 - du2 * dv1;
            if det.abs() < 1e-12 {
                continue;
            }
            let r = 1.0 / det;
            let sdir = (e1 * dv2 - e2 * dv1) * r;
            let tdir = (e2 * du1 - e1 * du2) * r;
            for i in [i0, i1, i2] {
                tan[i] += sdir;
                bit[i] += tdir;
            }
        }
        self.tangents.clear();
        self.tangents.reserve(n);
        for (i, v) in self.vertices.iter().enumerate() {
            let nn = v.normal;
            let mut t = tan[i] - nn * nn.dot(tan[i]);
            if t.length_sq() < 1e-12 {
                // Any direction across the normal.
                let side = if nn.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
                t = side - nn * nn.dot(side);
            }
            let t = t.normalize_or_zero();
            // glTF's convention: normal × tangent × w points up in the
            // image (towards smaller v; `bit` points down it).
            let w = if nn.cross(t).dot(bit[i]) < 0.0 { 1.0 } else { -1.0 };
            self.tangents.push(rail_math::Vec4::new(t.x, t.y, t.z, w));
        }
    }

    /// The tangents, made first if the mesh has none (or a wrong count).
    pub fn ensure_tangents(&mut self) {
        if self.tangents.len() != self.vertices.len() {
            self.compute_tangents();
        }
    }

    /// Append all of `other`, transformed by offset and scale.
    pub fn append(&mut self, other: &Mesh, offset: Vec3, scale: Vec3) {
        // Tangents stay only if both had them.
        if self.tangents.len() == self.vertices.len() && other.tangents.len() == other.vertices.len() && !(self.vertices.is_empty() && other.vertices.is_empty()) {
            for t in &other.tangents {
                let d = Vec3::new(t.x * scale.x, t.y * scale.y, t.z * scale.z).normalize_or_zero();
                self.tangents.push(rail_math::Vec4::new(d.x, d.y, d.z, t.w));
            }
        } else {
            self.tangents.clear();
        }
        let base = self.vertices.len() as u32;
        for v in &other.vertices {
            let n = Vec3::new(v.normal.x / scale.x, v.normal.y / scale.y, v.normal.z / scale.z);
            self.vertices.push(Vertex {
                pos: v.pos.mul_elem(scale) + offset,
                normal: n.normalize_or_zero(),
                color: v.color,
                uv: v.uv,
            });
        }
        self.indices.extend(other.indices.iter().map(|i| i + base));
    }

    /// Axis-aligned box from `lo` to `hi`, one color per face direction
    /// (+X, -X, +Y, -Y, +Z, -Z).
    pub fn push_box(&mut self, lo: Vec3, hi: Vec3, colors: [Vec3; 6]) {
        let p = |x: f32, y: f32, z: f32| Vec3::new(x, y, z);
        let (a, b) = (lo, hi);
        // +X
        self.push_quad(p(b.x, a.y, b.z), p(b.x, a.y, a.z), p(b.x, b.y, a.z), p(b.x, b.y, b.z), colors[0]);
        // -X
        self.push_quad(p(a.x, a.y, a.z), p(a.x, a.y, b.z), p(a.x, b.y, b.z), p(a.x, b.y, a.z), colors[1]);
        // +Y
        self.push_quad(p(a.x, b.y, b.z), p(b.x, b.y, b.z), p(b.x, b.y, a.z), p(a.x, b.y, a.z), colors[2]);
        // -Y
        self.push_quad(p(a.x, a.y, a.z), p(b.x, a.y, a.z), p(b.x, a.y, b.z), p(a.x, a.y, b.z), colors[3]);
        // +Z
        self.push_quad(p(a.x, a.y, b.z), p(b.x, a.y, b.z), p(b.x, b.y, b.z), p(a.x, b.y, b.z), colors[4]);
        // -Z
        self.push_quad(p(b.x, a.y, a.z), p(a.x, a.y, a.z), p(a.x, b.y, a.z), p(b.x, b.y, a.z), colors[5]);
    }

    /// Box-projected texture coordinates: each vertex gets the two of its
    /// position's coordinates across its face (by the normal's largest
    /// axis), divided by `tile` meters, so a texture repeats every `tile`
    /// meters on any face of any size instead of stretching once over it.
    pub fn tile_uvs(&mut self, tile: f32) {
        if tile <= 0.0 || !tile.is_finite() {
            return;
        }
        let k = 1.0 / tile;
        for v in &mut self.vertices {
            let (n, p) = (v.normal, v.pos);
            let (ax, ay, az) = (n.x.abs(), n.y.abs(), n.z.abs());
            v.uv = if ax >= ay && ax >= az {
                Vec2::new(-p.z * n.x.signum(), -p.y)
            } else if ay >= az {
                Vec2::new(p.x, p.z * n.y.signum())
            } else {
                Vec2::new(p.x * n.z.signum(), -p.y)
            } * k;
        }
        self.tangents.clear();
    }

    /// Blend vertex colors toward `color` within `radius` of `center` (model
    /// space), never brightening. Returns how many vertices changed. One pass
    /// over the vertices: call on events, not every frame.
    pub fn paint_vertices(&mut self, center: Vec3, radius: f32, color: Vec3, strength: f32) -> usize {
        let r2 = radius * radius;
        let mut n = 0;
        for v in &mut self.vertices {
            let d2 = (v.pos - center).length_sq();
            if d2 < r2 {
                let fall = 1.0 - d2 / r2;
                let k = (strength * fall).min(1.0);
                let target = v.color.lerp(color, k);
                v.color = v.color.min(target).max(color * 0.8);
                n += 1;
            }
        }
        n
    }

    /// Simplified copy by vertex clustering on a `cell`-sized grid (load
    /// time, allocates): vertices in a cell merge (averaged position and
    /// color), triangles that collapse are dropped. For LOD levels.
    pub fn simplified(&self, cell: f32) -> Mesh {
        use std::collections::HashMap;
        let inv = 1.0 / cell.max(1e-4);
        let key = |p: Vec3| ((p.x * inv).floor() as i32, (p.y * inv).floor() as i32, (p.z * inv).floor() as i32);
        let mut cells: HashMap<(i32, i32, i32), u32> = HashMap::new();
        let mut sums: Vec<(Vec3, Vec3, Vec3, f32, Vec2)> = Vec::new();
        let mut remap = Vec::with_capacity(self.vertices.len());
        for v in &self.vertices {
            let k = key(v.pos);
            let id = *cells.entry(k).or_insert_with(|| {
                sums.push((Vec3::ZERO, Vec3::ZERO, Vec3::ZERO, 0.0, Vec2::ZERO));
                (sums.len() - 1) as u32
            });
            let s = &mut sums[id as usize];
            s.0 += v.pos;
            s.1 += v.normal;
            s.2 += v.color;
            s.3 += 1.0;
            s.4 += v.uv;
            remap.push(id);
        }
        let mut out = Mesh::new();
        out.vertices = sums
            .iter()
            .map(|(p, n, c, k, uv)| Vertex { pos: *p / *k, normal: n.normalize_or_zero(), color: *c / *k, uv: *uv * (1.0 / *k) })
            .collect();
        for t in self.indices.chunks_exact(3) {
            let (a, b, c) = (remap[t[0] as usize], remap[t[1] as usize], remap[t[2] as usize]);
            if a != b && b != c && a != c {
                out.indices.extend_from_slice(&[a, b, c]);
            }
        }
        out.finish()
    }

    /// Unit-ish box centred at origin with half extents `h`, single color.
    pub fn cuboid(h: Vec3, color: Vec3) -> Self {
        let mut m = Mesh::new();
        m.push_box(-h, h, [color; 6]);
        m.finish()
    }

    /// Cube with a different color on each face (the classic test cube).
    pub fn color_cube(half: f32) -> Self {
        let mut m = Mesh::new();
        m.push_box(
            Vec3::splat(-half),
            Vec3::splat(half),
            [
                Vec3::new(0.9, 0.2, 0.2),
                Vec3::new(0.2, 0.9, 0.9),
                Vec3::new(0.2, 0.9, 0.2),
                Vec3::new(0.9, 0.2, 0.9),
                Vec3::new(0.2, 0.3, 0.9),
                Vec3::new(0.9, 0.9, 0.2),
            ],
        );
        m.finish()
    }

    /// Subdivided ground grid on the XZ plane (y = 0), shared vertices so the
    /// vertex colors can be painted (stains, decals baked in).
    pub fn grid(size_x: f32, size_z: f32, div_x: usize, div_z: usize, color: Vec3) -> Self {
        let mut m = Mesh::new();
        for iz in 0..=div_z {
            for ix in 0..=div_x {
                let x = (ix as f32 / div_x as f32 - 0.5) * size_x;
                let z = (iz as f32 / div_z as f32 - 0.5) * size_z;
                let uv = Vec2::new(ix as f32 / div_x as f32, iz as f32 / div_z as f32);
                m.vertices.push(Vertex { pos: Vec3::new(x, 0.0, z), normal: Vec3::Y, color, uv });
            }
        }
        let row = (div_x + 1) as u32;
        for iz in 0..div_z as u32 {
            for ix in 0..div_x as u32 {
                let i = iz * row + ix;
                // CCW seen from +Y.
                m.indices.extend_from_slice(&[i, i + row, i + 1, i + 1, i + row, i + row + 1]);
            }
        }
        m.finish()
    }

    /// Wedge (ramp) filling the box lo..hi. The slope rises along +X, from
    /// height `lo.y` at `lo.x` to `hi.y` at `hi.x`. Rotate with the model matrix.
    pub fn wedge(lo: Vec3, hi: Vec3, color: Vec3) -> Self {
        let mut m = Mesh::new();
        let p = |x: f32, y: f32, z: f32| Vec3::new(x, y, z);
        let (a, b) = (lo, hi);
        let side = color * 0.8;
        // Slope: from (a.x, a.y) to (b.x, b.y).
        m.push_quad(p(a.x, a.y, b.z), p(b.x, b.y, b.z), p(b.x, b.y, a.z), p(a.x, a.y, a.z), color);
        // Back (+X) wall
        m.push_quad(p(b.x, a.y, b.z), p(b.x, a.y, a.z), p(b.x, b.y, a.z), p(b.x, b.y, b.z), side);
        // Bottom
        m.push_quad(p(a.x, a.y, a.z), p(b.x, a.y, a.z), p(b.x, a.y, b.z), p(a.x, a.y, b.z), side);
        // Side triangles
        m.push_tri(p(a.x, a.y, b.z), p(b.x, a.y, b.z), p(b.x, b.y, b.z), side);
        m.push_tri(p(b.x, a.y, a.z), p(a.x, a.y, a.z), p(b.x, b.y, a.z), side);
        m.finish()
    }

    /// Low-poly UV sphere (smooth normals, for vertex shading).
    pub fn sphere(radius: f32, rings: usize, segments: usize, color: Vec3) -> Self {
        let mut m = Mesh::new();
        for r in 0..=rings {
            let th = r as f32 / rings as f32 * PI;
            for s in 0..=segments {
                let ph = s as f32 / segments as f32 * TAU;
                let n = Vec3::new(th.sin() * ph.cos(), th.cos(), th.sin() * ph.sin());
                let uv = Vec2::new(s as f32 / segments as f32, r as f32 / rings as f32);
                m.vertices.push(Vertex { pos: n * radius, normal: n, color, uv });
            }
        }
        let row = (segments + 1) as u32;
        for r in 0..rings as u32 {
            for s in 0..segments as u32 {
                let i = r * row + s;
                m.indices.extend_from_slice(&[i, i + 1, i + row, i + 1, i + row + 1, i + row]);
            }
        }
        m.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiled_uvs_repeat_by_meters() {
        let mut m = Mesh::cuboid(Vec3::new(2.0, 0.5, 1.0), Vec3::ONE);
        m.tile_uvs(1.0);
        // The top face spans 4 × 2 m: 4 × 2 repeats.
        let top: Vec<Vec2> = m.vertices.iter().filter(|v| v.normal.y > 0.5).map(|v| v.uv).collect();
        let span = |f: fn(&Vec2) -> f32| top.iter().map(f).fold(f32::MIN, f32::max) - top.iter().map(f).fold(f32::MAX, f32::min);
        assert!((span(|u| u.x) - 4.0).abs() < 1e-5 && (span(|u| u.y) - 2.0).abs() < 1e-5);
        // No face is mirrored, so normal maps stay right on every side.
        m.ensure_tangents();
        let w: Vec<f32> = m.tangents.iter().map(|t| t.w).collect();
        assert!(w.iter().all(|&x| x == w[0]), "{w:?}");
    }
}
