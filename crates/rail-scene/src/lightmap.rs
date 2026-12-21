//! Lightmaps (LightmapGI): light baked into textures for meshes that never
//! move. Each static mesh gets its own texture area (charts of its flat
//! parts, packed into pages); for every texel the baker traces rays through
//! the static geometry: the sun with its shadows, omni and spot lights with
//! theirs, the sky's ambient light with the occlusion of nearby surfaces,
//! and light bounced between surfaces. The result is the lit color.
//!
//! At load time a baked mesh is drawn with a copy whose texture coordinates
//! point into its page (`Shading::Baked`): the lit color shows as it is, and
//! moving things' sun shadows take away the sun's share of it (kept in the
//! texture's alpha).
//!
//! Files (next to the scene, `level.rscn` → `level.lightmap/`):
//! `lightmap.ron` (which node is where) and `page0.png`, `page1.png`, …
//! RGBA: rgb = lit color / 2 (sRGB in the filmic look), alpha = 0.5 + 0.5 ×
//! the share of the light that is not the sun's.
//!
//! The bake allocates freely (it runs once, on request); loading allocates
//! once; drawing allocates nothing.

use crate::tree::{NodeId, NodeKind, SceneTree};
use rail_math::{Mat4, Vec2, Vec3};
use rail_render::{Image, LocalLight, Mesh, MeshHandle, MeshStore, Shading, Surface, TextureHandle, TextureStore, Vertex};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// The lightmap file's version.
pub const VERSION: u32 = 1;

/// How a LightmapGI bakes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightmapSettings {
    /// Meters per lightmap texel (smaller: sharper shadows, longer bakes).
    pub texel: f32,
    /// Times light bounces between surfaces (0: direct light and sky only).
    pub bounces: u8,
    /// 0 low, 1 medium, 2 high: rays per texel.
    pub quality: u8,
}

impl LightmapSettings {
    pub const DEFAULT: LightmapSettings = LightmapSettings { texel: 0.1, bounces: 2, quality: 1 };

    /// Rays per texel for the sky and bounced light.
    pub fn rays(&self) -> u32 {
        match self.quality {
            0 => 24,
            1 => 64,
            _ => 160,
        }
    }

    /// Rays toward the sun and each light (soft shadows).
    pub fn shadow_rays(&self) -> u32 {
        match self.quality {
            0 => 2,
            1 => 6,
            _ => 12,
        }
    }
}

impl Default for LightmapSettings {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Most texels per page side.
pub const MAX_PAGE: u32 = 2048;
/// Most texels in all pages (the texel size grows to stay under it).
pub const MAX_TEXELS: u64 = 6_000_000;

/// One part of a mesh to bake: its triangles' color and texture.
#[derive(Clone, Debug)]
pub struct BakePart {
    /// Index range (into `BakeMesh::mesh.indices`).
    pub first: usize,
    pub count: usize,
    /// Node tint × material color (multiplies vertex colors and texture).
    pub color: Vec3,
    pub texture: Option<TextureHandle>,
    pub uv_scale: Vec2,
    pub uv_offset: Vec2,
    pub emission: Vec3,
    /// 0..1: metal reflects less light diffusely.
    pub metallic: f32,
}

/// A static mesh to bake.
#[derive(Clone, Debug)]
pub struct BakeMesh {
    /// The node's path (to find it at load time).
    pub path: String,
    pub model: Mat4,
    pub mesh: Mesh,
    /// Face normals (Flat shading) instead of the vertices'.
    pub flat: bool,
    pub parts: Vec<BakePart>,
}

/// The light to bake, as the renderers light the scene.
#[derive(Clone, Debug)]
pub struct BakeLight {
    /// Toward the sun, and its color (already × intensity).
    pub sun: Option<(Vec3, Vec3)>,
    /// Flat ambient (used without sky ambient).
    pub ambient: Vec3,
    /// The sky's ambient colors from above, the horizon and below (already
    /// scaled), or None for the flat ambient.
    pub sky: Option<(Vec3, Vec3, Vec3)>,
    /// Filmic look: colors are sRGB and lit in linear light.
    pub filmic: bool,
    /// Omni and spot lights (all of them).
    pub locals: Vec<LocalLight>,
}

/// Where a node's baked mesh is: its page and the texture coordinates of
/// each triangle's corners (3 per triangle, in the mesh's index order).
#[derive(Clone, Debug, PartialEq)]
pub struct BakedEntry {
    pub path: String,
    /// `mesh_key` of the mesh it was baked for.
    pub key: u64,
    pub page: u32,
    pub uvs: Vec<Vec2>,
}

/// A bake's result.
#[derive(Clone, Debug, Default)]
pub struct BakedLightmap {
    pub pages: Vec<Image>,
    pub entries: Vec<BakedEntry>,
    /// Baked for the filmic look (decoded that way).
    pub filmic: bool,
    /// The texel size it used (meters; larger than asked when it had to).
    pub texel: f32,
    /// Light probes: the light around points of a grid, for things that move.
    pub probes: Option<ProbeGrid>,
}

/// Light probes on a grid: at each point the light arriving from above,
/// from the sides and from below (like the sky's ambient, but with the
/// baked scene's bounced light and shade: under a roof it is dark, next to
/// a red wall it is red). Moving meshes are lit by the probes around them
/// instead of the plain ambient.
#[derive(Clone, Debug, PartialEq)]
pub struct ProbeGrid {
    /// The first probe's place, the distance between probes, and how many
    /// along x, y and z (x first, then z, then y).
    pub origin: Vec3,
    pub spacing: f32,
    pub dims: [u32; 3],
    /// Per probe: (from above, from the sides, from below), in the
    /// renderers' ambient colors (sRGB in the filmic look); None inside
    /// walls (left out when blending).
    pub values: Vec<Option<[Vec3; 3]>>,
}

impl ProbeGrid {
    fn index(&self, x: u32, y: u32, z: u32) -> usize {
        ((y * self.dims[2] + z) * self.dims[0] + x) as usize
    }

    /// The light at `p`: the probes around it blended (inside the grid's
    /// box; outside it the nearest ones), None when all of them are in walls.
    pub fn at(&self, p: Vec3) -> Option<[Vec3; 3]> {
        let g = (p - self.origin) * (1.0 / self.spacing.max(1e-4));
        let cell = |v: f32, n: u32| {
            let v = v.clamp(0.0, (n.max(1) - 1) as f32);
            let i = (v.floor() as u32).min(n.saturating_sub(2));
            (i, (v - i as f32).clamp(0.0, 1.0))
        };
        let (x, fx) = cell(g.x, self.dims[0]);
        let (y, fy) = cell(g.y, self.dims[1]);
        let (z, fz) = cell(g.z, self.dims[2]);
        let mut sum = [Vec3::ZERO; 3];
        let mut wsum = 0.0;
        for (dx, wx) in [(0, 1.0 - fx), (1, fx)] {
            for (dy, wy) in [(0, 1.0 - fy), (1, fy)] {
                for (dz, wz) in [(0, 1.0 - fz), (1, fz)] {
                    let (ix, iy, iz) = ((x + dx).min(self.dims[0] - 1), (y + dy).min(self.dims[1] - 1), (z + dz).min(self.dims[2] - 1));
                    let w = wx * wy * wz;
                    if w <= 0.0 {
                        continue;
                    }
                    if let Some(Some(v)) = self.values.get(self.index(ix, iy, iz)) {
                        for k in 0..3 {
                            sum[k] += v[k] * w;
                        }
                        wsum += w;
                    }
                }
            }
        }
        (wsum > 1e-4).then(|| sum.map(|c| c * (1.0 / wsum)))
    }
}

/// Identifies a mesh's shape (a baked mesh that changed shape is skipped).
pub fn mesh_key(m: &Mesh) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |x: u32| {
        h ^= x as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    eat(m.vertices.len() as u32);
    eat(m.indices.len() as u32);
    for v in &m.vertices {
        eat(v.pos.x.to_bits());
        eat(v.pos.y.to_bits());
        eat(v.pos.z.to_bits());
    }
    for &i in &m.indices {
        eat(i);
    }
    h
}

// ------------------------------------------------------------- unwrapping

/// A chart: triangles of one flat part of one mesh, laid out in texels.
struct Chart {
    mesh: usize,
    tris: Vec<usize>,
    /// Corner positions in the chart's texel space (3 per triangle).
    corners: Vec<Vec2>,
    w: u32,
    h: u32,
    /// Where it went: page, x, y (its top-left texel, padding included).
    page: u32,
    x: u32,
    y: u32,
}

const PAD: u32 = 2;

/// A corner position, rounded (to find neighbors).
type Corner = (i64, i64, i64);

fn tri_world(m: &BakeMesh, t: usize) -> [Vec3; 3] {
    let i = &m.mesh.indices[t * 3..t * 3 + 3];
    [0, 1, 2].map(|k| m.model.transform_point(m.mesh.vertices[i[k] as usize].pos))
}

fn face_normal(p: &[Vec3; 3]) -> Vec3 {
    (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero()
}

/// Split a mesh's triangles into flat charts (neighbors facing the same way).
fn charts_of(mi: usize, m: &BakeMesh, texel: f32, out: &mut Vec<Chart>) {
    let n = m.mesh.indices.len() / 3;
    let world: Vec<[Vec3; 3]> = (0..n).map(|t| tri_world(m, t)).collect();
    let normals: Vec<Vec3> = world.iter().map(face_normal).collect();
    // Neighbors by shared corner positions (cuboids split their vertices).
    let q = |p: Vec3| ((p.x * 1e4).round() as i64, (p.y * 1e4).round() as i64, (p.z * 1e4).round() as i64);
    let mut edges: std::collections::HashMap<(Corner, Corner), Vec<usize>> = std::collections::HashMap::new();
    for (t, p) in world.iter().enumerate() {
        for k in 0..3 {
            let (a, b) = (q(p[k]), q(p[(k + 1) % 3]));
            let key = if a < b { (a, b) } else { (b, a) };
            edges.entry(key).or_default().push(t);
        }
    }
    let mut done = vec![false; n];
    for seed in 0..n {
        if done[seed] || normals[seed] == Vec3::ZERO {
            done[seed] = true;
            continue;
        }
        let nn = normals[seed];
        let mut tris = vec![seed];
        done[seed] = true;
        let mut i = 0;
        while i < tris.len() {
            let t = tris[i];
            i += 1;
            for k in 0..3 {
                let (a, b) = (q(world[t][k]), q(world[t][(k + 1) % 3]));
                let key = if a < b { (a, b) } else { (b, a) };
                if let Some(list) = edges.get(&key) {
                    for &o in list {
                        if !done[o] && normals[o].dot(nn) > 0.98 {
                            done[o] = true;
                            tris.push(o);
                        }
                    }
                }
            }
        }
        // Lay it flat: a frame on the plane, axes along the world's when it can.
        let up = if nn.y.abs() < 0.9 { Vec3::Y } else { Vec3::Z };
        let tx = up.cross(nn).normalize_or_zero();
        let ty = nn.cross(tx).normalize_or_zero();
        let mut lo = Vec2::new(f32::MAX, f32::MAX);
        let mut hi = Vec2::new(f32::MIN, f32::MIN);
        let mut flat = Vec::with_capacity(tris.len() * 3);
        for &t in &tris {
            for p in world[t] {
                let v = Vec2::new(p.dot(tx), -p.dot(ty)) * (1.0 / texel);
                lo = Vec2::new(lo.x.min(v.x), lo.y.min(v.y));
                hi = Vec2::new(hi.x.max(v.x), hi.y.max(v.y));
                flat.push(v);
            }
        }
        // Too big for a page: this chart's texels get bigger.
        let room = (MAX_PAGE - 2 * PAD - 1) as f32;
        let size = hi - lo;
        let shrink = (room / size.x.max(size.y).max(1e-6)).min(1.0);
        let corners: Vec<Vec2> = flat.iter().map(|v| (*v - lo) * shrink + Vec2::new(PAD as f32, PAD as f32)).collect();
        let w = (size.x * shrink).ceil() as u32 + 2 * PAD + 1;
        let h = (size.y * shrink).ceil() as u32 + 2 * PAD + 1;
        out.push(Chart { mesh: mi, tris, corners, w, h, page: 0, x: 0, y: 0 });
    }
}

/// Shelf packing, tallest first. Returns the page sizes.
fn pack(charts: &mut [Chart]) -> Vec<(u32, u32)> {
    let area: u64 = charts.iter().map(|c| c.w as u64 * c.h as u64).sum();
    let widest = charts.iter().map(|c| c.w).max().unwrap_or(1);
    let side = ((area as f64 * 1.25).sqrt().ceil() as u32).max(widest).next_power_of_two().clamp(64, MAX_PAGE);
    let mut order: Vec<usize> = (0..charts.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse((charts[i].h, charts[i].w)));
    let mut pages: Vec<(u32, u32)> = vec![(side, 0)];
    let (mut x, mut y, mut shelf) = (0u32, 0u32, 0u32);
    for i in order {
        let c = &mut charts[i];
        if x + c.w > side {
            x = 0;
            y += shelf;
            shelf = 0;
        }
        if y + c.h > MAX_PAGE {
            pages.push((side, 0));
            x = 0;
            y = 0;
            shelf = 0;
        }
        c.page = (pages.len() - 1) as u32;
        c.x = x;
        c.y = y;
        x += c.w;
        shelf = shelf.max(c.h);
        let p = pages.last_mut().expect("a page");
        p.1 = p.1.max(y + c.h);
    }
    for p in &mut pages {
        p.1 = p.1.div_ceil(4) * 4;
    }
    pages
}

// ----------------------------------------------------------------- tracing

#[derive(Clone, Copy)]
struct Tri {
    a: Vec3,
    e1: Vec3,
    e2: Vec3,
    /// Its texels: page and corner positions in page pixels.
    page: u32,
    uv: [Vec2; 3],
}

#[derive(Clone, Copy)]
struct Node {
    lo: Vec3,
    hi: Vec3,
    /// Leaf: first triangle and count (count > 0); inner: left child at
    /// `first` (right is `first + 1`), count 0.
    first: u32,
    count: u32,
}

struct Bvh {
    tris: Vec<Tri>,
    nodes: Vec<Node>,
}

impl Bvh {
    fn build(mut tris: Vec<Tri>) -> Bvh {
        let mut nodes = vec![Node { lo: Vec3::ZERO, hi: Vec3::ZERO, first: 0, count: tris.len() as u32 }];
        let mut stack = vec![0usize];
        while let Some(ni) = stack.pop() {
            let (first, count) = (nodes[ni].first as usize, nodes[ni].count as usize);
            let (lo, hi) = bounds(&tris[first..first + count]);
            nodes[ni].lo = lo;
            nodes[ni].hi = hi;
            if count <= 4 {
                continue;
            }
            // Split at the middle of the longest axis of the centers.
            let c = |t: &Tri| t.a + (t.e1 + t.e2) * (1.0 / 3.0);
            let (mut clo, mut chi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
            for t in &tris[first..first + count] {
                let p = c(t);
                clo = clo.min(p);
                chi = chi.max(p);
            }
            let d = chi - clo;
            let axis = if d.x >= d.y && d.x >= d.z { 0 } else if d.y >= d.z { 1 } else { 2 };
            let get = |v: Vec3| match axis {
                0 => v.x,
                1 => v.y,
                _ => v.z,
            };
            let slice = &mut tris[first..first + count];
            slice.sort_by(|a, b| get(c(a)).total_cmp(&get(c(b))));
            let half = count / 2;
            let left = nodes.len();
            nodes.push(Node { lo, hi, first: first as u32, count: half as u32 });
            nodes.push(Node { lo, hi, first: (first + half) as u32, count: (count - half) as u32 });
            nodes[ni].first = left as u32;
            nodes[ni].count = 0;
            stack.push(left);
            stack.push(left + 1);
        }
        Bvh { tris, nodes }
    }

    /// The nearest hit before `tmax`: (triangle, distance, barycentric u, v).
    fn hit(&self, o: Vec3, d: Vec3, tmax: f32, any: bool) -> Option<(usize, f32, f32, f32)> {
        if self.tris.is_empty() {
            return None;
        }
        let inv = Vec3::new(1.0 / d.x, 1.0 / d.y, 1.0 / d.z);
        let mut best: Option<(usize, f32, f32, f32)> = None;
        let mut far = tmax;
        let mut stack = [0u32; 64];
        let mut sp = 1;
        while sp > 0 {
            sp -= 1;
            let n = &self.nodes[stack[sp] as usize];
            if !slab(n.lo, n.hi, o, inv, far) {
                continue;
            }
            if n.count > 0 {
                for ti in n.first..n.first + n.count {
                    let t = &self.tris[ti as usize];
                    if let Some((dist, u, v)) = intersect(t, o, d) {
                        if dist < far {
                            far = dist;
                            best = Some((ti as usize, dist, u, v));
                            if any {
                                return best;
                            }
                        }
                    }
                }
            } else if sp + 2 <= stack.len() {
                stack[sp] = n.first;
                stack[sp + 1] = n.first + 1;
                sp += 2;
            }
        }
        best
    }
}

fn bounds(tris: &[Tri]) -> (Vec3, Vec3) {
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for t in tris {
        for p in [t.a, t.a + t.e1, t.a + t.e2] {
            lo = lo.min(p);
            hi = hi.max(p);
        }
    }
    (lo - Vec3::splat(1e-4), hi + Vec3::splat(1e-4))
}

fn slab(lo: Vec3, hi: Vec3, o: Vec3, inv: Vec3, tmax: f32) -> bool {
    let (t1, t2) = ((lo.x - o.x) * inv.x, (hi.x - o.x) * inv.x);
    let (mut tn, mut tf) = (t1.min(t2), t1.max(t2));
    let (t1, t2) = ((lo.y - o.y) * inv.y, (hi.y - o.y) * inv.y);
    tn = tn.max(t1.min(t2));
    tf = tf.min(t1.max(t2));
    let (t1, t2) = ((lo.z - o.z) * inv.z, (hi.z - o.z) * inv.z);
    tn = tn.max(t1.min(t2));
    tf = tf.min(t1.max(t2));
    tf >= tn.max(0.0) && tn <= tmax
}

/// Möller–Trumbore: distance and barycentrics (both sides of the triangle).
fn intersect(t: &Tri, o: Vec3, d: Vec3) -> Option<(f32, f32, f32)> {
    let p = d.cross(t.e2);
    let det = t.e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - t.a;
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let qv = s.cross(t.e1);
    let v = d.dot(qv) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let dist = t.e2.dot(qv) * inv;
    (dist > 1e-5).then_some((dist, u, v))
}

/// Small, fast, repeatable random numbers.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03)
    }
    fn f(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// A frame (t, b) around unit `n`.
fn frame(n: Vec3) -> (Vec3, Vec3) {
    let a = if n.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
    let t = a.cross(n).normalize_or_zero();
    (t, n.cross(t))
}

/// A direction around `n`, more of them near it (cosine-weighted).
fn cosine_dir(n: Vec3, r: &mut Rng) -> Vec3 {
    let (t, b) = frame(n);
    let (u1, u2) = (r.f(), r.f());
    let rr = u1.sqrt();
    let phi = 6.283_185_5 * u2;
    (t * (rr * phi.cos()) + b * (rr * phi.sin()) + n * (1.0 - u1).max(0.0).sqrt()).normalize_or_zero()
}

/// A direction within `angle` radians of unit `d`.
fn cone_dir(d: Vec3, angle: f32, r: &mut Rng) -> Vec3 {
    let (t, b) = frame(d);
    let rr = r.f().sqrt() * angle.tan();
    let phi = 6.283_185_5 * r.f();
    (d + t * (rr * phi.cos()) + b * (rr * phi.sin())).normalize_or_zero()
}

/// One lightmap texel's surface point.
#[derive(Clone, Copy, Default)]
struct Sample {
    valid: bool,
    pos: Vec3,
    normal: Vec3,
    /// In the look's light space (linear in the filmic look).
    albedo: Vec3,
    emission: Vec3,
    /// Diffuse share for direct light (metal reflects less).
    kd: f32,
    /// Its chart (smoothing stays inside one).
    chart: u32,
}

fn lin(c: Vec3, filmic: bool) -> Vec3 {
    if filmic {
        Vec3::new(rail_render::env::srgb_to_linear(c.x), rail_render::env::srgb_to_linear(c.y), rail_render::env::srgb_to_linear(c.z))
    } else {
        c
    }
}

fn lum(c: Vec3) -> f32 {
    c.x * 0.2126 + c.y * 0.7152 + c.z * 0.0722
}

/// Ambient light for a surface facing `n`, as the renderers give it.
fn ambient_for(l: &BakeLight, n: Vec3) -> Vec3 {
    let c = match l.sky {
        None => l.ambient,
        Some((u, h, d)) => {
            let y = n.y.clamp(-1.0, 1.0);
            if y >= 0.0 {
                h.lerp(u, y)
            } else {
                h.lerp(d, -y)
            }
        }
    };
    lin(c, l.filmic)
}

fn sample_texture(img: &Image, uv: Vec2) -> Vec3 {
    if img.w == 0 || img.h == 0 {
        return Vec3::ONE;
    }
    let (u, v) = (uv.x - uv.x.floor(), uv.y - uv.y.floor());
    let x = ((u * img.w as f32) as u32).min(img.w - 1);
    let y = ((v * img.h as f32) as u32).min(img.h - 1);
    let p = img.get(x, y);
    Vec3::new(((p >> 16) & 255) as f32, ((p >> 8) & 255) as f32, (p & 255) as f32) * (1.0 / 255.0)
}

/// Barycentrics of `p` in 2D triangle (a, b, c).
fn bary(p: Vec2, a: Vec2, b: Vec2, c: Vec2) -> Option<(f32, f32, f32)> {
    let d = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
    if d.abs() < 1e-12 {
        return None;
    }
    let w1 = ((p.x - a.x) * (c.y - a.y) - (c.x - a.x) * (p.y - a.y)) / d;
    let w2 = ((b.x - a.x) * (p.y - a.y) - (p.x - a.x) * (b.y - a.y)) / d;
    Some((1.0 - w1 - w2, w1, w2))
}

/// Run `f(i)` for every i in 0..n on all cores, in order-independent chunks;
/// `f` writes its own slot. Stops early (leaving defaults) when cancelled.
fn par_fill<T: Send + Copy + Default>(n: usize, cancel: &AtomicBool, done: &AtomicU32, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let mut out = vec![T::default(); n];
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 32);
    let chunk = 256;
    let next = AtomicU32::new(0);
    let slots: Vec<std::sync::Mutex<&mut [T]>> = out.chunks_mut(chunk).map(std::sync::Mutex::new).collect();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let c = next.fetch_add(1, Ordering::Relaxed) as usize;
                let Some(slot) = slots.get(c) else { return };
                let Ok(mut part) = slot.lock() else { return };
                for (k, o) in part.iter_mut().enumerate() {
                    *o = f(c * chunk + k);
                }
                done.fetch_add(part.len() as u32, Ordering::Relaxed);
            });
        }
    });
    drop(slots);
    out
}

/// Progress of a bake, 0..1000, and a way to stop it.
#[derive(Debug, Default)]
pub struct BakeProgress {
    pub permille: AtomicU32,
    pub cancel: AtomicBool,
}

/// Bake `meshes` under `light`. Errors: nothing to bake, or cancelled.
pub fn bake(meshes: &[BakeMesh], textures: &TextureStore, light: &BakeLight, settings: LightmapSettings, progress: &BakeProgress) -> Result<BakedLightmap, String> {
    if meshes.is_empty() {
        return Err("no static meshes to bake (MeshInstance3D nodes that never move)".into());
    }
    // Texel size: as asked, bigger if there would be too many texels.
    let area: f64 = meshes.iter().map(|m| (0..m.mesh.indices.len() / 3).map(|t| {
        let p = tri_world(m, t);
        ((p[1] - p[0]).cross(p[2] - p[0]).length() * 0.5) as f64
    }).sum::<f64>()).sum();
    let mut texel = settings.texel.clamp(0.005, 10.0);
    let wanted = area / (texel as f64 * texel as f64);
    if wanted > MAX_TEXELS as f64 {
        texel *= (wanted / MAX_TEXELS as f64).sqrt() as f32 * 1.05;
    }
    let mut charts = Vec::new();
    for (i, m) in meshes.iter().enumerate() {
        charts_of(i, m, texel, &mut charts);
    }
    let pages = pack(&mut charts);
    // Page pixel coordinates of each triangle corner, per mesh.
    let mut corner_px: Vec<Vec<Vec2>> = meshes.iter().map(|m| vec![Vec2::ZERO; m.mesh.indices.len()]).collect();
    let mut tri_page: Vec<Vec<u32>> = meshes.iter().map(|m| vec![0; m.mesh.indices.len() / 3]).collect();
    for c in &charts {
        for (k, &t) in c.tris.iter().enumerate() {
            for j in 0..3 {
                corner_px[c.mesh][t * 3 + j] = c.corners[k * 3 + j] + Vec2::new(c.x as f32, c.y as f32);
            }
            tri_page[c.mesh][t] = c.page;
        }
    }
    // Surface points of every texel.
    let page_base: Vec<usize> = pages.iter().scan(0usize, |acc, p| {
        let b = *acc;
        *acc += (p.0 * p.1) as usize;
        Some(b)
    }).collect();
    let total: usize = pages.iter().map(|p| (p.0 * p.1) as usize).sum();
    let mut samples = vec![Sample::default(); total];
    let mut dist = vec![f32::MAX; total];
    for (ci, c) in charts.iter().enumerate() {
        let m = &meshes[c.mesh];
        let (pw, ph) = pages[c.page as usize];
        for &t in &c.tris {
            let idx = &m.mesh.indices[t * 3..t * 3 + 3];
            let v = [0, 1, 2].map(|k| &m.mesh.vertices[idx[k] as usize]);
            let world = tri_world(m, t);
            let face = face_normal(&world);
            let nrm = [0, 1, 2].map(|k| m.model.transform_vector(v[k].normal).normalize_or_zero());
            let part = m.parts.iter().find(|p| t * 3 >= p.first && t * 3 < p.first + p.count);
            let px = [0, 1, 2].map(|k| corner_px[c.mesh][t * 3 + k]);
            let lo = px[0].min(px[1]).min(px[2]);
            let hi = px[0].max(px[1]).max(px[2]);
            let (x0, y0) = ((lo.x - 1.0).floor().max(0.0) as u32, (lo.y - 1.0).floor().max(0.0) as u32);
            let (x1, y1) = (((hi.x + 1.0).ceil() as u32).min(pw - 1), ((hi.y + 1.0).ceil() as u32).min(ph - 1));
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                    let Some((w0, w1, w2)) = bary(p, px[0], px[1], px[2]) else { continue };
                    // Inside: distance 0; just outside: the nearest point on it.
                    let inside = w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0;
                    let (c0, c1, c2) = if inside {
                        (w0, w1, w2)
                    } else {
                        let (a, b, cc) = (w0.max(0.0), w1.max(0.0), w2.max(0.0));
                        let s = (a + b + cc).max(1e-6);
                        (a / s, b / s, cc / s)
                    };
                    let q = px[0] * c0 + px[1] * c1 + px[2] * c2;
                    let d = if inside { 0.0 } else { (q - p).length() };
                    if d > 1.0 {
                        continue;
                    }
                    let i = page_base[c.page as usize] + (y * pw + x) as usize;
                    if d >= dist[i] {
                        continue;
                    }
                    dist[i] = d;
                    let pos = world[0] * c0 + world[1] * c1 + world[2] * c2;
                    let normal = if m.flat { face } else { (nrm[0] * c0 + nrm[1] * c1 + nrm[2] * c2).normalize_or_zero() };
                    let normal = if normal.dot(face) < 0.0 && m.flat { -normal } else { normal };
                    let vcol = v[0].color * c0 + v[1].color * c1 + v[2].color * c2;
                    let (mut albedo, mut emission, mut metal) = (vcol, Vec3::ZERO, 0.0);
                    if let Some(part) = part {
                        albedo = albedo.mul_elem(part.color);
                        if let Some(img) = part.texture.and_then(|h| textures.get(h)) {
                            let uv = v[0].uv * c0 + v[1].uv * c1 + v[2].uv * c2;
                            let uv = Vec2::new(uv.x * part.uv_scale.x + part.uv_offset.x, uv.y * part.uv_scale.y + part.uv_offset.y);
                            albedo = albedo.mul_elem(sample_texture(img, uv));
                        }
                        emission = part.emission;
                        metal = part.metallic.clamp(0.0, 1.0);
                    }
                    let kd = if light.filmic { 1.0 - metal } else { 1.0 - 0.7 * metal };
                    samples[i] = Sample { valid: true, pos, normal, albedo: lin(albedo, light.filmic), emission: lin(emission, light.filmic), kd, chart: ci as u32 };
                }
            }
        }
    }
    drop(dist);
    // The static triangles, for the rays.
    let mut tris = Vec::new();
    for (mi, m) in meshes.iter().enumerate() {
        for t in 0..m.mesh.indices.len() / 3 {
            let p = tri_world(m, t);
            tris.push(Tri { a: p[0], e1: p[1] - p[0], e2: p[2] - p[0], page: tri_page[mi][t], uv: [0, 1, 2].map(|k| corner_px[mi][t * 3 + k]) });
        }
    }
    let bvh = Bvh::build(tris);
    let (lo, hi) = bounds(&bvh.tris);
    let extent = (hi - lo).length().max(1.0);
    let eps = (texel * 0.05).max(1e-3);
    let rays = settings.rays();
    let shadow_rays = settings.shadow_rays();
    let passes = 1 + settings.bounces as u32;
    let work = (total as u64 * passes as u64).max(1);
    let done = AtomicU32::new(0);
    let report = |base: u64| {
        let d = done.load(Ordering::Relaxed) as u64 + base;
        progress.permille.store((d * 1000 / work).min(999) as u32, Ordering::Relaxed);
    };
    // 1. Direct light: (sun, sky + lights), each as light arriving.
    let sun = light.sun.map(|(d, c)| (d.normalize_or_zero(), lin(c, light.filmic)));
    let direct: Vec<(Vec3, Vec3)> = {
        let f = |i: usize| -> (Vec3, Vec3) {
            let s = &samples[i];
            if !s.valid {
                return (Vec3::ZERO, Vec3::ZERO);
            }
            let mut r = Rng::new(i as u64 * 7 + 1);
            let o = s.pos + s.normal * eps;
            let mut e_sun = Vec3::ZERO;
            if let Some((d, c)) = sun {
                let ndl = s.normal.dot(d);
                if ndl > 0.0 {
                    let mut lit = 0;
                    for _ in 0..shadow_rays {
                        let dir = cone_dir(d, 0.02, &mut r);
                        if bvh.hit(o, dir, extent * 2.0, true).is_none() {
                            lit += 1;
                        }
                    }
                    e_sun = c * (ndl * lit as f32 / shadow_rays as f32);
                }
            }
            let mut e = Vec3::ZERO;
            for l in &light.locals {
                let reach = l.diffuse(s.pos, s.normal);
                if reach == Vec3::ZERO {
                    continue;
                }
                let mut lit = 0;
                for _ in 0..shadow_rays {
                    let jitter = Vec3::new(r.f() - 0.5, r.f() - 0.5, r.f() - 0.5) * 0.1;
                    let to = l.pos + jitter - o;
                    let len = to.length();
                    if len < 1e-4 || bvh.hit(o, to * (1.0 / len), len - 1e-3, true).is_none() {
                        lit += 1;
                    }
                }
                e += lin(reach, light.filmic) * (lit as f32 / shadow_rays as f32);
            }
            // The sky: its ambient, less where nearby surfaces hide it.
            let mut open = 0;
            for _ in 0..rays {
                let dir = cosine_dir(s.normal, &mut r);
                if bvh.hit(o, dir, extent * 2.0, true).is_none() {
                    open += 1;
                }
            }
            e += ambient_for(light, s.normal) * (open as f32 / rays as f32);
            (e_sun, e)
        };
        let d = std::thread::scope(|sc| {
            let h = sc.spawn(|| par_fill(total, &progress.cancel, &done, f));
            while !h.is_finished() {
                report(0);
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            h.join().map_err(|_| "the bake stopped with an error".to_string())
        })?;
        d
    };
    if progress.cancel.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    // Light leaving each texel (diffuse), for the bounces.
    let out_of = |i: usize, e_in: Vec3| -> Vec3 {
        let s = &samples[i];
        s.albedo.mul_elem(e_in) + s.emission
    };
    let mut gather: Vec<Vec3> = (0..total).map(|i| {
        let (es, e) = direct[i];
        if samples[i].valid {
            out_of(i, es * samples[i].kd + e)
        } else {
            Vec3::ZERO
        }
    }).collect();
    let mut indirect = vec![Vec3::ZERO; total];
    // 2. Bounces: light from the surfaces the rays hit.
    let lookup = |g: &[Vec3], ti: usize, u: f32, v: f32| -> Vec3 {
        let t = &bvh.tris[ti];
        let p = t.uv[0] * (1.0 - u - v) + t.uv[1] * u + t.uv[2] * v;
        let (pw, ph) = pages[t.page as usize];
        let x = (p.x as u32).min(pw - 1);
        let y = (p.y as u32).min(ph - 1);
        g[page_base[t.page as usize] + (y * pw + x) as usize]
    };
    for b in 0..settings.bounces as u64 {
        let base = total as u64 * (b + 1);
        let g = &gather;
        let f = |i: usize| -> Vec3 {
            let s = &samples[i];
            if !s.valid {
                return Vec3::ZERO;
            }
            let mut r = Rng::new((i as u64) * 131 + b * 977 + 5);
            let o = s.pos + s.normal * eps;
            let mut sum = Vec3::ZERO;
            for _ in 0..rays {
                let dir = cosine_dir(s.normal, &mut r);
                if let Some((ti, _, u, v)) = bvh.hit(o, dir, extent * 2.0, false) {
                    sum += lookup(g, ti, u, v);
                }
            }
            sum * (1.0 / rays as f32)
        };
        done.store(0, Ordering::Relaxed);
        let next = std::thread::scope(|sc| {
            let h = sc.spawn(|| par_fill(total, &progress.cancel, &done, f));
            while !h.is_finished() {
                report(base);
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            h.join().map_err(|_| "the bake stopped with an error".to_string())
        })?;
        if progress.cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        indirect = smooth(&next, &samples, &pages, &page_base);
        gather = (0..total).map(|i| {
            let (es, e) = direct[i];
            if samples[i].valid {
                out_of(i, es * samples[i].kd + e + indirect[i])
            } else {
                Vec3::ZERO
            }
        }).collect();
    }
    // Light probes: light arriving at grid points from what the rays hit
    // (the baked light leaving it) or from the sky.
    let probes = {
        let margin = 2.0;
        let lo_p = Vec3::new(lo.x, lo.y + 0.5, lo.z);
        let hi_p = Vec3::new(hi.x, hi.y + margin, hi.z);
        let size = hi_p - lo_p;
        let mut spacing = 2.0f32;
        let count = |s: f32| {
            let d = |v: f32| (v / s).ceil().max(0.0) as u32 + 1;
            [d(size.x), d(size.y.max(0.0)), d(size.z)]
        };
        let mut dims = count(spacing);
        while dims[0] as u64 * dims[1] as u64 * dims[2] as u64 > 16_384 {
            spacing *= 1.25;
            dims = count(spacing);
        }
        let n = (dims[0] * dims[1] * dims[2]) as usize;
        let g = &gather;
        let f = |i: usize| -> ([Vec3; 3], bool) {
            let (x, rest) = (i as u32 % dims[0], i as u32 / dims[0]);
            let (z, y) = (rest % dims[2], rest / dims[2]);
            let p = lo_p + Vec3::new(x as f32, y as f32, z as f32) * spacing;
            let mut r = Rng::new(i as u64 * 31 + 7);
            let normals = [Vec3::Y, Vec3::X, -Vec3::X, Vec3::Z, -Vec3::Z, -Vec3::Y];
            let mut e = [Vec3::ZERO; 6];
            let mut back = 0;
            for _ in 0..rays {
                let zz = 1.0 - 2.0 * r.f();
                let rr = (1.0 - zz * zz).max(0.0).sqrt();
                let phi = 6.283_185_5 * r.f();
                let dir = Vec3::new(rr * phi.cos(), zz, rr * phi.sin());
                let l = match bvh.hit(p, dir, extent * 2.0, false) {
                    Some((ti, _, u, v)) => {
                        let t = &bvh.tris[ti];
                        if t.e1.cross(t.e2).dot(dir) > 0.0 {
                            back += 1;
                        }
                        lookup(g, ti, u, v)
                    }
                    None => ambient_for(light, dir),
                };
                for (k, nn) in normals.iter().enumerate() {
                    e[k] += l * dir.dot(*nn).max(0.0);
                }
            }
            let k = 4.0 / rays as f32;
            let side = (e[1] + e[2] + e[3] + e[4]) * (0.25 * k);
            // Inside a wall: most rays see the backs of faces.
            ([e[0] * k, side, e[5] * k], back * 3 < rays)
        };
        let vals = par_fill(n, &progress.cancel, &AtomicU32::new(0), f);
        let to_space = |c: Vec3| if light.filmic { Vec3::new(rail_render::env::linear_to_srgb(c.x), rail_render::env::linear_to_srgb(c.y), rail_render::env::linear_to_srgb(c.z)) } else { c };
        Some(ProbeGrid { origin: lo_p, spacing, dims, values: vals.into_iter().map(|(v, ok)| ok.then(|| v.map(to_space))).collect() })
    };
    // 3. The lit color and the share that is not the sun's.
    let sky_and_lights: Vec<Vec3> = smooth(&direct.iter().map(|d| d.1).collect::<Vec<_>>(), &samples, &pages, &page_base);
    let mut images = Vec::with_capacity(pages.len());
    for (pi, &(pw, ph)) in pages.iter().enumerate() {
        let mut lit = vec![None; (pw * ph) as usize];
        for (k, slot) in lit.iter_mut().enumerate() {
            let i = page_base[pi] + k;
            let s = &samples[i];
            if !s.valid {
                continue;
            }
            let (es, _) = direct[i];
            let rest = s.albedo.mul_elem(sky_and_lights[i] + indirect[i]) + s.emission;
            let sun_part = s.albedo.mul_elem(es * s.kd);
            let total_c = rest + sun_part;
            let share = if lum(total_c) > 1e-6 { (lum(rest) / lum(total_c)).clamp(0.0, 1.0) } else { 1.0 };
            *slot = Some((total_c, share));
        }
        // Fill the empty texels around charts from their neighbors (no dark
        // seams where the texture is blended).
        for _ in 0..PAD + 1 {
            let prev = lit.clone();
            for y in 0..ph {
                for x in 0..pw {
                    let k = (y * pw + x) as usize;
                    if prev[k].is_some() {
                        continue;
                    }
                    let (mut sum, mut share, mut n) = (Vec3::ZERO, 0.0, 0.0);
                    for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1), (-1, -1), (1, 1), (-1, 1), (1, -1)] {
                        let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                        if nx < 0 || ny < 0 || nx >= pw as i32 || ny >= ph as i32 {
                            continue;
                        }
                        if let Some((c, s)) = prev[(ny as u32 * pw + nx as u32) as usize] {
                            sum += c;
                            share += s;
                            n += 1.0;
                        }
                    }
                    if n > 0.0 {
                        lit[k] = Some((sum * (1.0 / n), share / n));
                    }
                }
            }
        }
        let mut img = Image::new(pw, ph, 0xff00_0000);
        for (k, v) in lit.iter().enumerate() {
            if let Some((c, share)) = v {
                img.px[k] = encode(*c, *share, light.filmic);
            }
        }
        images.push(img);
    }
    progress.permille.store(1000, Ordering::Relaxed);
    // Where each mesh's triangle corners are, 0..1 in their page.
    let entries = meshes
        .iter()
        .enumerate()
        .map(|(mi, m)| {
            let page = tri_page[mi].first().copied().unwrap_or(0);
            let uvs = corner_px[mi]
                .iter()
                .enumerate()
                .map(|(k, p)| {
                    let (pw, ph) = pages[tri_page[mi].get(k / 3).copied().unwrap_or(page) as usize];
                    Vec2::new(p.x / pw as f32, p.y / ph as f32)
                })
                .collect();
            BakedEntry { path: m.path.clone(), key: mesh_key(&m.mesh), page, uvs }
        })
        .collect();
    Ok(BakedLightmap { pages: images, entries, filmic: light.filmic, texel, probes })
}

/// Soften noise: each texel with its neighbors of the same chart facing the
/// same way (3×3).
fn smooth(v: &[Vec3], samples: &[Sample], pages: &[(u32, u32)], base: &[usize]) -> Vec<Vec3> {
    let mut out = v.to_vec();
    for (pi, &(pw, ph)) in pages.iter().enumerate() {
        for y in 0..ph {
            for x in 0..pw {
                let i = base[pi] + (y * pw + x) as usize;
                let s = &samples[i];
                if !s.valid {
                    continue;
                }
                let (mut sum, mut n) = (Vec3::ZERO, 0.0);
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                        if nx < 0 || ny < 0 || nx >= pw as i32 || ny >= ph as i32 {
                            continue;
                        }
                        let j = base[pi] + (ny as u32 * pw + nx as u32) as usize;
                        let o = &samples[j];
                        if o.valid && o.chart == s.chart && o.normal.dot(s.normal) > 0.9 {
                            sum += v[j];
                            n += 1.0;
                        }
                    }
                }
                if n > 0.0 {
                    out[i] = sum * (1.0 / n);
                }
            }
        }
    }
    out
}

/// A texel: rgb = color / 2 (sRGB in the filmic look), alpha = 0.5 + 0.5 × share.
fn encode(c: Vec3, share: f32, filmic: bool) -> u32 {
    let e = |x: f32| {
        let x = (x * 0.5).clamp(0.0, 1.0);
        let x = if filmic { rail_render::env::linear_to_srgb(x) } else { x };
        (x * 255.0).round() as u32
    };
    let a = ((0.5 + 0.5 * share.clamp(0.0, 1.0)) * 255.0).round() as u32;
    (a << 24) | (e(c.x) << 16) | (e(c.y) << 8) | e(c.z)
}

/// What a texel stores, back as (color, share) (for tests and tools).
pub fn decode(px: u32, filmic: bool) -> (Vec3, f32) {
    let d = |b: u32| {
        let x = (b & 255) as f32 / 255.0;
        (if filmic { rail_render::env::srgb_to_linear(x) } else { x }) * 2.0
    };
    (Vec3::new(d(px >> 16), d(px >> 8), d(px)), (((px >> 24) as f32 / 255.0) * 2.0 - 1.0).clamp(0.0, 1.0))
}

// ------------------------------------------------------------ files, load

/// Where a scene's lightmap goes: `level.rscn` → `level.lightmap/`.
pub fn lightmap_dir(scene: &Path) -> PathBuf {
    let stem = scene.file_stem().and_then(|s| s.to_str()).unwrap_or("scene");
    scene.with_file_name(format!("{stem}.lightmap"))
}

/// Write a bake into `dir` (pages and `lightmap.ron`); old pages go.
pub fn save(dir: &Path, b: &BakedLightmap) -> Result<(), String> {
    use rail_assets::value::Value;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with("page") && n.ends_with(".png") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    for (i, img) in b.pages.iter().enumerate() {
        let p = dir.join(format!("page{i}.png"));
        std::fs::write(&p, rail_assets::png::encode_rgba(&img.px, img.w as usize, img.h as usize)).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let entries = b
        .entries
        .iter()
        .map(|e| {
            let uv: Vec<Value> = e.uvs.iter().flat_map(|v| [Value::num(round6(v.x)), Value::num(round6(v.y))]).collect();
            Value::st("", vec![("path", Value::str(&e.path)), ("key", Value::str(&format!("{:016x}", e.key))), ("page", Value::num(e.page)), ("uv", Value::List(uv))])
        })
        .collect();
    let mut fields = vec![
        ("version", Value::num(VERSION)),
        ("filmic", Value::Bool(b.filmic)),
        ("texel", Value::num(b.texel)),
        ("pages", Value::num(b.pages.len() as u32)),
        ("entries", Value::List(entries)),
    ];
    if let Some(p) = &b.probes {
        // 9 numbers per probe (above, sides, below); -1 first: in a wall.
        let vals: Vec<Value> = p
            .values
            .iter()
            .flat_map(|v| match v {
                Some(c) => c.iter().flat_map(|x| [x.x, x.y, x.z]).map(|f| Value::num((f as f64 * 1e4).round() / 1e4)).collect::<Vec<_>>(),
                None => (0..9).map(|k| Value::num(if k == 0 { -1.0 } else { 0.0 })).collect(),
            })
            .collect();
        fields.push((
            "probes",
            Value::st("", vec![("origin", Value::tup(&[p.origin.x, p.origin.y, p.origin.z])), ("spacing", Value::num(p.spacing)), ("dims", Value::tup(&[p.dims[0] as f32, p.dims[1] as f32, p.dims[2] as f32])), ("values", Value::List(vals))]),
        ));
    }
    let v = Value::st("Lightmap", fields);
    let p = dir.join("lightmap.ron");
    std::fs::write(&p, rail_assets::value::to_ron(&v)).map_err(|e| format!("{}: {e}", p.display()))
}

fn round6(x: f32) -> f64 {
    (x as f64 * 1e6).round() / 1e6
}

/// Read a bake back (`save`'s files).
pub fn load(dir: &Path) -> Result<BakedLightmap, String> {
    let p = dir.join("lightmap.ron");
    let src = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let v = rail_assets::value::parse_ron(&src).map_err(|e| format!("{}: {e}", p.display()))?;
    if v.get("version").and_then(|x| x.as_u32()) != Some(VERSION) {
        return Err(format!("{}: made by another version of Rail; bake again", p.display()));
    }
    let n = v.get("pages").and_then(|x| x.as_u32()).unwrap_or(0);
    let mut pages = Vec::new();
    for i in 0..n {
        let f = dir.join(format!("page{i}.png"));
        pages.push(rail_assets::png::load(&f.to_string_lossy())?);
    }
    let mut entries = Vec::new();
    for e in v.get("entries").map(|x| x.items()).unwrap_or(&[]) {
        let path = e.get("path").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let key = e.get("key").and_then(|x| x.as_str()).and_then(|s| u64::from_str_radix(s, 16).ok()).unwrap_or(0);
        let page = e.get("page").and_then(|x| x.as_u32()).unwrap_or(0);
        let nums: Vec<f32> = e.get("uv").map(|x| x.items()).unwrap_or(&[]).iter().filter_map(|x| x.as_f32()).collect();
        let uvs = nums.chunks_exact(2).map(|c| Vec2::new(c[0], c[1])).collect();
        entries.push(BakedEntry { path, key, page, uvs });
    }
    Ok(BakedLightmap {
        pages,
        entries,
        filmic: v.get("filmic").and_then(|x| x.as_bool()).unwrap_or(false),
        texel: v.get("texel").and_then(|x| x.as_f32()).unwrap_or(0.1),
        probes: v.get("probes").and_then(|p| {
            let o = p.get("origin")?.floats::<3>()?;
            let d = p.get("dims")?.floats::<3>()?;
            let dims = [d[0] as u32, d[1] as u32, d[2] as u32];
            let nums: Vec<f32> = p.get("values")?.items().iter().filter_map(|x| x.as_f32()).collect();
            if nums.len() != (dims[0] * dims[1] * dims[2]) as usize * 9 || dims.contains(&0) {
                return None;
            }
            let values = nums.chunks_exact(9).map(|c| (c[0] >= 0.0).then(|| [Vec3::new(c[0], c[1], c[2]), Vec3::new(c[3], c[4], c[5]), Vec3::new(c[6], c[7], c[8])])).collect();
            Some(ProbeGrid { origin: Vec3::new(o[0], o[1], o[2]), spacing: p.get("spacing")?.as_f32()?, dims, values })
        }),
    })
}

/// The mesh to draw for a baked node: its triangles (one vertex per
/// corner), white, with the page's texture coordinates.
pub fn baked_mesh(src: &Mesh, uvs: &[Vec2]) -> Option<Mesh> {
    if uvs.len() != src.indices.len() {
        return None;
    }
    let mut m = Mesh::new();
    m.vertices.reserve(src.indices.len());
    m.indices.reserve(src.indices.len());
    for (k, &i) in src.indices.iter().enumerate() {
        let v = src.vertices.get(i as usize)?;
        m.vertices.push(Vertex { pos: v.pos, normal: v.normal, color: Vec3::ONE, uv: uvs[k] });
        m.indices.push(k as u32);
    }
    m.bounds_center = src.bounds_center;
    m.bounds_radius = src.bounds_radius;
    Some(m)
}

/// A baked node: its node (None while not found), baked mesh, page, path
/// and the mesh key it was baked for.
#[derive(Clone, Debug)]
struct LitNode {
    id: Option<NodeId>,
    mesh: MeshHandle,
    page: TextureHandle,
    path: String,
    key: u64,
}

/// Loaded lightmaps of a scene: which nodes draw which baked mesh.
#[derive(Clone, Debug, Default)]
pub struct Lightmaps {
    nodes: Vec<LitNode>,
    /// Light probes for the meshes that move.
    pub probes: Option<ProbeGrid>,
    /// Baked for the filmic look.
    pub filmic: bool,
    /// Nodes in the file that are not in the scene or changed shape.
    pub stale: Vec<String>,
}

impl Lightmaps {
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Nodes drawn with baked light.
    pub fn len(&self) -> usize {
        self.nodes.iter().filter(|n| n.id.is_some()).count()
    }
    /// The baked mesh and page of `id`, if it has one.
    pub fn of(&self, id: NodeId) -> Option<(MeshHandle, TextureHandle)> {
        self.nodes.iter().find(|n| n.id == Some(id)).map(|n| (n.mesh, n.page))
    }
    /// The probes' light at `p` (for a moving mesh there), if any.
    pub fn ambient_at(&self, p: Vec3) -> Option<[Vec3; 3]> {
        self.probes.as_ref()?.at(p)
    }

    /// A baked node's draw: its own mesh, lit by its page.
    pub fn surface(&self, id: NodeId) -> Option<(MeshHandle, Surface)> {
        self.of(id).map(|(m, t)| (m, Surface { texture: Some(t), ..Surface::PLAIN }))
    }
    /// Find the nodes again (a new tree: undo, reload) by their paths;
    /// a node whose mesh changed shape is left unlit (`stale`).
    pub fn remap(&mut self, tree: &SceneTree, root: NodeId, meshes: &MeshStore) {
        self.stale.clear();
        for n in &mut self.nodes {
            n.id = tree.get_node(root, &n.path).filter(|&id| match tree.get(id).map(|x| x.kind) {
                Some(NodeKind::MeshInstance { mesh, .. }) => meshes.get(mesh).is_some_and(|m| mesh_key(m) == n.key),
                _ => false,
            });
            if n.id.is_none() {
                self.stale.push(n.path.clone());
            }
        }
    }
}

/// Put a bake's pages into textures (`add_texture`) and make each baked
/// node's mesh in `meshes` (nodes found by path under `root`).
pub fn apply(b: &BakedLightmap, tree: &SceneTree, root: NodeId, meshes: &mut MeshStore, add_texture: &mut dyn FnMut(Image) -> TextureHandle) -> Lightmaps {
    let mut out = Lightmaps { filmic: b.filmic, probes: b.probes.clone(), ..Default::default() };
    let pages: Vec<TextureHandle> = b.pages.iter().map(|p| add_texture(p.clone())).collect();
    for e in &b.entries {
        // The baked mesh is made from the node's mesh (when it is the one
        // that was baked).
        let src = tree.get_node(root, &e.path).and_then(|id| match tree.get(id)?.kind {
            NodeKind::MeshInstance { mesh, .. } => meshes.get(mesh).filter(|m| mesh_key(m) == e.key).cloned(),
            _ => None,
        });
        let (Some(src), Some(&page)) = (src, pages.get(e.page as usize)) else {
            out.stale.push(e.path.clone());
            continue;
        };
        let Some(m) = baked_mesh(&src, &e.uvs) else {
            out.stale.push(e.path.clone());
            continue;
        };
        let mesh = meshes.add(m);
        out.nodes.push(LitNode { id: None, mesh, page, path: e.path.clone(), key: e.key });
    }
    let stale = std::mem::take(&mut out.stale);
    out.remap(tree, root, meshes);
    out.stale.extend(stale);
    out
}

/// The light a scene's game shows (its first DirectionalLight3D or the
/// default light, its WorldEnvironment's sky and look, all its omni and
/// spot lights), for baking. Call after `update_transforms`.
pub fn scene_light(tree: &SceneTree, textures: &TextureStore) -> BakeLight {
    let sun = match crate::render::scene_sun(tree) {
        Some(s) => (s.to_light, s.color),
        None => (Vec3::new(0.4, 0.8, 0.3).normalize(), Vec3::splat(0.85)),
    };
    let look = crate::render::scene_look(tree);
    let sky = crate::render::scene_environment(tree).and_then(|(sky, energy)| {
        let kind = match sky {
            crate::tree::Sky::Gradient { top, horizon, ground, .. } => rail_render::SkyKind::Gradient { top, horizon, ground },
            crate::tree::Sky::Panorama { texture } => rail_render::SkyKind::Panorama(TextureHandle(texture)),
        };
        let ambient = match kind {
            rail_render::SkyKind::Panorama(t) => textures.get(t).map(rail_render::env::panorama_ambient),
            k => rail_render::sky_ambient_colors(&k),
        };
        let desc = rail_render::SkyDesc { kind, energy, sun_color: Vec3::ONE, sun_degrees: 0.0, ambient };
        rail_raster::sky_ambient_for(Some(&desc), &look)
    });
    let mut locals = Vec::new();
    for &id in tree.ordered() {
        let Some(node) = tree.get(id) else { continue };
        if !node.visible_in_tree() {
            continue;
        }
        let g = node.global();
        let pos = g.transform_point(Vec3::ZERO);
        match node.kind {
            NodeKind::Light { color, intensity, range, .. } if range > 0.0 => locals.push(LocalLight::omni(pos, color * (intensity * crate::render::SUN_SCALE), range)),
            NodeKind::SpotLight { color, intensity, range, angle, .. } if range > 0.0 => {
                locals.push(LocalLight::spot(pos, g.transform_vector(Vec3::new(0.0, 0.0, -1.0)), color * (intensity * crate::render::SUN_SCALE), range, angle))
            }
            _ => {}
        }
    }
    BakeLight { sun: Some(sun), ambient: Vec3::splat(0.25), sky, filmic: look.filmic, locals }
}

/// Can `id` be baked: a visible MeshInstance3D that does not move (no
/// body that moves, path follower, ragdoll or animation above it; not a
/// skinned model, not one of a MultiMesh's copies).
pub fn is_static(tree: &SceneTree, meshes: &MeshStore, id: NodeId) -> bool {
    let Some(n) = tree.get(id) else { return false };
    let NodeKind::MeshInstance { mesh, shading, .. } = n.kind else { return false };
    if !n.visible_in_tree() || shading == Shading::Unlit || meshes.get(mesh).is_none_or(|m| !m.skin.is_empty() || m.indices.is_empty()) {
        return false;
    }
    let mut cur = Some(id);
    while let Some(c) = cur {
        let Some(node) = tree.get(c) else { break };
        if matches!(node.kind, NodeKind::RigidBody { .. } | NodeKind::KinematicBody { .. } | NodeKind::PathFollow3D { .. } | NodeKind::BoneAttachment { .. } | NodeKind::MultiMesh { .. }) {
            return false;
        }
        // An Animator or AnimationTree moves its parent's branch.
        if tree.children(c).any(|k| matches!(tree.get(k).map(|x| x.kind), Some(NodeKind::Animator { .. } | NodeKind::AnimationTree { .. } | NodeKind::Ragdoll { .. }))) {
            return false;
        }
        cur = node.parent();
    }
    true
}

/// The static meshes under `root` to bake (`keep` can leave more out, e.g.
/// nodes with scripts).
pub fn bake_meshes(tree: &SceneTree, root: NodeId, meshes: &MeshStore, materials: Option<&rail_render::MaterialStore>, keep: &dyn Fn(NodeId) -> bool) -> Vec<BakeMesh> {
    let mut out = Vec::new();
    for &id in tree.ordered() {
        if !is_static(tree, meshes, id) || !keep(id) || !is_below(tree, id, root) {
            continue;
        }
        let Some(n) = tree.get(id) else { continue };
        let NodeKind::MeshInstance { mesh, tint, shading, material } = n.kind else { continue };
        let Some(m) = meshes.get(mesh) else { continue };
        let part = |first: usize, count: usize, mat: Option<rail_render::MaterialHandle>| {
            let (color, surface) = crate::render::surface_of(tint, mat, materials);
            BakePart { first, count, color, texture: surface.texture, uv_scale: surface.uv_scale, uv_offset: surface.uv_offset, emission: surface.emission, metallic: surface.metallic }
        };
        let parts = if m.surfaces.is_empty() || material.is_some() {
            vec![part(0, m.indices.len(), material)]
        } else {
            m.surfaces.iter().map(|s| {
                let r = s.range.clamp(m.indices.len());
                part(r.start, r.end - r.start, s.material)
            }).collect()
        };
        out.push(BakeMesh { path: path_from(tree, root, id), model: *n.global(), mesh: m.clone(), flat: shading == Shading::Flat, parts });
    }
    out
}

/// `id`'s path from `root` ("Ground/Mesh").
fn path_from(tree: &SceneTree, root: NodeId, id: NodeId) -> String {
    let mut parts = Vec::new();
    let mut cur = Some(id);
    while let Some(c) = cur {
        if c == root {
            break;
        }
        let Some(n) = tree.get(c) else { break };
        parts.push(n.name.as_str().to_string());
        cur = n.parent();
    }
    parts.reverse();
    parts.join("/")
}

fn is_below(tree: &SceneTree, id: NodeId, root: NodeId) -> bool {
    let mut cur = Some(id);
    while let Some(c) = cur {
        if c == root {
            return true;
        }
        cur = tree.get(c).and_then(|n| n.parent());
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Transform;

    fn plain(path: &str, mesh: Mesh, model: Mat4) -> BakeMesh {
        let n = mesh.indices.len();
        BakeMesh { path: path.into(), model, mesh, flat: true, parts: vec![BakePart { first: 0, count: n, color: Vec3::ONE, texture: None, uv_scale: Vec2::new(1.0, 1.0), uv_offset: Vec2::ZERO, emission: Vec3::ZERO, metallic: 0.0 }] }
    }

    /// A gray floor with a box on it; the sun from above at an angle.
    fn scene() -> (Vec<BakeMesh>, BakeLight) {
        let floor = plain("floor", Mesh::cuboid(Vec3::new(4.0, 0.1, 4.0), Vec3::splat(0.5)), Mat4::translation(Vec3::new(0.0, -0.1, 0.0)));
        let block = plain("block", Mesh::cuboid(Vec3::new(0.5, 0.5, 0.5), Vec3::new(0.8, 0.2, 0.2)), Mat4::translation(Vec3::new(0.0, 0.5, 0.0)));
        let light = BakeLight { sun: Some((Vec3::new(0.5, 1.0, 0.0).normalize(), Vec3::splat(0.8))), ambient: Vec3::splat(0.25), sky: None, filmic: false, locals: Vec::new() };
        (vec![floor, block], light)
    }

    fn texel_at(b: &BakedLightmap, meshes: &[BakeMesh], mi: usize, p: Vec3) -> Option<(Vec3, f32)> {
        // Find the triangle of mesh mi over point p (seen from above).
        let m = &meshes[mi];
        let e = &b.entries[mi];
        for t in 0..m.mesh.indices.len() / 3 {
            let w = tri_world(m, t);
            if face_normal(&w).y < 0.9 {
                continue;
            }
            let flat = |v: Vec3| Vec2::new(v.x, v.z);
            if let Some((a, bb, c)) = bary(flat(p), flat(w[0]), flat(w[1]), flat(w[2])) {
                if a >= 0.0 && bb >= 0.0 && c >= 0.0 {
                    let uv = e.uvs[t * 3] * a + e.uvs[t * 3 + 1] * bb + e.uvs[t * 3 + 2] * c;
                    let img = &b.pages[e.page as usize];
                    let x = ((uv.x * img.w as f32) as u32).min(img.w - 1);
                    let y = ((uv.y * img.h as f32) as u32).min(img.h - 1);
                    return Some(decode(img.get(x, y), b.filmic));
                }
            }
        }
        None
    }

    #[test]
    fn the_sun_casts_baked_shadows_and_light_bounces() {
        let (meshes, light) = scene();
        let textures = TextureStore::new();
        let settings = LightmapSettings { texel: 0.1, bounces: 1, quality: 0 };
        let b = bake(&meshes, &textures, &light, settings, &BakeProgress::default()).unwrap();
        assert_eq!(b.entries.len(), 2);
        assert!(!b.pages.is_empty());
        // Open floor: gray 0.5 × (ambient 0.25 + sun 0.8 × cos) and a sky
        // share; in the box's shadow (the sun comes from +x: shadow at -x).
        let (open, open_share) = texel_at(&b, &meshes, 0, Vec3::new(2.5, 0.0, 2.5)).unwrap();
        let (shade, shade_share) = texel_at(&b, &meshes, 0, Vec3::new(-0.9, 0.0, 0.0)).unwrap();
        let cos = Vec3::new(0.5, 1.0, 0.0).normalize().y;
        let expect = 0.5 * (0.25 + 0.8 * cos);
        assert!((open.y - expect).abs() < 0.06, "open floor {open:?} vs {expect}");
        assert!(open_share < 0.5, "most of it is the sun: {open_share}");
        assert!(shade.y < open.y * 0.6, "shadow {shade:?} vs {open:?}");
        assert!(shade_share > 0.95, "no sun there in the bake: {shade_share}");
        // The floor next to the red box is lit a bit red by it (bounce).
        let near = texel_at(&b, &meshes, 0, Vec3::new(0.65, 0.0, 0.0)).unwrap().0;
        let far = texel_at(&b, &meshes, 0, Vec3::new(3.5, 0.0, -3.5)).unwrap().0;
        assert!(near.x / near.y.max(1e-4) > far.x / far.y.max(1e-4) + 0.02, "red bounce: {near:?} vs {far:?}");
    }

    #[test]
    fn probes_see_less_sky_under_a_roof_and_files_keep_them() {
        let floor = plain("floor", Mesh::cuboid(Vec3::new(5.0, 0.1, 5.0), Vec3::splat(0.5)), Mat4::translation(Vec3::new(0.0, -0.1, 0.0)));
        let roof = plain("roof", Mesh::cuboid(Vec3::new(2.0, 0.1, 2.0), Vec3::splat(0.5)), Mat4::translation(Vec3::new(-2.5, 2.0, 0.0)));
        let light = BakeLight { sun: None, ambient: Vec3::splat(0.4), sky: None, filmic: false, locals: Vec::new() };
        let b = bake(&[floor, roof], &TextureStore::new(), &light, LightmapSettings { texel: 0.5, bounces: 1, quality: 1 }, &BakeProgress::default()).unwrap();
        let p = b.probes.as_ref().unwrap();
        assert!(p.dims.iter().all(|&d| d >= 2), "{:?}", p.dims);
        let under = p.at(Vec3::new(-2.5, 1.0, 0.0)).unwrap();
        let open = p.at(Vec3::new(3.0, 1.0, 3.0)).unwrap();
        // From above: the roof hides the sky (0.4) over the probe under it.
        assert!(open[0].y > 0.3 && under[0].y < open[0].y * 0.8, "under {under:?} open {open:?}");
        // From below: the gray floor's light, about the same in both.
        assert!(open[2].y > 0.05 && open[2].y < 0.4, "{open:?}");
        let dir = std::env::temp_dir().join(format!("rail-lightmap-probes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        save(&dir, &b).unwrap();
        let back = load(&dir).unwrap().probes.unwrap();
        assert_eq!((back.dims, back.values.len()), (p.dims, p.values.len()));
        let u2 = back.at(Vec3::new(-2.5, 1.0, 0.0)).unwrap();
        assert!((u2[0] - under[0]).length() < 1e-3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn files_round_trip_and_baked_meshes_follow_the_entries() {
        let (meshes, light) = scene();
        let b = bake(&meshes, &TextureStore::new(), &light, LightmapSettings { texel: 0.25, bounces: 0, quality: 0 }, &BakeProgress::default()).unwrap();
        let dir = std::env::temp_dir().join(format!("rail-lightmap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        save(&dir, &b).unwrap();
        let back = load(&dir).unwrap();
        assert_eq!(back.entries.len(), 2);
        assert_eq!(back.entries[1].key, b.entries[1].key);
        assert_eq!(back.pages[0].px, b.pages[0].px, "pages keep their alpha");
        for (x, y) in back.entries[0].uvs.iter().zip(&b.entries[0].uvs) {
            assert!((*x - *y).length() < 1e-5);
        }
        // A scene with those nodes: their baked meshes are made; one that
        // changed shape is stale.
        let mut tree = SceneTree::new(16);
        let root = tree.root();
        let mut store = MeshStore::new();
        let floor = store.add(meshes[0].mesh.clone());
        let other = store.add(Mesh::cuboid(Vec3::ONE, Vec3::ONE));
        let f = tree.add(root, "floor", NodeKind::MeshInstance { mesh: floor, tint: Vec3::ONE, shading: Shading::Flat, material: None }, Transform::IDENTITY).unwrap();
        tree.add(root, "block", NodeKind::MeshInstance { mesh: other, tint: Vec3::ONE, shading: Shading::Flat, material: None }, Transform::IDENTITY).unwrap();
        let mut texs = TextureStore::new();
        let maps = apply(&back, &tree, root, &mut store, &mut |img| texs.add(img));
        assert_eq!(maps.len(), 1);
        assert_eq!(maps.stale, vec!["block".to_string()]);
        let (m, t) = maps.of(f).unwrap();
        let bm = store.get(m).unwrap();
        assert_eq!(bm.vertices.len(), meshes[0].mesh.indices.len());
        assert!(bm.vertices.iter().all(|v| (0.0..=1.0).contains(&v.uv.x) && (0.0..=1.0).contains(&v.uv.y)));
        assert!(texs.get(t).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn moving_and_animated_meshes_are_not_baked() {
        let mut tree = SceneTree::new(32);
        let root = tree.root();
        let mut store = MeshStore::new();
        let cube = store.add(Mesh::cuboid(Vec3::ONE, Vec3::ONE));
        let mi = |mesh| NodeKind::MeshInstance { mesh, tint: Vec3::ONE, shading: Shading::Flat, material: None };
        let wall = tree.add(root, "wall", mi(cube), Transform::IDENTITY).unwrap();
        let body = tree.add(root, "body", NodeKind::RigidBody { body: crate::tree::Body::DEFAULT }, Transform::IDENTITY).unwrap();
        let on_body = tree.add(body, "m", mi(cube), Transform::IDENTITY).unwrap();
        let anim_parent = tree.add(root, "door", NodeKind::Node3D, Transform::IDENTITY).unwrap();
        tree.add(anim_parent, "Animator", NodeKind::Animator { library: Default::default(), autoplay: crate::Name::EMPTY, speed: 1.0, root_motion: Default::default() }, Transform::IDENTITY).unwrap();
        let animated = tree.add(anim_parent, "m", mi(cube), Transform::IDENTITY).unwrap();
        tree.update_transforms();
        assert!(is_static(&tree, &store, wall));
        assert!(!is_static(&tree, &store, on_body));
        assert!(!is_static(&tree, &store, animated));
        let list = bake_meshes(&tree, root, &store, None, &|_| true);
        assert_eq!(list.iter().map(|m| m.path.as_str()).collect::<Vec<_>>(), vec!["wall"]);
    }
}
