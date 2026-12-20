//! TileMap2D editing: the tileset image, painting cells, solid tiles.

use crate::scene::EditScene;
use rail_scene::{NodeId, NodeKind, TileCells, TileCellsHandle};
use std::sync::Arc;

/// What the Inspector and the 2D view need to know about a TileMap2D.
pub struct TileMapInfo {
    pub texture: Option<String>,
    pub tile_size: u16,
    /// Tiles across and down in the tileset image (0 without one).
    pub cols: u32,
    pub rows: u32,
    pub cells: Option<Arc<TileCells>>,
}

impl EditScene {
    pub fn tilemap_info(&self, id: NodeId) -> Option<TileMapInfo> {
        let NodeKind::TileMap2D { texture, tile_size, cells, .. } = self.kind_of(id)? else { return None };
        let img = self.lib.texture_store().get(rail_render::TextureHandle(texture)).filter(|_| texture != u32::MAX);
        let (cols, rows) = img.map(|i| rail_scene::tilemap::atlas_grid(i.w, i.h, tile_size)).unwrap_or((0, 0));
        Some(TileMapInfo {
            texture: img.and_then(|_| self.lib.texture_path(rail_render::TextureHandle(texture))).map(str::to_string),
            tile_size,
            cols,
            rows,
            cells: self.lib.tile_cells(cells).cloned(),
        })
    }

    /// The node's cells, made when it has none and copied when another
    /// TileMap2D shares them (a duplicate), so painting changes this one.
    fn own_tile_cells(&mut self, id: NodeId) -> Option<TileCellsHandle> {
        let NodeKind::TileMap2D { texture, tile_size, cells, collision_layer } = self.kind_of(id)? else { return None };
        let shared = self.tree.iter().any(|(o, n)| o != id && matches!(n.kind, NodeKind::TileMap2D { cells: c, .. } if c == cells));
        if self.lib.tile_cells(cells).is_some() && !shared {
            return Some(cells);
        }
        let copy = self.lib.tile_cells(cells).map(|c| (**c).clone()).unwrap_or_default();
        let h = self.lib.add_tile_cells(copy);
        if let Some(n) = self.tree.get_mut(id) {
            n.kind = NodeKind::TileMap2D { texture, tile_size, cells: h, collision_layer };
        }
        Some(h)
    }

    /// Change cells of a TileMap2D (one undo step per `key`): `tile` None
    /// erases. Returns how many cells changed.
    pub fn paint_tiles(&mut self, id: NodeId, cells: &[(i32, i32)], tile: Option<u16>, key: u64) -> usize {
        let Some(h) = self.own_tile_cells(id) else { return 0 };
        let todo: Vec<(i32, i32)> = match self.lib.tile_cells(h) {
            Some(c) => cells.iter().copied().filter(|&(x, y)| c.get(x, y) != tile).collect(),
            None => return 0,
        };
        if todo.is_empty() {
            return 0;
        }
        self.label_next(if tile.is_some() { "Paint Tiles" } else { "Erase Tiles" });
        self.begin_change(key);
        let Some(c) = self.lib.tile_cells_mut(h) else { return 0 };
        todo.iter().filter(|&&(x, y)| c.set(x, y, tile)).count()
    }

    /// Fill the empty or same-tile area around a cell (flood fill, at most
    /// 65536 cells, inside the painted area and the start cell).
    pub fn fill_tiles(&mut self, id: NodeId, start: (i32, i32), tile: Option<u16>, key: u64) -> usize {
        let Some(info) = self.tilemap_info(id) else { return 0 };
        let c = info.cells.map(|c| (*c).clone()).unwrap_or_default();
        let target = c.get(start.0, start.1);
        if target == tile {
            return 0;
        }
        let m = 0;
        let (x0, y0) = (c.origin.0.min(start.0) - m, c.origin.1.min(start.1) - m);
        let (x1, y1) = ((c.origin.0 + c.w as i32).max(start.0 + 1) + m, (c.origin.1 + c.h as i32).max(start.1 + 1) + m);
        let mut seen = std::collections::HashSet::new();
        let mut stack = vec![start];
        let mut out = Vec::new();
        while let Some((x, y)) = stack.pop() {
            if x < x0 || y < y0 || x >= x1 || y >= y1 || c.get(x, y) != target || !seen.insert((x, y)) {
                continue;
            }
            out.push((x, y));
            if out.len() >= 65536 {
                break;
            }
            stack.extend([(x + 1, y), (x - 1, y), (x, y + 1), (x, y - 1)]);
        }
        self.paint_tiles(id, &out, tile, key)
    }

    /// Mark a tile of the tileset as solid (it collides) or not.
    pub fn set_tile_solid(&mut self, id: NodeId, tile: u16, on: bool, key: u64) {
        let Some(h) = self.own_tile_cells(id) else { return };
        if self.lib.tile_cells(h).is_some_and(|c| c.is_solid(tile) == on) {
            return;
        }
        self.label_next(if on { "Make Tile Solid" } else { "Make Tile Not Solid" });
        self.begin_change(key);
        if let Some(c) = self.lib.tile_cells_mut(h) {
            c.set_solid(tile, on);
        }
    }

    /// Empty the whole map.
    pub fn clear_tiles(&mut self, id: NodeId, key: u64) {
        let Some(h) = self.own_tile_cells(id) else { return };
        if self.lib.tile_cells(h).is_some_and(|c| c.count() == 0) {
            return;
        }
        self.label_next("Clear Tiles");
        self.begin_change(key);
        if let Some(c) = self.lib.tile_cells_mut(h) {
            c.clear();
        }
    }

    /// Use another tileset image (None = none).
    pub fn set_tilemap_texture(&mut self, id: NodeId, path: Option<&str>, key: u64) -> Result<(), String> {
        let Some(NodeKind::TileMap2D { tile_size, cells, collision_layer, .. }) = self.kind_of(id) else { return Err("not a TileMap2D".into()) };
        let texture = match path.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => self.lib.texture(p)?.0,
            None => u32::MAX,
        };
        self.set_kind(id, NodeKind::TileMap2D { texture, tile_size, cells, collision_layer }, key);
        Ok(())
    }

    /// The cell under a scene point (pixels) of a TileMap2D.
    pub fn tile_at(&self, id: NodeId, p: rail_math::Vec2) -> Option<(i32, i32)> {
        let NodeKind::TileMap2D { tile_size, .. } = self.kind_of(id)? else { return None };
        Some(rail_scene::tilemap::cell_at(&self.global(id), tile_size, p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nodes::NewNode;
    use crate::scene::SceneTemplate;

    #[test]
    fn painting_tiles_is_saved_undone_and_kept_apart_from_duplicates() {
        let dir = std::env::temp_dir().join(format!("rail_tiles_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let px: Vec<u32> = vec![0xff80_8080; 64 * 32];
        std::fs::write(dir.join("tiles.png"), rail_assets::png::encode(&px, 64, 32)).unwrap();
        let mut s = EditScene::new(SceneTemplate::TwoD, &dir);
        let id = s.add_node(s.root, NewNode::TileMap2D).unwrap();
        s.set_tilemap_texture(id, Some("tiles.png"), 1).unwrap();
        let info = s.tilemap_info(id).unwrap();
        assert_eq!((info.cols, info.rows, info.tile_size), (4, 2, 16));
        assert_eq!(s.paint_tiles(id, &[(0, 0), (1, 0), (2, 0)], Some(5), 2), 3);
        assert_eq!(s.paint_tiles(id, &[(3, 0)], Some(5), 2), 1, "same stroke");
        s.end_change();
        s.set_tile_solid(id, 5, true, 3);
        s.end_change();
        assert_eq!(s.fill_tiles(id, (0, 1), Some(1), 4), 4, "fill stays inside the painted area (rows 0 and 1)");
        s.end_change();
        s.undo();
        let c = s.tilemap_info(id).unwrap().cells.unwrap();
        assert_eq!((c.count(), c.is_solid(5)), (4, true));
        s.undo();
        let c = s.tilemap_info(id).unwrap().cells.unwrap();
        assert!(!c.is_solid(5), "undo the solid flag");
        s.undo();
        assert_eq!(s.tilemap_info(id).unwrap().cells.map(|c| c.count()).unwrap_or(0), 0, "one undo step for the stroke");
        s.redo();
        s.redo();
        let text = s.to_ron();
        assert!(text.contains("texture: \"tiles.png\"") && text.contains("solid: [5]") && text.contains("rows: [\"5 5 5 5\"]"), "{text}");
        s.save_as(dir.join("t.rscn")).unwrap();
        let mut back = EditScene::open(dir.join("t.rscn"), &dir).unwrap();
        let t = back.subtree(back.root).into_iter().find(|n| matches!(back.kind_of(*n), Some(NodeKind::TileMap2D { .. }))).unwrap();
        assert_eq!(back.tilemap_info(t).unwrap().cells.unwrap().get(3, 0), Some(5));
        // A copy with the same cells: painting one leaves the other.
        let k = back.kind_of(t).unwrap();
        let other = back.add_node(back.root, NewNode::TileMap2D).unwrap();
        back.set_kind(other, k, 9);
        back.paint_tiles(other, &[(0, 0)], None, 10);
        assert_eq!(back.tilemap_info(t).unwrap().cells.unwrap().get(0, 0), Some(5));
        assert_eq!(back.tilemap_info(other).unwrap().cells.unwrap().get(0, 0), None);
        std::fs::remove_dir_all(&dir).ok();
    }
}
