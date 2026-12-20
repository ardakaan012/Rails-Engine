//! What a raid level is made of, read from a scene file.
//!
//! Two kinds of scene files work:
//! - **Editor nodes** (`assets/raid.rscn`, made and changed in Rail Editor):
//!   every `BoxMesh` under a StaticBody is a solid box (drawn and collided at
//!   the mesh's size), every `PrismMesh` under a StaticBody is a ramp rising
//!   along its +X, the StaticBody with a `PlaneMesh` is the floor. Under
//!   `Spawns`: `PlayerSpawn`, children of `Enemies`, children of `Loot`
//!   (`Medkit*` = medkit, others = random loot). RigidBodies with a BoxMesh
//!   are pushable crates. The Area named `Extraction` is the extraction
//!   zone. The node `Raid` holds the raid settings as exported values of
//!   its script (`scripts/raid.rail`), editable in the Inspector.
//!   Markers are placed by the bottom of their cube.
//! - **The old text grid** (`GridMap` custom node, `assets/raid_grid.rscn`).
//!
//! Enemies navigate on a grid made from the level: every cell whose centre
//! is inside a box or ramp footprint is blocked.

use rail_assets::Value;
use rail_math::{Quat, Vec3};
use rail_physics::Aabb;
use rail_scene::{GridMap, NodeKind, SceneDoc, SceneResources};
use std::path::Path;

/// Script that declares the raid settings (relative to the project folder).
pub const SETTINGS_SCRIPT: &str = "scripts/raid.rail";
/// The shipped settings script (used when the project folder is unknown).
pub const SETTINGS_SRC: &str = include_str!("../../scripts/raid.rail");

/// Tunable raid rules (the `Raid` node in the editor).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RaidSettings {
    /// Seconds until the raid is lost.
    pub raid_time: f32,
    /// Seconds to stand in the extraction zone.
    pub extract_time: f32,
    pub mag_size: u32,
    pub reserve_ammo: u32,
    pub player_hp: f32,
    pub medkit_heal: f32,
    pub enemy_hp: f32,
    pub enemy_walk_speed: f32,
    pub enemy_sprint_speed: f32,
}

impl Default for RaidSettings {
    fn default() -> Self {
        Self {
            raid_time: 480.0,
            extract_time: 5.0,
            mag_size: 30,
            reserve_ammo: 150,
            player_hp: 100.0,
            medkit_heal: 50.0,
            enemy_hp: 100.0,
            enemy_walk_speed: 2.2,
            enemy_sprint_speed: 4.6,
        }
    }
}

impl RaidSettings {
    /// Apply `name = value` pairs (script defaults, then the scene's values).
    fn apply(&mut self, fields: &[(String, Value)]) {
        for (name, v) in fields {
            let Some(x) = v.as_f32() else { continue };
            let n = |x: f32| x.max(0.0).round() as u32;
            match name.as_str() {
                "raid_time" => self.raid_time = x.max(1.0),
                "extract_time" => self.extract_time = x.max(0.0),
                "mag_size" => self.mag_size = n(x).max(1),
                "reserve_ammo" => self.reserve_ammo = n(x),
                "player_hp" => self.player_hp = x.max(1.0),
                "medkit_heal" => self.medkit_heal = x.max(0.0),
                "enemy_hp" => self.enemy_hp = x.max(1.0),
                "enemy_walk_speed" => self.enemy_walk_speed = x.max(0.0),
                "enemy_sprint_speed" => self.enemy_sprint_speed = x.max(0.0),
                _ => {}
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct BoxPiece {
    pub center: Vec3,
    pub half: Vec3,
    pub rot: Quat,
    pub color: Vec3,
}

#[derive(Clone, Copy, Debug)]
pub struct RampPiece {
    /// Centre of the ramp's footprint, on the ground.
    pub base: Vec3,
    pub yaw: f32,
    pub len: f32,
    pub width: f32,
    pub height: f32,
    pub color: Vec3,
}

#[derive(Clone, Copy, Debug)]
pub struct CrateSpawn {
    /// Centre of the crate.
    pub pos: Vec3,
    pub half: Vec3,
    pub mass: f32,
    pub friction: f32,
}

/// Everything the raid needs to build its level.
#[derive(Clone, Debug)]
pub struct LevelDesc {
    pub name: String,
    pub half_x: f32,
    pub half_z: f32,
    pub floor_color: Vec3,
    pub boxes: Vec<BoxPiece>,
    pub ramps: Vec<RampPiece>,
    pub spawn: Vec3,
    pub enemies: Vec<Vec3>,
    /// Spawn point on the ground and kind (4 = medkit, else random loot).
    pub loot: Vec<(Vec3, u8)>,
    pub crates: Vec<CrateSpawn>,
    pub extract: Aabb,
    /// Navigation grid (and the level size shown in the report).
    pub nav: GridMap,
    pub settings: RaidSettings,
}

const FLOOR_COLOR: Vec3 = Vec3::new(0.34, 0.35, 0.32);

/// Read a level from scene text: editor nodes or the old text grid.
/// `base` is the project folder (for the settings script).
pub fn load_level(src: &str, base: Option<&Path>) -> Result<LevelDesc, String> {
    let body = src.lines().map(str::trim_start).find(|l| !l.is_empty() && !l.starts_with("//")).unwrap_or("");
    if !body.starts_with("Scene") {
        return LevelDesc::from_grid(GridMap::parse(src, b'#')?);
    }
    let mut lib = rail_scene::MeshLibrary::new(".");
    let mut store = rail_render::MeshStore::new();
    let mut res = lib.bind(&mut store);
    let doc = SceneDoc::parse(src, &mut res)?;
    let grid_id = res.custom_id("GridMap");
    if let Some(i) = doc.prefab.nodes.iter().position(|n| n.kind == NodeKind::Custom(grid_id)) {
        let data = doc.data(i).ok_or("GridMap node has no data")?;
        return LevelDesc::from_grid(GridMap::from_value(&doc.name, data, b'#')?);
    }
    LevelDesc::from_nodes(&doc, &res, base)
}

impl LevelDesc {
    /// The old text grid: one character per `cell` metres.
    pub fn from_grid(map: GridMap) -> Result<LevelDesc, String> {
        let cell = map.cell;
        let mut boxes = Vec::new();
        let run_box = |boxes: &mut Vec<BoxPiece>, x0: usize, x1: usize, y: usize, h: f32, color: Vec3| {
            let (ax, az) = map.cell_center(x0, y);
            let (bx, _) = map.cell_center(x1, y);
            let center = Vec3::new((ax + bx) * 0.5, h * 0.5, az);
            boxes.push(BoxPiece { center, half: Vec3::new((bx - ax) * 0.5 + cell * 0.5, h * 0.5, cell * 0.5), rot: Quat::IDENTITY, color });
        };
        let wall = Vec3::new(0.52, 0.5, 0.46);
        for (x0, x1, y) in map.runs(b'#') {
            let shade = 0.92 + 0.08 * ((y * 7 + x0) % 5) as f32 / 4.0;
            run_box(&mut boxes, x0, x1, y, 3.0, wall * shade);
        }
        for (x0, x1, y) in map.runs(b'h') {
            run_box(&mut boxes, x0, x1, y, 1.1, Vec3::new(0.46, 0.48, 0.5));
        }
        for (x0, x1, y) in map.runs(b'T') {
            run_box(&mut boxes, x0, x1, y, 1.5, Vec3::new(0.42, 0.4, 0.36));
        }
        let mut ramps = Vec::new();
        for (x0, x1, y) in map.runs(b'R') {
            let (ax, az) = map.cell_center(x0, y);
            let (bx, _) = map.cell_center(x1, y);
            let len = bx - ax + cell;
            ramps.push(RampPiece { base: Vec3::new((ax + bx) * 0.5, 0.0, az), yaw: 0.0, len, width: cell, height: 1.5, color: Vec3::new(0.5, 0.47, 0.4) });
        }
        for (x, y) in map.find(b'c') {
            let (cx, cz) = map.cell_center(x, y);
            boxes.push(BoxPiece { center: Vec3::new(cx, 0.6, cz), half: Vec3::new(0.85, 0.6, 0.85), rot: Quat::IDENTITY, color: Vec3::new(0.6, 0.44, 0.26) });
        }
        for (x, y) in map.find(b'p') {
            let (cx, cz) = map.cell_center(x, y);
            boxes.push(BoxPiece { center: Vec3::new(cx, 1.5, cz), half: Vec3::new(0.45, 1.5, 0.45), rot: Quat::IDENTITY, color: Vec3::new(0.44, 0.46, 0.5) });
        }
        let at = |(x, y): (usize, usize)| {
            let (cx, cz) = map.cell_center(x, y);
            Vec3::new(cx, 0.0, cz)
        };
        let spawn = map.find(b'P').next().map(at).ok_or("map has no P (player spawn)")?;
        let enemies = map.find(b'E').map(at).collect();
        let mut loot: Vec<(Vec3, u8)> = map.find(b'L').map(|c| (at(c), 0)).collect();
        loot.extend(map.find(b'M').map(|c| (at(c), 4)));
        let crates = map.find(b'C').map(|c| CrateSpawn { pos: at(c) + Vec3::new(0.0, 0.5, 0.0), half: Vec3::splat(0.5), mass: 30.0, friction: 0.7 }).collect();
        let mut lo = Vec3::splat(f32::MAX);
        let mut hi = Vec3::splat(f32::MIN);
        for c in map.find(b'X') {
            let p = at(c);
            lo = lo.min(p - Vec3::new(cell * 0.5, 0.0, cell * 0.5));
            hi = hi.max(p + Vec3::new(cell * 0.5, 2.0, cell * 0.5));
        }
        if lo.x > hi.x {
            return Err("map has no X (extraction)".into());
        }
        Ok(LevelDesc {
            name: map.name.clone(),
            half_x: map.width as f32 * cell * 0.5,
            half_z: map.height as f32 * cell * 0.5,
            floor_color: FLOOR_COLOR,
            boxes,
            ramps,
            spawn,
            enemies,
            loot,
            crates,
            extract: Aabb::new(lo, hi),
            nav: map,
            settings: RaidSettings::default(),
        })
    }

    /// Editor nodes (see the module docs).
    pub fn from_nodes(doc: &SceneDoc, res: &dyn SceneResources, base: Option<&Path>) -> Result<LevelDesc, String> {
        let nodes = &doc.prefab.nodes;
        // Global transforms (position, rotation, scale) and visibility, parents first.
        let mut xf: Vec<(Vec3, Quat, Vec3)> = Vec::with_capacity(nodes.len());
        let mut shown: Vec<bool> = Vec::with_capacity(nodes.len());
        for n in nodes {
            let l = n.local;
            let (g, vis) = match n.parent {
                Some(p) if (p as usize) < xf.len() => {
                    let (pp, pr, ps) = xf[p as usize];
                    ((pp + pr.rotate(ps.mul_elem(l.pos)), (pr * l.rot).normalize(), ps.mul_elem(l.scale)), shown[p as usize])
                }
                _ => ((l.pos, l.rot.normalize(), l.scale), true),
            };
            xf.push(g);
            shown.push(vis && n.visible);
        }
        let name_of = |i: usize| nodes[i].name.as_str();
        let parent_of = |i: usize| nodes[i].parent.map(|p| p as usize);
        let under = |mut i: usize, ancestor: &str| loop {
            match parent_of(i) {
                Some(p) if name_of(p) == ancestor => return true,
                Some(p) => i = p,
                None => return false,
            }
        };
        let mesh_of = |i: usize| match nodes[i].kind {
            NodeKind::MeshInstance { mesh, tint, .. } => res.mesh_name(mesh).map(|m| (m, tint)),
            _ => None,
        };
        let body_of = |i: usize| parent_of(i).map(|p| nodes[p].kind);

        let mut boxes = Vec::new();
        let mut ramps = Vec::new();
        let mut crates = Vec::new();
        let mut floor: Option<(f32, f32, Vec3)> = None;
        let mut spawn = None;
        let mut enemies = Vec::new();
        let mut loot = Vec::new();
        let mut extract = None;
        let mut settings = RaidSettings::default();
        for i in 0..nodes.len() {
            if !shown[i] {
                continue;
            }
            let (pos, rot, scale) = xf[i];
            let bottom = pos - Vec3::new(0.0, scale.y.abs() * 0.5, 0.0);
            if let Some((mesh, tint)) = mesh_of(i) {
                match (body_of(i), mesh.as_str()) {
                    (Some(NodeKind::StaticBody { .. }), "BoxMesh") => boxes.push(BoxPiece { center: pos, half: scale.abs() * 0.5, rot, color: tint }),
                    (Some(NodeKind::StaticBody { .. }), "PrismMesh") => {
                        let f = rot.rotate(Vec3::X);
                        ramps.push(RampPiece { base: bottom, yaw: (-f.z).atan2(f.x), len: scale.x.abs(), width: scale.z.abs(), height: scale.y.abs(), color: tint });
                    }
                    (Some(NodeKind::StaticBody { .. }), "PlaneMesh") => floor = Some((scale.x.abs(), scale.z.abs(), tint)),
                    (Some(NodeKind::RigidBody { body }), "BoxMesh") => crates.push(CrateSpawn { pos, half: scale.abs() * 0.5, mass: body.mass, friction: body.friction }),
                    _ if under(i, "Spawns") => {
                        let parent = parent_of(i).map(name_of).unwrap_or("");
                        if name_of(i).starts_with("PlayerSpawn") {
                            spawn.get_or_insert(bottom);
                        } else if parent == "Enemies" {
                            enemies.push(bottom);
                        } else if parent == "Loot" {
                            loot.push((bottom, if name_of(i).starts_with("Medkit") { 4 } else { 0 }));
                        }
                    }
                    _ => {}
                }
            }
            if let NodeKind::Area { half, .. } = nodes[i].kind {
                if extract.is_none() || name_of(i) == "Extraction" {
                    let h = half.mul_elem(scale.abs());
                    extract = Some(Aabb::new(pos - h, pos + h));
                }
            }
            if name_of(i) == "Raid" {
                settings = read_settings(doc.data(i), base);
            }
        }
        let spawn = spawn.ok_or("the scene has no PlayerSpawn under Spawns")?;
        let extract = extract.ok_or("the scene has no Extraction area")?;
        // Level size: the floor, else everything that was placed.
        let (half_x, half_z, floor_color) = match floor {
            Some(f) => f,
            None => {
                let mut m = spawn.abs();
                for b in &boxes {
                    m = m.max((b.center).abs() + b.half);
                }
                (m.x + 2.0, m.z + 2.0, FLOOR_COLOR)
            }
        };
        let nav = nav_grid(&doc.name, half_x, half_z, &boxes, &ramps, spawn, &enemies, &loot, &crates, &extract)?;
        Ok(LevelDesc { name: doc.name.clone(), half_x, half_z, floor_color, boxes, ramps, spawn, enemies, loot, crates, extract, nav, settings })
    }
}

/// Raid settings: the script's exported defaults, then the scene's values.
fn read_settings(data: Option<&Value>, base: Option<&Path>) -> RaidSettings {
    let mut s = RaidSettings::default();
    let Some(d) = data.filter(|d| d.name() == Some("Script")) else { return s };
    let file = d.get("file").and_then(|f| f.as_str()).unwrap_or("");
    let src = base.and_then(|b| std::fs::read_to_string(b.join(file)).ok()).or_else(|| (file == SETTINGS_SCRIPT).then(|| SETTINGS_SRC.to_string()));
    if let Some(info) = src.and_then(|src| rail_script::v2::inspect(&src).ok()) {
        let defaults: Vec<(String, Value)> = info.exports.into_iter().map(|e| (e.name, e.default)).collect();
        s.apply(&defaults);
    }
    if let Some(Value::Struct(_, f) | Value::Map(f)) = d.get("exports") {
        s.apply(f);
    }
    s
}

/// Enemy navigation grid (2 m cells) from the level pieces. Spawns and
/// the extraction zone are marked like in the old text grid.
#[allow(clippy::too_many_arguments)]
fn nav_grid(name: &str, half_x: f32, half_z: f32, boxes: &[BoxPiece], ramps: &[RampPiece], spawn: Vec3, enemies: &[Vec3], loot: &[(Vec3, u8)], crates: &[CrateSpawn], extract: &Aabb) -> Result<GridMap, String> {
    const CELL: f32 = 2.0;
    let w = ((half_x * 2.0 / CELL).round() as usize).max(1);
    let h = ((half_z * 2.0 / CELL).round() as usize).max(1);
    let mut tiles = vec![b'.'; w * h];
    let center = |x: usize, y: usize| Vec3::new(-(w as f32) * CELL * 0.5 + (x as f32 + 0.5) * CELL, 0.0, -(h as f32) * CELL * 0.5 + (y as f32 + 0.5) * CELL);
    let cell_of = |p: Vec3| {
        let x = ((p.x + w as f32 * CELL * 0.5) / CELL).floor();
        let y = ((p.z + h as f32 * CELL * 0.5) / CELL).floor();
        (x >= 0.0 && y >= 0.0 && (x as usize) < w && (y as usize) < h).then(|| y as usize * w + x as usize)
    };
    for y in 0..h {
        for x in 0..w {
            let c = center(x, y);
            // Boxes that stand on the ground (not things floating above head height).
            let in_box = boxes.iter().any(|b| {
                if b.center.y - b.half.y > 1.0 || b.center.y + b.half.y < 0.3 {
                    return false;
                }
                let d = b.rot.conjugate().rotate(Vec3::new(c.x, b.center.y, c.z) - b.center);
                d.x.abs() <= b.half.x && d.z.abs() <= b.half.z
            });
            let in_ramp = ramps.iter().any(|r| {
                let d = Quat::from_axis_angle(Vec3::Y, r.yaw).conjugate().rotate(c - r.base);
                d.x.abs() <= r.len * 0.5 && d.z.abs() <= r.width * 0.5
            });
            if in_box {
                tiles[y * w + x] = b'#';
            } else if in_ramp {
                tiles[y * w + x] = b'R';
            } else if c.x > extract.min.x && c.x < extract.max.x && c.z > extract.min.z && c.z < extract.max.z {
                tiles[y * w + x] = b'X';
            }
        }
    }
    let mut mark = |p: Vec3, t: u8| {
        if let Some(i) = cell_of(p) {
            if tiles[i] == b'.' {
                tiles[i] = t;
            }
        }
    };
    mark(spawn, b'P');
    enemies.iter().for_each(|&p| mark(p, b'E'));
    loot.iter().for_each(|&(p, k)| mark(p, if k == 4 { b'M' } else { b'L' }));
    crates.iter().for_each(|c| mark(c.pos, b'C'));
    let rows: Vec<String> = tiles.chunks(w).map(|r| String::from_utf8_lossy(r).into_owned()).collect();
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    GridMap::from_rows(name, CELL, &rows, b'#')
}
