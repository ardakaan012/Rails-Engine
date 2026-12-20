//! TileMap2D: a grid of tiles cut from one image (the tileset), painted in
//! the editor or set from scripts. The cells are kept inline in the scene
//! file and held by the library while loaded (`TileCellsHandle`), so many
//! cells do not make every node bigger.
//!
//! ```text
//! (name: "Ground", kind: TileMap2D(texture: "art/tiles.png", tile_size: 16, solid: [0, 1],
//!     origin: (0, 10), rows: ["0 0 1 1 . . 2", "3 3 3 3 3 3 3"])),
//! ```
//!
//! A row lists the tile index of each cell (tiles counted in the image from
//! 0, left to right, then down), "." for an empty cell. `origin` is the
//! cell of the first row's first entry. Tiles listed in `solid` collide.

use crate::tree::{NodeKind, SceneTree};
use rail_assets::Value;
use rail_math::{Vec2, Vec3};
use rail_render::{Sprite, SpriteList, TextureHandle, TextureStore};
use std::sync::Arc;

/// Biggest map side in cells.
pub const MAX_TILE_SIDE: u32 = 4096;

/// The painted cells of one TileMap2D and which tiles collide.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TileCells {
    /// Cell coordinates of `tiles[0]`.
    pub origin: (i32, i32),
    pub w: u32,
    pub h: u32,
    /// Row by row: 0 = empty, n = tile n - 1 of the tileset.
    pub tiles: Vec<u16>,
    /// Tiles (indexes in the tileset) that collide, sorted.
    pub solid: Vec<u16>,
}

impl TileCells {
    /// The tile at cell (x, y), None when empty.
    pub fn get(&self, x: i32, y: i32) -> Option<u16> {
        let (lx, ly) = (x - self.origin.0, y - self.origin.1);
        if lx < 0 || ly < 0 || lx as u32 >= self.w || ly as u32 >= self.h {
            return None;
        }
        match self.tiles[(ly as u32 * self.w + lx as u32) as usize] {
            0 => None,
            t => Some(t - 1),
        }
    }

    /// Put `tile` in cell (x, y) (None empties it); the grid grows to fit.
    /// Returns whether anything changed.
    pub fn set(&mut self, x: i32, y: i32, tile: Option<u16>) -> bool {
        if self.get(x, y) == tile {
            return false;
        }
        let Some(t) = tile else {
            let (lx, ly) = (x - self.origin.0, y - self.origin.1);
            self.tiles[(ly as u32 * self.w + lx as u32) as usize] = 0;
            return true;
        };
        if !self.grow_to(x, y) {
            return false;
        }
        let (lx, ly) = (x - self.origin.0, y - self.origin.1);
        self.tiles[(ly as u32 * self.w + lx as u32) as usize] = t.saturating_add(1);
        true
    }

    fn grow_to(&mut self, x: i32, y: i32) -> bool {
        if self.w == 0 || self.h == 0 {
            *self = TileCells { origin: (x, y), w: 1, h: 1, tiles: vec![0], solid: std::mem::take(&mut self.solid) };
            return true;
        }
        let x0 = self.origin.0.min(x);
        let y0 = self.origin.1.min(y);
        let x1 = (self.origin.0 + self.w as i32).max(x + 1);
        let y1 = (self.origin.1 + self.h as i32).max(y + 1);
        let (nw, nh) = ((x1 - x0) as u32, (y1 - y0) as u32);
        if nw > MAX_TILE_SIDE || nh > MAX_TILE_SIDE {
            return false;
        }
        if (nw, nh, x0, y0) == (self.w, self.h, self.origin.0, self.origin.1) {
            return true;
        }
        let mut tiles = vec![0u16; (nw * nh) as usize];
        for ly in 0..self.h {
            for lx in 0..self.w {
                let (gx, gy) = (self.origin.0 + lx as i32 - x0, self.origin.1 + ly as i32 - y0);
                tiles[(gy as u32 * nw + gx as u32) as usize] = self.tiles[(ly * self.w + lx) as usize];
            }
        }
        self.origin = (x0, y0);
        self.w = nw;
        self.h = nh;
        self.tiles = tiles;
        true
    }

    /// Every painted cell: (x, y, tile).
    pub fn cells(&self) -> impl Iterator<Item = (i32, i32, u16)> + '_ {
        self.tiles.iter().enumerate().filter(|(_, t)| **t != 0).map(|(i, t)| (self.origin.0 + (i as u32 % self.w) as i32, self.origin.1 + (i as u32 / self.w) as i32, t - 1))
    }

    pub fn count(&self) -> usize {
        self.tiles.iter().filter(|t| **t != 0).count()
    }

    pub fn clear(&mut self) {
        let solid = std::mem::take(&mut self.solid);
        *self = TileCells { solid, ..TileCells::default() };
    }

    pub fn is_solid(&self, tile: u16) -> bool {
        self.solid.binary_search(&tile).is_ok()
    }

    pub fn set_solid(&mut self, tile: u16, on: bool) {
        match (self.solid.binary_search(&tile), on) {
            (Err(i), true) => self.solid.insert(i, tile),
            (Ok(i), false) => {
                self.solid.remove(i);
            }
            _ => {}
        }
    }

    /// The solid cells as few rectangles: (x, y, w, h) in cells. Runs of a
    /// row join; equal runs of following rows join into one rectangle.
    pub fn solid_rects(&self) -> Vec<(i32, i32, u32, u32)> {
        let mut out: Vec<(i32, i32, u32, u32)> = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        for ly in 0..self.h {
            let y = self.origin.1 + ly as i32;
            let mut next_open = Vec::new();
            let mut lx = 0;
            while lx < self.w {
                let solid = |lx: u32| {
                    let t = self.tiles[(ly * self.w + lx) as usize];
                    t != 0 && self.is_solid(t - 1)
                };
                if !solid(lx) {
                    lx += 1;
                    continue;
                }
                let start = lx;
                while lx < self.w && solid(lx) {
                    lx += 1;
                }
                let x = self.origin.0 + start as i32;
                let w = lx - start;
                match open.iter().position(|&i| out[i].0 == x && out[i].2 == w && out[i].1 + out[i].3 as i32 == y) {
                    Some(k) => {
                        let i = open.remove(k);
                        out[i].3 += 1;
                        next_open.push(i);
                    }
                    None => {
                        out.push((x, y, w, 1));
                        next_open.push(out.len() - 1);
                    }
                }
            }
            open = next_open;
        }
        out
    }

    /// The node fields: solid, origin, rows (empty maps write no rows).
    pub fn to_fields(&self) -> Vec<(&'static str, Value)> {
        let mut f = Vec::new();
        if !self.solid.is_empty() {
            f.push(("solid", Value::List(self.solid.iter().map(|t| Value::num(*t)).collect())));
        }
        if self.count() == 0 {
            return f;
        }
        f.push(("origin", Value::tup(&[self.origin.0 as f32, self.origin.1 as f32])));
        let rows = (0..self.h)
            .map(|ly| {
                let row: Vec<String> = (0..self.w).map(|lx| match self.tiles[(ly * self.w + lx) as usize] {
                    0 => ".".to_string(),
                    t => (t - 1).to_string(),
                }).collect();
                Value::str(&row.join(" "))
            })
            .collect();
        f.push(("rows", Value::List(rows)));
        f
    }

    /// Read the node fields back.
    pub fn from_value(v: &Value) -> Result<TileCells, String> {
        let mut c = TileCells::default();
        if let Some(Value::List(s)) = v.get("solid") {
            for t in s {
                c.set_solid(t.as_f64().ok_or("solid must list tile numbers")?.clamp(0.0, 65534.0) as u16, true);
            }
        }
        let Some(rows) = v.get("rows") else { return Ok(c) };
        let Value::List(rows) = rows else { return Err("rows must be a list of strings".into()) };
        let o = match v.get("origin") {
            Some(o) => o.floats::<2>().ok_or("origin must be (x, y)")?,
            None => [0.0, 0.0],
        };
        let (ox, oy) = (o[0] as i32, o[1] as i32);
        for (ly, r) in rows.iter().enumerate() {
            let r = r.as_str().ok_or("each row is a string like \"0 0 1 .\"")?;
            for (lx, cell) in r.split_whitespace().enumerate() {
                if cell == "." {
                    continue;
                }
                let t: u16 = cell.parse().map_err(|_| format!("'{cell}' is not a tile number"))?;
                c.set(ox + lx as i32, oy + ly as i32, Some(t.min(65534)));
            }
        }
        Ok(c)
    }
}

/// Cells held by the library; u32::MAX = none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileCellsHandle(pub u32);

impl Default for TileCellsHandle {
    fn default() -> Self {
        TileCellsHandle(u32::MAX)
    }
}

/// Columns and rows of tiles in a tileset image.
pub fn atlas_grid(img_w: u32, img_h: u32, tile: u16) -> (u32, u32) {
    let t = tile.max(1) as u32;
    (img_w / t, img_h / t)
}

/// The scene rectangle (y-down pixels: min, max) of cell (x, y) of a
/// TileMap2D node with this global transform.
pub fn cell_rect(global: &rail_math::Mat4, tile: u16, x: i32, y: i32) -> (Vec2, Vec2) {
    let t = tile.max(1) as f32;
    let a = global.transform_point(Vec3::new(x as f32 * t, y as f32 * t, 0.0));
    let b = global.transform_point(Vec3::new((x + 1) as f32 * t, (y + 1) as f32 * t, 0.0));
    (Vec2::new(a.x.min(b.x), a.y.min(b.y)), Vec2::new(a.x.max(b.x), a.y.max(b.y)))
}

/// The cell under a scene point (y-down pixels).
pub fn cell_at(global: &rail_math::Mat4, tile: u16, p: Vec2) -> (i32, i32) {
    let l = global.inverse().transform_point(Vec3::new(p.x, p.y, 0.0));
    let t = tile.max(1) as f32;
    ((l.x / t).floor() as i32, (l.y / t).floor() as i32)
}

/// Sprites for the tiles of every visible TileMap2D inside `view` (scene
/// pixels, min and max; None = all), for the 2D renderer (y up).
pub fn collect_tiles(tree: &SceneTree, cells: &[Arc<TileCells>], textures: &TextureStore, view: Option<(Vec2, Vec2)>, list: &mut SpriteList) -> usize {
    let mut n = 0;
    for &id in tree.ordered() {
        let Some(node) = tree.get(id) else { continue };
        let NodeKind::TileMap2D { texture, tile_size, cells: h, .. } = node.kind else { continue };
        if !node.visible_in_tree() {
            continue;
        }
        let (Some(c), Some(img)) = (cells.get(h.0 as usize), textures.get(TextureHandle(texture)).filter(|_| texture != u32::MAX)) else { continue };
        let (cols, rows) = atlas_grid(img.w, img.h, tile_size);
        if cols == 0 || rows == 0 {
            continue;
        }
        let g = node.global();
        let z = g.transform_point(Vec3::ZERO).z.clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        for (x, y, t) in c.cells() {
            if t as u32 >= cols * rows {
                continue;
            }
            let (lo, hi) = cell_rect(g, tile_size, x, y);
            if let Some((vlo, vhi)) = view {
                if hi.x < vlo.x || hi.y < vlo.y || lo.x > vhi.x || lo.y > vhi.y {
                    continue;
                }
            }
            let ts = tile_size;
            let c = (lo + hi) * 0.5;
            list.push(Sprite {
                tex: Some(TextureHandle(texture)),
                src: [(t as u32 % cols) as u16 * ts, (t as u32 / cols) as u16 * ts, ts, ts],
                pos: Vec2::new(c.x, -c.y),
                size: hi - lo,
                rot: 0.0,
                color: 0xffff_ffff,
                layer: z,
                flip_x: false,
            });
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_grow_save_and_merge_into_rectangles() {
        let mut c = TileCells::default();
        assert!(c.set(2, 3, Some(5)));
        assert!(!c.set(2, 3, Some(5)), "no change");
        c.set(-1, 0, Some(0));
        assert_eq!((c.origin, c.w, c.h), ((-1, 0), 4, 4));
        assert_eq!(c.get(2, 3), Some(5));
        assert_eq!(c.get(-1, 0), Some(0));
        assert_eq!(c.get(0, 0), None);
        c.set(-1, 0, None);
        assert_eq!(c.count(), 1);
        let back = TileCells::from_value(&Value::st("TileMap2D", c.to_fields())).unwrap();
        assert_eq!(back.cells().collect::<Vec<_>>(), vec![(2, 3, 5)]);
        // A floor of solid tile 1 with a platform above: two rectangles.
        let mut f = TileCells::default();
        for x in 0..10 {
            f.set(x, 5, Some(1));
            f.set(x, 6, Some(1));
        }
        for x in 3..6 {
            f.set(x, 2, Some(1));
        }
        f.set(8, 2, Some(7)); // not solid
        f.set_solid(1, true);
        let mut r = f.solid_rects();
        r.sort();
        assert_eq!(r, vec![(0, 5, 10, 2), (3, 2, 3, 1)]);
        assert!(TileCells::from_value(&Value::st("T", vec![("rows", Value::List(vec![Value::str("1 x")]))])).is_err());
    }
}
