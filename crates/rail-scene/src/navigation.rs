//! Navigation for scenes: NavigationRegion3D nodes bake the walkable floor
//! of their box from the scene's static bodies, and paths are found on it
//! (A* on a grid, then straightened). NavigationAgent3D nodes follow paths
//! for scripts.
//!
//! Baking (once when the scene loads, or when spawned scenes add static
//! bodies): for each cell of the region's box, a ray straight down finds
//! the top floor; the cell is walkable when that floor is not steeper than
//! `max_slope`, there is room above it for an agent `agent_height` tall
//! (anything lower than `max_step` can be stepped on), and it is at least
//! `agent_radius` away from walls, drops and the box's edge. Neighbours
//! connect when their floors differ by at most `max_step` (stairs, ramps).
//!
//! One floor per cell: a bridge over a walkway hides the walkway. Only
//! static bodies count (their shapes and Mesh shapes); moving bodies do
//! not block paths. The region ignores its rotation and scale: `size` is
//! the box, centered on the node.

use crate::collide::{owner_of, placed_shape, ray_placed, shapes_overlap, Geom, Manifold, MeshCollider, Placed};
use crate::tree::{NodeId, NodeKind, SceneTree};
use rail_math::{Quat, Vec3};
use std::cmp::Ordering;
use std::collections::BinaryHeap;

/// Most cells one region bakes (the cell size grows for bigger regions).
pub const MAX_SIDE: usize = 512;

/// A NavigationRegion3D's settings (what scene files and the Inspector hold).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavSettings {
    /// Width, height and depth of the box, centered on the node.
    pub size: Vec3,
    /// Grid cell, meters (smaller: finer paths, slower baking).
    pub cell: f32,
    pub agent_radius: f32,
    pub agent_height: f32,
    /// Highest step an agent walks up (stairs).
    pub max_step: f32,
    /// Steepest floor, degrees.
    pub max_slope: f32,
}

impl Default for NavSettings {
    fn default() -> Self {
        NavSettings { size: Vec3::new(20.0, 6.0, 20.0), cell: 0.25, agent_radius: 0.4, agent_height: 1.8, max_step: 0.35, max_slope: 45.0 }
    }
}

impl NavSettings {
    /// Values a hand-written file may get wrong, put in range.
    pub fn sanitized(mut self) -> Self {
        self.size = self.size.abs().max(Vec3::splat(0.1));
        self.cell = if self.cell.is_finite() { self.cell.clamp(0.05, 10.0) } else { 0.25 };
        self.agent_radius = self.agent_radius.clamp(0.0, 50.0);
        self.agent_height = self.agent_height.clamp(0.1, 50.0);
        self.max_step = self.max_step.clamp(0.0, 10.0);
        self.max_slope = self.max_slope.clamp(0.0, 89.0);
        self
    }
}

/// A NavigationAgent3D's settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AgentSettings {
    /// A path corner counts as passed this close (meters, along the floor).
    pub path_distance: f32,
    /// The target counts as reached this close.
    pub target_distance: f32,
}

impl Default for AgentSettings {
    fn default() -> Self {
        AgentSettings { path_distance: 0.5, target_distance: 0.5 }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Open {
    f: f32,
    cell: u32,
}

impl Eq for Open {}

impl Ord for Open {
    fn cmp(&self, o: &Self) -> Ordering {
        // Smallest f first (BinaryHeap is a max-heap).
        o.f.total_cmp(&self.f).then(o.cell.cmp(&self.cell))
    }
}

impl PartialOrd for Open {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

/// A baked region: the floor height and walkability of every cell, plus
/// the search buffers (made once).
pub struct NavMap {
    /// Corner of cell (0, 0) (x, z) and the box's bottom (y).
    pub origin: Vec3,
    pub cell: f32,
    pub w: usize,
    pub h: usize,
    pub max_step: f32,
    height: Vec<f32>,
    walk: Vec<bool>,
    g: Vec<f32>,
    parent: Vec<u32>,
    stamp: Vec<u32>,
    gen: u32,
    heap: BinaryHeap<Open>,
    cells: Vec<u32>,
}

impl std::fmt::Debug for NavMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "NavMap({}x{} cells of {} m, {} walkable)", self.w, self.h, self.cell, self.walkable_count())
    }
}

const DIRS: [(i32, i32); 8] = [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)];

impl NavMap {
    fn with_size(origin: Vec3, cell: f32, w: usize, h: usize, max_step: f32) -> NavMap {
        let n = w * h;
        NavMap {
            origin,
            cell,
            w,
            h,
            max_step,
            height: vec![0.0; n],
            walk: vec![false; n],
            g: vec![0.0; n],
            parent: vec![0; n],
            stamp: vec![0; n],
            gen: 0,
            heap: BinaryHeap::with_capacity(n.min(1 << 16)),
            cells: Vec::with_capacity(256),
        }
    }

    /// A flat map from rows of text (`.` walkable, anything else blocked),
    /// row 0 at the smallest z; for tests and tools.
    pub fn from_rows(rows: &[&str], cell: f32) -> NavMap {
        let h = rows.len();
        let w = rows.iter().map(|r| r.len()).max().unwrap_or(0);
        let mut m = NavMap::with_size(Vec3::ZERO, cell, w, h, 0.35);
        for (y, r) in rows.iter().enumerate() {
            for (x, c) in r.bytes().enumerate() {
                m.walk[y * w + x] = c == b'.';
            }
        }
        m
    }

    pub fn walkable_count(&self) -> usize {
        self.walk.iter().filter(|w| **w).count()
    }

    #[inline]
    fn idx(&self, x: i32, y: i32) -> Option<usize> {
        (x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h).then(|| y as usize * self.w + x as usize)
    }

    /// Cell (x, z) is walkable.
    pub fn walkable(&self, x: i32, y: i32) -> bool {
        self.idx(x, y).is_some_and(|i| self.walk[i])
    }

    /// The cell a world point is over (may be outside the grid).
    pub fn cell_of(&self, p: Vec3) -> (i32, i32) {
        (((p.x - self.origin.x) / self.cell).floor() as i32, ((p.z - self.origin.z) / self.cell).floor() as i32)
    }

    /// Middle of a cell, on its floor.
    pub fn center(&self, x: i32, y: i32) -> Vec3 {
        let hgt = self.idx(x, y).map_or(self.origin.y, |i| self.height[i]);
        Vec3::new(self.origin.x + (x as f32 + 0.5) * self.cell, hgt, self.origin.z + (y as f32 + 0.5) * self.cell)
    }

    /// The box this map covers: does it hold `p` (x, z only)?
    pub fn covers(&self, p: Vec3) -> bool {
        let (x, y) = self.cell_of(p);
        self.idx(x, y).is_some()
    }

    /// Two neighbouring cells are joined (both walkable, floors within a step).
    fn joined(&self, a: usize, b: usize) -> bool {
        self.walk[a] && self.walk[b] && (self.height[a] - self.height[b]).abs() <= self.max_step + 1e-4
    }

    /// The walkable cell nearest to `p` (up to 12 cells away).
    pub fn nearest_walkable(&self, p: Vec3) -> Option<(i32, i32)> {
        let (cx, cy) = self.cell_of(p);
        for r in 0..=12i32 {
            let mut best: Option<((i32, i32), f32)> = None;
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx.abs().max(dy.abs()) != r || !self.walkable(cx + dx, cy + dy) {
                        continue;
                    }
                    let c = self.center(cx + dx, cy + dy);
                    let d = (c.x - p.x).powi(2) + (c.z - p.z).powi(2) + (c.y - p.y).powi(2) * 0.25;
                    if best.is_none_or(|b| d < b.1) {
                        best = Some(((cx + dx, cy + dy), d));
                    }
                }
            }
            if let Some(b) = best {
                return Some(b.0);
            }
        }
        None
    }

    /// The closest point on the walkable floor to `p`.
    pub fn closest_point(&self, p: Vec3) -> Option<Vec3> {
        let (x, y) = self.nearest_walkable(p)?;
        let c = self.center(x, y);
        // Inside its cell: keep x and z.
        let (px, py) = self.cell_of(p);
        Some(if (px, py) == (x, y) { Vec3::new(p.x, c.y, p.z) } else { c })
    }

    /// Path from `from` to `to` along the floor, straightened: its corners
    /// into `out` (the start first, the end last). When `to` cannot be
    /// reached, the path ends as close to it as the floor allows and the
    /// result is false (also false, with `out` empty, when `from` is not
    /// near the floor).
    pub fn find_path(&mut self, from: Vec3, to: Vec3, out: &mut Vec<Vec3>) -> bool {
        out.clear();
        let Some(s) = self.nearest_walkable(from) else { return false };
        let goal = self.nearest_walkable(to);
        let w = self.w as i32;
        let si = (s.1 * w + s.0) as usize;
        // The goal cell (or, off the floor, the cell under the target).
        let (gx, gy) = goal.unwrap_or_else(|| self.cell_of(to));
        let gi = self.idx(gx, gy);
        self.gen = self.gen.wrapping_add(1);
        if self.gen == 0 {
            self.stamp.fill(0);
            self.gen = 1;
        }
        let octile = |ax: i32, ay: i32| {
            let (dx, dy) = ((ax - gx).abs() as f32, (ay - gy).abs() as f32);
            dx.max(dy) + (std::f32::consts::SQRT_2 - 1.0) * dx.min(dy)
        };
        self.heap.clear();
        self.stamp[si] = self.gen;
        self.g[si] = 0.0;
        self.parent[si] = si as u32;
        self.heap.push(Open { f: octile(s.0, s.1), cell: si as u32 });
        let mut best = (si, octile(s.0, s.1));
        let mut found = false;
        while let Some(Open { f, cell }) = self.heap.pop() {
            let cur = cell as usize;
            let (cx, cy) = ((cur % self.w) as i32, (cur / self.w) as i32);
            // Stale entry (a shorter way was found since).
            if f > self.g[cur] + octile(cx, cy) + 1e-4 {
                continue;
            }
            let hcur = octile(cx, cy);
            if hcur < best.1 {
                best = (cur, hcur);
            }
            if Some(cur) == gi && goal.is_some() {
                found = true;
                break;
            }
            for (dx, dy) in DIRS {
                let Some(ni) = self.idx(cx + dx, cy + dy) else { continue };
                if !self.joined(cur, ni) {
                    continue;
                }
                if dx != 0 && dy != 0 {
                    // No corner cutting.
                    let (Some(a), Some(b)) = (self.idx(cx + dx, cy), self.idx(cx, cy + dy)) else { continue };
                    if !self.joined(cur, a) || !self.joined(cur, b) {
                        continue;
                    }
                }
                let step = if dx != 0 && dy != 0 { std::f32::consts::SQRT_2 } else { 1.0 };
                let ng = self.g[cur] + step;
                if self.stamp[ni] == self.gen && self.g[ni] <= ng {
                    continue;
                }
                self.stamp[ni] = self.gen;
                self.g[ni] = ng;
                self.parent[ni] = cur as u32;
                self.heap.push(Open { f: ng + octile(cx + dx, cy + dy), cell: ni as u32 });
            }
        }
        let end = if found { gi.unwrap_or(best.0) } else { best.0 };
        // Cells from the start to the end.
        self.cells.clear();
        let mut c = end;
        loop {
            self.cells.push(c as u32);
            if c == si {
                break;
            }
            c = self.parent[c] as usize;
        }
        self.cells.reverse();
        // Straighten: from each corner, jump to the farthest cell in sight.
        let start = self.closest_point(from).unwrap_or_else(|| self.center(s.0, s.1));
        out.push(start);
        let mut i = 0;
        while i + 1 < self.cells.len() {
            let mut j = i + 1;
            for k in (i + 2..self.cells.len()).rev() {
                if self.line_walkable(self.cells[i] as usize, self.cells[k] as usize) {
                    j = k;
                    break;
                }
            }
            let cj = self.cells[j] as usize;
            out.push(self.center((cj % self.w) as i32, (cj / self.w) as i32));
            i = j;
        }
        // End exactly at the target when it is on the end cell.
        let ec = (end % self.w) as i32;
        let er = (end / self.w) as i32;
        if found && self.cell_of(to) == (ec, er) {
            let hgt = self.height[end];
            if let Some(last) = out.last_mut() {
                *last = Vec3::new(to.x, hgt, to.z);
            }
        }
        if out.len() == 1 && self.cells.len() == 1 && found {
            let hgt = self.height[end];
            out.push(Vec3::new(to.x, hgt, to.z));
        }
        found
    }

    /// Every cell on the straight line between two cell centers is walkable
    /// and joined to the one before (no gaps, walls or big steps).
    fn line_walkable(&self, a: usize, b: usize) -> bool {
        let (ax, ay) = ((a % self.w) as f32 + 0.5, (a / self.w) as f32 + 0.5);
        let (bx, by) = ((b % self.w) as f32 + 0.5, (b / self.w) as f32 + 0.5);
        let n = ((bx - ax).abs().max((by - ay).abs()) * 3.0).ceil().max(1.0) as usize;
        let mut prev = a;
        for k in 1..=n {
            let t = k as f32 / n as f32;
            let (x, y) = ((ax + (bx - ax) * t).floor() as i32, (ay + (by - ay) * t).floor() as i32);
            let Some(i) = self.idx(x, y) else { return false };
            if i != prev {
                let (px, py) = ((prev % self.w) as i32, (prev / self.w) as i32);
                if !self.joined(prev, i) {
                    return false;
                }
                // A diagonal move must not slip between two blocked cells.
                if px != x && py != y {
                    let (Some(c1), Some(c2)) = (self.idx(x, py), self.idx(px, y)) else { return false };
                    if !self.joined(prev, c1) || !self.joined(prev, c2) {
                        return false;
                    }
                }
                prev = i;
            }
        }
        true
    }

    /// Outline of the walkable floor: segments (world space, a little above
    /// the floor) between walkable cells and the rest. For the editor.
    pub fn outline(&self) -> Vec<(Vec3, Vec3)> {
        let mut out = Vec::new();
        let lift = 0.04;
        for y in 0..self.h as i32 {
            for x in 0..self.w as i32 {
                let Some(i) = self.idx(x, y) else { continue };
                if !self.walk[i] {
                    continue;
                }
                let hgt = self.height[i] + lift;
                let x0 = self.origin.x + x as f32 * self.cell;
                let z0 = self.origin.z + y as f32 * self.cell;
                let (x1, z1) = (x0 + self.cell, z0 + self.cell);
                let open = |nx: i32, ny: i32| self.idx(nx, ny).is_none_or(|j| !self.joined(i, j));
                if open(x - 1, y) {
                    out.push((Vec3::new(x0, hgt, z0), Vec3::new(x0, hgt, z1)));
                }
                if open(x + 1, y) {
                    out.push((Vec3::new(x1, hgt, z0), Vec3::new(x1, hgt, z1)));
                }
                if open(x, y - 1) {
                    out.push((Vec3::new(x0, hgt, z0), Vec3::new(x1, hgt, z0)));
                }
                if open(x, y + 1) {
                    out.push((Vec3::new(x0, hgt, z1), Vec3::new(x1, hgt, z1)));
                }
            }
        }
        out
    }
}

/// A static body's shape, ready for baking.
struct Solid {
    shape: Placed,
    lo: Vec3,
    hi: Vec3,
}

/// The static bodies' shapes in the tree (their CollisionShape children).
fn solids(tree: &SceneTree) -> Vec<Solid> {
    let mut out = Vec::new();
    for (id, node) in tree.iter() {
        if !matches!(node.kind, NodeKind::CollisionShape { flat: false, .. }) {
            continue;
        }
        let Some(owner) = owner_of(tree, id) else { continue };
        if !matches!(tree.get(owner).map(|n| n.kind), Some(NodeKind::StaticBody { body }) if !body.flat) {
            continue;
        }
        if let Some(p) = placed_shape(tree, id) {
            let b = p.aabb();
            out.push(Solid { shape: p, lo: b.min, hi: b.max });
        }
    }
    out
}

/// Bake the region `region` (a NavigationRegion3D node). `meshes`: the
/// static bodies' Mesh shapes (`collide::static_mesh_colliders`, or the
/// runtime's). None when the node is not a region.
pub fn bake(tree: &SceneTree, region: NodeId, meshes: &[MeshCollider]) -> Option<NavMap> {
    let NodeKind::NavRegion { nav } = tree.get(region)?.kind else { return None };
    let nav = nav.sanitized();
    let center = tree.global(region)?.transform_point(Vec3::ZERO);
    let half = nav.size * 0.5;
    let lo = center - half;
    let hi = center + half;
    let cell = nav.cell.max(nav.size.x.max(nav.size.z) / MAX_SIDE as f32);
    let w = ((nav.size.x / cell).ceil() as usize).clamp(1, MAX_SIDE);
    let h = ((nav.size.z / cell).ceil() as usize).clamp(1, MAX_SIDE);
    let mut map = NavMap::with_size(lo, cell, w, h, nav.max_step);
    let solids = solids(tree);
    let min_up = nav.max_slope.to_radians().cos();
    let room = (nav.agent_height - nav.max_step).max(0.05);
    let mut manifold = Manifold::default();
    for y in 0..h {
        for x in 0..w {
            let px = lo.x + (x as f32 + 0.5) * cell;
            let pz = lo.z + (y as f32 + 0.5) * cell;
            let top = Vec3::new(px, hi.y, pz);
            let len = nav.size.y;
            // The top floor under the cell's middle.
            let mut hit: Option<(f32, Vec3)> = None;
            let mut keep = |h: Option<(f32, Vec3)>| {
                if let Some(h) = h {
                    if hit.is_none_or(|b| h.0 < b.0) {
                        hit = Some(h);
                    }
                }
            };
            for s in &solids {
                if px >= s.lo.x && px <= s.hi.x && pz >= s.lo.z && pz <= s.hi.z && s.lo.y <= hi.y && s.hi.y >= lo.y {
                    keep(ray_placed(top, Vec3::new(0.0, -1.0, 0.0), len, &s.shape));
                }
            }
            for (_, m) in meshes {
                keep(m.raycast(top, Vec3::new(0.0, -1.0, 0.0), len));
            }
            let Some((t, normal)) = hit else { continue };
            let floor = hi.y - t;
            let i = y * w + x;
            map.height[i] = floor;
            if normal.y < min_up - 1e-4 {
                continue;
            }
            // Room above the floor for the agent (from step height up).
            let body = Placed::new(Geom::Box { half: Vec3::new(cell * 0.45, room * 0.5, cell * 0.45) }, Vec3::new(px, floor + nav.max_step + room * 0.5, pz), Quat::IDENTITY);
            let bb = body.aabb();
            let b = (bb.min, bb.max);
            let blocked = solids.iter().any(|s| s.lo.x <= b.1.x && s.hi.x >= b.0.x && s.lo.y <= b.1.y && s.hi.y >= b.0.y && s.lo.z <= b.1.z && s.hi.z >= b.0.z && shapes_overlap(&body, &s.shape))
                || meshes.iter().any(|(_, m)| m.contacts(&body, &mut manifold) && manifold.deepest().is_some_and(|c| c.depth > 1e-4));
            map.walk[i] = !blocked;
        }
    }
    erode(&mut map, nav.agent_radius);
    Some(map)
}

/// Keep walkable cells at least `radius` from blocked cells, drops (steps
/// higher than `max_step`) and the edge of the box.
fn erode(map: &mut NavMap, radius: f32) {
    if radius <= 0.0 {
        return;
    }
    let (w, h) = (map.w, map.h);
    const FAR: f32 = 1e9;
    // Distance (in cells) to the nearest source, by a two-pass chamfer.
    let mut d = vec![FAR; w * h];
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if !map.walk[i] {
                d[i] = 0.0;
                continue;
            }
            // Next to a drop, or at the box's edge: that edge is half a
            // cell from its middle (d = 1 gives a clearance of half a cell).
            let ledge = [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)].iter().any(|&(dx, dy)| map.idx(x as i32 + dx, y as i32 + dy).is_some_and(|j| map.walk[j] && (map.height[i] - map.height[j]).abs() > map.max_step + 1e-4));
            if ledge || x == 0 || y == 0 || x + 1 == w || y + 1 == h {
                d[i] = 1.0;
            }
        }
    }
    let s2 = std::f32::consts::SQRT_2;
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let mut v = d[i];
            if x > 0 {
                v = v.min(d[i - 1] + 1.0);
            }
            if y > 0 {
                v = v.min(d[i - w] + 1.0);
                if x > 0 {
                    v = v.min(d[i - w - 1] + s2);
                }
                if x + 1 < w {
                    v = v.min(d[i - w + 1] + s2);
                }
            }
            d[i] = v;
        }
    }
    for y in (0..h).rev() {
        for x in (0..w).rev() {
            let i = y * w + x;
            let mut v = d[i];
            if x + 1 < w {
                v = v.min(d[i + 1] + 1.0);
            }
            if y + 1 < h {
                v = v.min(d[i + w] + 1.0);
                if x + 1 < w {
                    v = v.min(d[i + w + 1] + s2);
                }
                if x > 0 {
                    v = v.min(d[i + w - 1] + s2);
                }
            }
            d[i] = v;
        }
    }
    // A blocked cell's edge is half a cell from its middle.
    for i in 0..w * h {
        if map.walk[i] && (d[i] - 0.5) * map.cell < radius - 1e-4 {
            map.walk[i] = false;
        }
    }
}

/// A NavigationAgent3D's state while the game runs.
#[derive(Debug, Default)]
struct Agent {
    node: Option<NodeId>,
    target: Option<Vec3>,
    path: Vec<Vec3>,
    idx: usize,
    reachable: bool,
    /// A new target: find a path at the next question.
    dirty: bool,
    /// It said navigation_finished for this target.
    told: bool,
}

/// The navigation of a running scene: its baked regions and its agents.
#[derive(Debug, Default)]
pub struct SceneNav {
    maps: Vec<(NodeId, NavMap)>,
    agents: Vec<Agent>,
}

/// What `SceneNav::next_position` found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AgentStep {
    /// Where to head now (the agent's own position when it has nowhere to go).
    pub next: Vec3,
    /// It reached its target (or as near as the floor allows).
    pub finished: bool,
    /// It reached it in this call (say navigation_finished once).
    pub just_finished: bool,
}

fn flat_dist(a: Vec3, b: Vec3) -> f32 {
    ((a.x - b.x).powi(2) + (a.z - b.z).powi(2)).sqrt()
}

impl SceneNav {
    /// Bake every visible NavigationRegion3D in the tree.
    pub fn build(tree: &SceneTree, meshes: &[MeshCollider]) -> SceneNav {
        let mut maps = Vec::new();
        for &id in tree.ordered() {
            let Some(node) = tree.get(id) else { continue };
            if matches!(node.kind, NodeKind::NavRegion { .. }) && node.visible_in_tree() {
                if let Some(m) = bake(tree, id, meshes) {
                    maps.push((id, m));
                }
            }
        }
        SceneNav { maps, agents: Vec::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.maps.is_empty()
    }

    /// Bake again (static bodies were added); agents keep their targets
    /// and find new paths.
    pub fn rebake(&mut self, tree: &SceneTree, meshes: &[MeshCollider]) {
        self.maps = SceneNav::build(tree, meshes).maps;
        self.agents.retain(|a| a.node.is_some_and(|n| tree.contains(n)));
        for a in &mut self.agents {
            a.dirty = a.target.is_some();
        }
    }

    /// The baked map of a region node.
    pub fn map(&self, region: NodeId) -> Option<&NavMap> {
        self.maps.iter().find(|m| m.0 == region).map(|m| &m.1)
    }

    /// The region for a point: the one over it, else the nearest.
    fn map_for(&self, p: Vec3) -> Option<usize> {
        if let Some(i) = self.maps.iter().position(|(_, m)| m.covers(p)) {
            return Some(i);
        }
        let dist = |m: &NavMap| {
            let cx = m.origin.x + m.w as f32 * m.cell * 0.5;
            let cz = m.origin.z + m.h as f32 * m.cell * 0.5;
            (p.x - cx).powi(2) + (p.z - cz).powi(2)
        };
        (0..self.maps.len()).min_by(|&a, &b| dist(&self.maps[a].1).total_cmp(&dist(&self.maps[b].1)))
    }

    /// A path from `from` to `to` (corners, start first). Empty when there
    /// is no navigation; ends as near as it can when `to` is out of reach.
    pub fn get_path(&mut self, from: Vec3, to: Vec3) -> (Vec<Vec3>, bool) {
        let mut out = Vec::new();
        let Some(i) = self.map_for(from) else { return (out, false) };
        let ok = self.maps[i].1.find_path(from, to, &mut out);
        (out, ok)
    }

    /// The closest point on the walkable floor.
    pub fn closest_point(&self, p: Vec3) -> Option<Vec3> {
        self.map_for(p).and_then(|i| self.maps[i].1.closest_point(p))
    }

    fn agent(&mut self, n: NodeId) -> &mut Agent {
        if let Some(i) = self.agents.iter().position(|a| a.node == Some(n)) {
            return &mut self.agents[i];
        }
        self.agents.push(Agent { node: Some(n), ..Default::default() });
        self.agents.last_mut().expect("just pushed")
    }

    /// Give an agent a target (a path is found at its next question).
    pub fn set_target(&mut self, n: NodeId, target: Vec3) {
        let a = self.agent(n);
        a.target = Some(target);
        a.dirty = true;
        a.told = false;
    }

    pub fn target(&self, n: NodeId) -> Option<Vec3> {
        self.agents.iter().find(|a| a.node == Some(n)).and_then(|a| a.target)
    }

    /// Where agent `n`, now at `pos`, should head. Finds a path when the
    /// target changed or the agent strayed from it, and moves on to the
    /// next corner once it is `path_distance` from the current one.
    pub fn next_position(&mut self, n: NodeId, pos: Vec3, s: AgentSettings) -> AgentStep {
        let Some(ai) = self.agents.iter().position(|a| a.node == Some(n)) else { return AgentStep { next: pos, finished: true, just_finished: false } };
        let Some(target) = self.agents[ai].target else { return AgentStep { next: pos, finished: true, just_finished: false } };
        // Strayed far from the path (pushed, teleported): find a new one.
        let strayed = {
            let a = &self.agents[ai];
            a.path.get(a.idx).is_some_and(|p| flat_dist(*p, pos) > 3.0)
        };
        if self.agents[ai].dirty || strayed {
            // Into the agent's own buffer (no new memory once it is big enough).
            let mut path = std::mem::take(&mut self.agents[ai].path);
            let ok = match self.map_for(pos) {
                Some(mi) => self.maps[mi].1.find_path(pos, target, &mut path),
                None => {
                    path.clear();
                    false
                }
            };
            let a = &mut self.agents[ai];
            a.path = path;
            a.idx = 1.min(a.path.len().saturating_sub(1));
            a.reachable = ok;
            a.dirty = false;
        }
        let a = &mut self.agents[ai];
        let Some(&last) = a.path.last() else {
            // No navigation here: head straight for the target.
            let finished = flat_dist(pos, target) <= s.target_distance;
            let just = finished && !a.told;
            a.told |= finished;
            return AgentStep { next: if finished { pos } else { target }, finished, just_finished: just };
        };
        while a.idx + 1 < a.path.len() && flat_dist(pos, a.path[a.idx]) <= s.path_distance {
            a.idx += 1;
        }
        let finished = flat_dist(pos, last) <= s.target_distance;
        let just = finished && !a.told;
        a.told |= finished;
        AgentStep { next: if finished { pos } else { a.path[a.idx] }, finished, just_finished: just }
    }

    /// The agent's target can be reached (as of its last path).
    pub fn is_reachable(&self, n: NodeId) -> bool {
        self.agents.iter().find(|a| a.node == Some(n)).is_none_or(|a| a.reachable || a.dirty)
    }

    /// The agent's current path (corners).
    pub fn current_path(&self, n: NodeId) -> &[Vec3] {
        self.agents.iter().find(|a| a.node == Some(n)).map_or(&[], |a| a.path.as_slice())
    }

    /// Path length left: from `pos` through the remaining corners.
    pub fn distance_left(&self, n: NodeId, pos: Vec3) -> f32 {
        let Some(a) = self.agents.iter().find(|a| a.node == Some(n)) else { return 0.0 };
        if a.path.is_empty() {
            return a.target.map_or(0.0, |t| flat_dist(pos, t));
        }
        let mut d = 0.0;
        let mut prev = pos;
        for p in &a.path[a.idx.min(a.path.len() - 1)..] {
            d += flat_dist(prev, *p);
            prev = *p;
        }
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{Body, Shape, Transform};

    fn solid(t: &mut SceneTree, at: Vec3, half: Vec3) -> NodeId {
        let r = t.root();
        let b = t.add(r, "wall", NodeKind::StaticBody { body: Body::DEFAULT }, Transform::from_pos(at)).unwrap();
        t.add(b, "s", NodeKind::CollisionShape { shape: Shape::Box { half }, flat: false, disabled: false }, Transform::IDENTITY).unwrap();
        b
    }

    fn region(t: &mut SceneTree, nav: NavSettings) -> NodeId {
        let r = t.root();
        t.add(r, "nav", NodeKind::NavRegion { nav }, Transform::IDENTITY).unwrap()
    }

    #[test]
    fn grid_paths_go_around_walls_and_are_straightened() {
        let mut m = NavMap::from_rows(&["..........", "..........", "....#.....", "....#.....", "....#.....", "....#.....", "...........", ".........."], 1.0);
        let mut out = Vec::new();
        assert!(m.find_path(Vec3::new(1.5, 0.0, 3.5), Vec3::new(8.5, 0.0, 3.5), &mut out));
        assert_eq!(out[0], Vec3::new(1.5, 0.0, 3.5));
        assert_eq!(*out.last().unwrap(), Vec3::new(8.5, 0.0, 3.5));
        // It goes around the wall's end (z <= 2 or z >= 6) with few corners.
        assert!(out.iter().any(|p| p.z < 2.1 || p.z > 5.9), "{out:?}");
        assert!(out.len() <= 5, "straightened: {out:?}");
        // Every leg stays on walkable cells.
        for p in &out {
            let (x, y) = m.cell_of(*p);
            assert!(m.walkable(x, y), "{p:?}");
        }
        // Searching again allocates nothing new.
        let cap = (m.heap.capacity(), m.cells.capacity(), out.capacity());
        for _ in 0..20 {
            m.find_path(Vec3::new(1.5, 0.0, 3.5), Vec3::new(8.5, 0.0, 3.5), &mut out);
        }
        assert_eq!(cap, (m.heap.capacity(), m.cells.capacity(), out.capacity()));
    }

    #[test]
    fn unreachable_targets_end_as_near_as_possible() {
        let mut m = NavMap::from_rows(&["....#...", "....#...", "....#..."], 1.0);
        let mut out = Vec::new();
        assert!(!m.find_path(Vec3::new(0.5, 0.0, 1.5), Vec3::new(7.5, 0.0, 1.5), &mut out));
        let end = *out.last().unwrap();
        assert!((end.x - 3.5).abs() < 1e-4, "stops at the wall: {end:?}");
        // From far off the floor: nothing.
        assert!(!m.find_path(Vec3::new(100.0, 0.0, 100.0), Vec3::new(1.0, 0.0, 1.0), &mut out));
        assert!(out.is_empty());
    }

    #[test]
    fn baking_finds_floors_walls_steps_and_keeps_away_from_edges() {
        let mut t = SceneTree::new(64);
        // A 10 × 10 floor whose top is at y = 0.
        solid(&mut t, Vec3::new(0.0, -0.5, 0.0), Vec3::new(5.0, 0.5, 5.0));
        // A wall across x = 0 from z = -5 to z = 2 (a gap at z > 2).
        solid(&mut t, Vec3::new(0.0, 1.0, -1.5), Vec3::new(0.2, 1.0, 3.5));
        // A low step (0.2 m) and a high block (0.8 m).
        solid(&mut t, Vec3::new(3.0, 0.1, -3.0), Vec3::new(0.75, 0.1, 0.75));
        solid(&mut t, Vec3::new(-3.0, 0.4, -3.0), Vec3::new(0.75, 0.4, 0.75));
        let reg = region(&mut t, NavSettings { size: Vec3::new(10.0, 4.0, 10.0), cell: 0.25, agent_radius: 0.3, ..Default::default() });
        t.update_transforms();
        let m = bake(&t, reg, &[]).unwrap();
        assert_eq!((m.w, m.h), (40, 40));
        let at = |x: f32, z: f32| {
            let (cx, cy) = m.cell_of(Vec3::new(x, 0.0, z));
            (m.walkable(cx, cy), m.center(cx, cy).y)
        };
        let (open, floor) = at(-2.1, 2.1);
        assert!(open && floor.abs() < 1e-3, "open floor at y 0: {floor}");
        assert!(!at(0.0, -2.0).0, "the wall");
        assert!(!at(0.4, -2.0).0, "too close to the wall");
        assert!(at(0.7, -2.0).0, "far enough from the wall");
        let (step, top) = at(3.0, -3.0);
        assert!(step && (top - 0.2).abs() < 1e-3, "the low step is walked on: {top}");
        let (block, btop) = at(-3.0, -3.0);
        assert!(block && (btop - 0.8).abs() < 1e-3, "the block's top is a floor of its own");
        assert!(!at(4.9, 0.0).0, "the box's edge is kept away from");
        // A path from one side of the wall to the other goes through the gap.
        let mut nav = SceneNav { maps: vec![(reg, m)], agents: Vec::new() };
        let (path, ok) = nav.get_path(Vec3::new(-2.0, 0.0, -3.0), Vec3::new(2.0, 0.0, -3.5));
        assert!(ok);
        assert!(path.iter().any(|p| p.z > 2.0), "{path:?}");
        // Onto the high block: no (0.8 m is more than a step); the path stops beside it.
        let (path, ok) = nav.get_path(Vec3::new(-1.5, 0.0, 0.0), Vec3::new(-3.0, 0.8, -3.0));
        assert!(!ok);
        assert!(path.last().unwrap().y.abs() < 1e-3);
        // Onto the low step: yes.
        let (_, ok) = nav.get_path(Vec3::new(1.5, 0.0, 0.0), Vec3::new(3.0, 0.2, -3.0));
        assert!(ok);
    }

    #[test]
    fn low_ceilings_block_and_slopes_count() {
        let mut t = SceneTree::new(64);
        solid(&mut t, Vec3::new(0.0, -0.5, 0.0), Vec3::new(5.0, 0.5, 5.0));
        // A roof 1 m above the floor over x in 1..3: one floor per cell, so
        // its top is the floor there (an island of its own).
        solid(&mut t, Vec3::new(2.0, 1.1, 0.0), Vec3::new(1.0, 0.1, 5.0));
        // A low beam over a cell's edge: no room under it (0.5 m high, thin).
        solid(&mut t, Vec3::new(0.25, 0.6, 0.0), Vec3::new(0.08, 0.05, 5.0));
        // A steep ramp (60°) at x = -3.
        let r = t.root();
        let ramp = t.add(r, "ramp", NodeKind::StaticBody { body: Body::DEFAULT }, Transform { pos: Vec3::new(-3.0, 0.5, 0.0), rot: Quat::from_axis_angle(Vec3::Z, 60f32.to_radians()), scale: Vec3::ONE }).unwrap();
        t.add(ramp, "s", NodeKind::CollisionShape { shape: Shape::Box { half: Vec3::new(1.0, 0.05, 1.0) }, flat: false, disabled: false }, Transform::IDENTITY).unwrap();
        let reg = region(&mut t, NavSettings { size: Vec3::new(10.0, 4.0, 10.0), cell: 0.25, agent_radius: 0.0, ..Default::default() });
        t.update_transforms();
        let m = bake(&t, reg, &[]).unwrap();
        let walk = |x: f32, z: f32| {
            let (cx, cy) = m.cell_of(Vec3::new(x, 0.0, z));
            m.walkable(cx, cy)
        };
        let (rx, ry) = m.cell_of(Vec3::new(2.0, 0.0, 0.0));
        assert!((m.center(rx, ry).y - 1.2).abs() < 1e-3, "the roof's top is the floor there");
        assert!(walk(4.0, 0.0) && walk(-0.8, 0.0));
        assert!(!walk(0.375, 0.0) && !walk(0.125, 0.0), "no room under the beam");
        assert!(!walk(-3.0, 0.0), "the steep ramp");
        let outline = m.outline();
        assert!(!outline.is_empty() && outline.iter().all(|(a, b)| (a.y - b.y).abs() < 1e-4));
    }

    #[test]
    fn agents_follow_corners_and_say_when_they_arrive() {
        let m = NavMap::from_rows(&["..........", "....#.....", "....#.....", "....#.....", ".........."], 1.0);
        let id = NodeId(rail_core::Handle { index: 3, gen: 1 });
        let mut nav = SceneNav { maps: vec![(id, m)], agents: Vec::new() };
        let s = AgentSettings::default();
        let me = NodeId(rail_core::Handle { index: 9, gen: 1 });
        assert!(nav.next_position(me, Vec3::ZERO, s).finished, "no target: nothing to do");
        nav.set_target(me, Vec3::new(8.5, 0.0, 2.5));
        let mut pos = Vec3::new(1.5, 0.0, 2.5);
        let mut said = 0;
        let mut around = false;
        for _ in 0..400 {
            let st = nav.next_position(me, pos, s);
            said += st.just_finished as u32;
            if st.finished {
                break;
            }
            let d = st.next - pos;
            let d = Vec3::new(d.x, 0.0, d.z);
            pos += d.normalize_or_zero() * d.length().min(0.1);
            // Through the wall's middle: never (it goes around an end).
            assert!(!(pos.x > 4.2 && pos.x < 4.8 && pos.z > 1.3 && pos.z < 3.7), "walked into the wall at {pos:?}");
            around |= pos.z < 1.0 || pos.z > 4.0;
        }
        assert!(flat_dist(pos, Vec3::new(8.5, 0.0, 2.5)) <= s.target_distance + 1e-3, "{pos:?}");
        assert_eq!(said, 1);
        assert!(around);
        assert!(nav.next_position(me, pos, s).finished);
        assert!(nav.is_reachable(me));
        assert!(nav.distance_left(me, pos) < 0.6);
    }
}
