//! The scene being edited: its node tree, mesh resources, per-node data
//! (scripts and other game data), selection, undo/redo, and save/load.
//!
//! Every change goes through `begin_change(key)`: the first change with a
//! new key records an undo step, later changes with the same key (one slider
//! drag, one typed number) join it. The UI calls `end_change` once the mouse
//! is released, so the next edit starts a new step.

use crate::nodes::{self, NewNode, Primitive};
use rail_assets::Value;
use rail_math::{Mat4, Quat, Vec3};
use rail_render::{MeshHandle, MeshStore};
use rail_scene::{Instance, MeshLibrary, Name, NodeId, NodeKind, Prefab, PrefabNode, SceneDoc, SceneResources, SceneTree, Transform};
use std::path::{Path, PathBuf};

/// Most nodes an open scene holds (instanced scenes counted in), as the game.
const CAPACITY: usize = 16384;
const UNDO_LIMIT: usize = 300;
/// Why a node of an instanced scene cannot be changed here.
pub const FROZEN: &str = "this node comes from an instanced scene: change it in that scene's file (Open in the Inspector), or use Make Local";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneTemplate {
    ThreeD,
    TwoD,
}

#[derive(Clone, Debug)]
struct Snapshot {
    prefab: Prefab,
    data: Vec<(usize, Value)>,
    instances: Vec<(usize, Instance)>,
    owned: Vec<usize>,
    selected: Option<usize>,
    /// TileMap2D cells (shared until painted).
    tiles: Vec<std::sync::Arc<rail_scene::TileCells>>,
    /// What the change that followed this state did ("Move Cube", ...).
    label: String,
}

/// Mesh resource for a model file: `Gltf("x.glb")`, `Obj("x.obj")`; None
/// for other files.
pub fn model_resource(rel: &str) -> Option<Value> {
    let ext = Path::new(rel).extension()?.to_string_lossy().to_ascii_lowercase();
    let kind = match ext.as_str() {
        "glb" | "gltf" => "Gltf",
        "obj" => "Obj",
        _ => return None,
    };
    Some(Value::Tuple(Some(kind.into()), vec![Value::str(rel)]))
}

/// A skinned mesh node posed by the animation preview.
struct PreviewSkin {
    node: NodeId,
    /// The mesh the node really shows (the copy is made from it).
    source: MeshHandle,
    own: MeshHandle,
    model: std::sync::Arc<rail_assets::gltf::Model>,
    pose: rail_render::Pose,
    palette: Vec<rail_math::Mat4>,
    touched: bool,
}

/// An Animator's clip playing in the editor.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimatorPreview {
    pub animator: NodeId,
    pub clip: String,
    pub time: f32,
}

/// What a MeshInstance3D shows (Inspector info line).
#[derive(Clone, Debug, PartialEq)]
pub struct MeshInfo {
    pub triangles: usize,
    pub vertices: usize,
    /// Bones of a skinned glTF model (0: not skinned).
    pub bones: usize,
    /// Animations in the model file.
    pub clips: Vec<String>,
    /// The Animator under the node, if any.
    pub animator: Option<NodeId>,
}

pub struct EditScene {
    /// Scene file, once saved or opened.
    pub path: Option<PathBuf>,
    /// Project folder: relative paths in the scene resolve against it.
    pub base: PathBuf,
    pub name: String,
    pub tree: SceneTree,
    /// The scene's own root node (the tree's root sits above it).
    pub root: NodeId,
    pub meshes: MeshStore,
    pub lib: MeshLibrary,
    data: Vec<(NodeId, Value)>,
    /// Nodes that are instances of other scene files.
    instances: Vec<(NodeId, Instance)>,
    /// Nodes that came from an instanced scene: shown, not editable or saved.
    owned: Vec<NodeId>,
    /// Instanced scenes that could not be loaded, already reported.
    reported_scenes: Vec<String>,
    pub selected: Option<NodeId>,
    /// Other selected nodes (Ctrl+click), besides `selected`.
    pub multi: Vec<NodeId>,
    /// Label for the next undo step (see [`EditScene::label_next`]).
    next_label: Option<String>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    open_change: Option<u64>,
    /// Changed since the last save.
    pub dirty: bool,
    /// Bumped on every change (and undo/redo), so views know to refresh.
    pub revision: u64,
    /// Files the scene's meshes and animations come from, checked for
    /// changes by `poll_files`.
    watch: rail_assets::FileWatcher,
    watch_timer: f64,
    /// Missing files already reported by `poll_files`.
    reported_missing: Vec<String>,
    next_key: u64,
    /// Animation preview: nodes the timeline moved, with their real values
    /// (transform, visible, kind) to put back.
    preview: Vec<(NodeId, Transform, bool, NodeKind)>,
    /// Skinned meshes posed by the preview: their own mesh copies (kept
    /// for the next preview) and poses.
    preview_skins: Vec<PreviewSkin>,
    /// An Animator's clip playing in the editor (Inspector > Preview).
    animator_preview: Option<AnimatorPreview>,
    /// Particles3D nodes playing in the editor's views (never saved).
    pub particles: rail_scene::SceneParticles,
    /// Play particles in the editor (Inspector > Particles > Preview).
    pub particle_preview: bool,
    /// Bumped on every particle preview step, so views know to redraw.
    pub particle_tick: u64,
    /// What particles are drawn with (made on the first preview step).
    pub particle_look: Option<rail_scene::ParticleLook>,
    /// The card mesh and font atlas for Sprite3D/Label3D (made by
    /// `prepare_cards` the first time the scene has one).
    pub cards: Option<(rail_render::MeshHandle, Option<rail_render::TextureHandle>)>,
    /// The scene revision the SkeletonIK3D preview was last made for.
    ik_preview_rev: u64,
    /// A NavigationRegion3D baked for the editor: (region, scene revision,
    /// the map, its outline). Baked again when the scene changes.
    nav_preview: Option<NavPreview>,
    /// LightmapGI: the shown bake, a bake on its way (see `lightmap`).
    pub lightmaps: crate::lightmap::LightmapState,
}

/// A baked NavigationRegion3D for the editor: (region, scene revision,
/// the map, the outline of its walkable floor).
type NavPreview = (NodeId, u64, rail_scene::NavMap, Vec<(rail_math::Vec3, rail_math::Vec3)>);

/// Path of prefab node `i` ("Main/Door/Hinge").
fn prefab_path(p: &Prefab, i: usize) -> String {
    let mut parts = Vec::new();
    let mut cur = Some(i);
    while let Some(c) = cur {
        let Some(n) = p.nodes.get(c) else { break };
        parts.push(n.name.as_str());
        cur = n.parent.map(|x| x as usize);
    }
    parts.reverse();
    parts.join("/")
}

fn rel_path(base: &Path, p: &Path) -> String {
    p.strip_prefix(base).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

/// Rotation from orthonormal axes (columns), used when re-parenting.
pub(crate) fn quat_from_axes(x: Vec3, y: Vec3, z: Vec3) -> Quat {
    let (m00, m11, m22) = (x.x, y.y, z.z);
    let tr = m00 + m11 + m22;
    let q = if tr > 0.0 {
        let s = (tr + 1.0).sqrt() * 2.0;
        Quat::new((y.z - z.y) / s, (z.x - x.z) / s, (x.y - y.x) / s, 0.25 * s)
    } else if m00 > m11 && m00 > m22 {
        let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        Quat::new(0.25 * s, (y.x + x.y) / s, (z.x + x.z) / s, (y.z - z.y) / s)
    } else if m11 > m22 {
        let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        Quat::new((y.x + x.y) / s, 0.25 * s, (z.y + y.z) / s, (z.x - x.z) / s)
    } else {
        let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        Quat::new((z.x + x.z) / s, (z.y + y.z) / s, 0.25 * s, (x.y - y.x) / s)
    };
    q.normalize()
}

impl EditScene {
    /// A new scene to start work in: a 3D scene also gets a sun (with
    /// shadows) and a WorldEnvironment with the modern look (filmic light,
    /// sky ambient, soft shadows, SSAO, bloom, FXAA). 2D: just the root.
    pub fn new_lit(template: SceneTemplate, base: impl AsRef<Path>) -> EditScene {
        let mut s = EditScene::new(template, base);
        if template == SceneTemplate::ThreeD {
            let root = s.root;
            let sun_rot = rail_math::Quat::new(-0.5, 0.3, 0.15, 0.8).normalize();
            s.tree.add(root, "Sun", NodeKind::Light { color: Vec3::new(1.0, 0.96, 0.9), intensity: 1.1, range: 0.0, shadow: true }, Transform::new(Vec3::new(0.0, 6.0, 0.0), sun_rot, Vec3::ONE));
            s.tree.add(root, "WorldEnvironment", crate::nodes::initial_kind(crate::nodes::NewNode::WorldEnvironment), Transform::IDENTITY);
            s.tree.update_transforms();
        }
        s
    }

    /// A new, unsaved scene with just a root node.
    pub fn new(template: SceneTemplate, base: impl AsRef<Path>) -> EditScene {
        let mut tree = SceneTree::new(CAPACITY);
        let top = tree.root();
        let (kind, name) = match template {
            SceneTemplate::ThreeD => (NodeKind::Node3D, "Main"),
            SceneTemplate::TwoD => (NodeKind::Node2D, "Main"),
        };
        let root = tree.add(top, name, kind, Transform::IDENTITY).expect("empty tree has room");
        tree.update_transforms();
        EditScene {
            path: None,
            base: base.as_ref().to_path_buf(),
            name: name.to_string(),
            tree,
            root,
            meshes: MeshStore::new(),
            lib: {
                // A deleted model shows as a placeholder; the scene still opens.
                let mut lib = MeshLibrary::new(base.as_ref());
                lib.placeholder_missing = true;
                lib
            },
            data: Vec::new(),
            instances: Vec::new(),
            owned: Vec::new(),
            reported_scenes: Vec::new(),
            selected: None,
            multi: Vec::new(),
            next_label: None,
            undo: Vec::new(),
            redo: Vec::new(),
            open_change: None,
            dirty: false,
            revision: 1,
            next_key: 1 << 40,
            preview: Vec::new(),
            preview_skins: Vec::new(),
            animator_preview: None,
            particles: rail_scene::SceneParticles::default(),
            particle_preview: true,
            particle_tick: 0,
            particle_look: None,
            cards: None,
            ik_preview_rev: 0,
            nav_preview: None,
            lightmaps: Default::default(),
            watch: rail_assets::FileWatcher::new(0.0),
            watch_timer: 0.0,
            reported_missing: Vec::new(),
        }
    }

    /// Open a scene file (`base` = project folder).
    pub fn open(path: impl AsRef<Path>, base: impl AsRef<Path>) -> Result<EditScene, String> {
        let mut s = EditScene::new(SceneTemplate::ThreeD, &base);
        let doc = SceneDoc::load(&path.as_ref().to_string_lossy(), &mut s.lib.bind(&mut s.meshes))?;
        s.name = doc.name.clone();
        let tiles = s.lib.all_tile_cells().to_vec();
        s.restore(&Snapshot { prefab: doc.prefab, data: doc.data, instances: doc.instances, owned: doc.owned, selected: None, tiles, label: String::new() });
        s.path = Some(path.as_ref().to_path_buf());
        s.dirty = false;
        Ok(s)
    }

    /// The scene as a document (what gets saved).
    pub fn to_doc(&mut self) -> SceneDoc {
        let s = self.snapshot();
        SceneDoc { name: self.name.clone(), prefab: s.prefab, data: s.data, instances: s.instances, owned: s.owned }
    }

    /// Scene file text.
    pub fn to_ron(&mut self) -> String {
        let doc = self.to_doc();
        let b = self.lib.bind(&mut self.meshes);
        doc.to_ron(&b)
    }

    /// Save to `path` (and remember it as the scene's file).
    pub fn save_as(&mut self, path: impl AsRef<Path>) -> Result<(), String> {
        let path = path.as_ref();
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
        }
        let text = self.to_ron();
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        self.path = Some(path.to_path_buf());
        self.dirty = false;
        Ok(())
    }

    /// Save to the scene's own file. Errors if it was never saved.
    pub fn save(&mut self) -> Result<PathBuf, String> {
        let p = self.path.clone().ok_or("this scene has no file yet: use Save Scene As")?;
        self.save_as(&p)?;
        Ok(p)
    }

    /// File name for window titles: "main.rscn" or "(unsaved)".
    pub fn title(&self) -> String {
        let n = self.path.as_ref().and_then(|p| p.file_name()).map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| "(unsaved)".into());
        if self.dirty {
            format!("{n} *")
        } else {
            n
        }
    }

    /// Path of the scene file relative to the project folder.
    pub fn rel_path(&self) -> Option<String> {
        self.path.as_ref().map(|p| rel_path(&self.base, p))
    }

    // ------------------------------------------------------------ instances

    /// `id` came from an instanced scene: shown, but changed only in its
    /// own scene file.
    pub fn frozen(&self, id: NodeId) -> bool {
        self.owned.contains(&id)
    }

    /// What a node of an instanced scene is in its scene file: (node, text).
    pub fn instance_base(&self, id: NodeId) -> Option<(rail_scene::PrefabNode, String)> {
        if !self.frozen(id) {
            return None;
        }
        let owner = self.pick_target(id);
        let inst = self.instance_of(owner)?;
        let mut parts = Vec::new();
        let mut cur = id;
        while cur != owner {
            parts.push(self.name_of(cur).to_string());
            cur = self.parent_of(cur)?;
        }
        parts.reverse();
        let path = parts.join("/");
        inst.base.iter().find(|(p, ..)| *p == path).map(|(_, n, t)| (*n, t.clone()))
    }

    /// A node of an instanced scene changed here (it is saved as an override).
    pub fn is_overridden(&self, id: NodeId) -> bool {
        let Some((b, text)) = self.instance_base(id) else { return false };
        let Some(n) = self.tree.get(id) else { return false };
        n.kind != b.kind || *n.local() != b.local || n.visible != b.visible || self.tree.text(id) != text
    }

    /// Put a node of an instanced scene back as its scene file has it.
    pub fn revert_override(&mut self, id: NodeId, key: u64) {
        let Some((b, text)) = self.instance_base(id) else { return };
        if !self.is_overridden(id) {
            return;
        }
        self.label_next("Revert to Scene File");
        self.begin_change(key);
        if let Some(n) = self.tree.get_mut(id) {
            n.kind = b.kind;
        }
        self.tree.set_local(id, b.local);
        self.tree.set_visible(id, b.visible);
        self.tree.set_text(id, &text);
        self.tree.update_transforms();
    }

    /// The instanced scene `id` is the root of, if it is one.
    pub fn instance_of(&self, id: NodeId) -> Option<&Instance> {
        self.instances.iter().find(|(n, _)| *n == id).map(|(_, v)| v)
    }

    /// What a click on `id` in the viewport selects: the instance it is
    /// part of (its nodes cannot be edited on their own).
    pub fn pick_target(&self, id: NodeId) -> NodeId {
        let mut cur = id;
        while self.frozen(cur) {
            match self.parent_of(cur) {
                Some(p) => cur = p,
                None => break,
            }
        }
        cur
    }

    /// Scene files the scene instances, nested ones included.
    pub fn instance_files(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for (_, i) in &self.instances {
            for f in &i.files {
                if !out.contains(f) {
                    out.push(f.clone());
                }
            }
        }
        out
    }

    /// Add the scene file `rel` (project-relative) under `parent` as an
    /// instance; selects it.
    pub fn add_instance(&mut self, parent: NodeId, rel: &str, pos: Vec3) -> Result<NodeId, String> {
        let parent = if self.contains(parent) { parent } else { self.root };
        if self.frozen(parent) {
            return Err(FROZEN.into());
        }
        let rel = rel.replace('\\', "/");
        let me = self.rel_path();
        if me.as_deref() == Some(rel.as_str()) {
            return Err(format!("{rel} is this scene: a scene cannot contain itself"));
        }
        let src = std::fs::read_to_string(self.base.join(&rel)).map_err(|e| format!("{rel}: {e}"))?;
        let stem = Path::new(&rel).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Scene".into());
        let root_name = rail_assets::parse_ron(&src)
            .ok()
            .and_then(|v| v.get("nodes").and_then(|n| n.items().first().and_then(|r| r.get("name")).and_then(|n| n.as_str()).map(str::to_string)))
            .filter(|n| !n.is_empty())
            .unwrap_or(stem);
        // Read through the scene reader, as a scene holding just the instance.
        let wrapper = Value::st(
            "Scene",
            vec![
                ("name", Value::str("x")),
                ("nodes", Value::List(vec![Value::st("", vec![("name", Value::str("x"))]), Value::st("", vec![("name", Value::str(&root_name)), ("instance", Value::str(&rel))])])),
            ],
        );
        let before = self.lib.missing_scenes.len();
        let doc = SceneDoc::from_value(&wrapper, &mut self.lib.bind(&mut self.meshes))?;
        let inst = doc.instance_of(1).cloned().ok_or("not a scene instance")?;
        if inst.missing {
            let e = self.lib.missing_scenes.get(before).map(|(_, e)| e.clone()).unwrap_or_else(|| format!("{rel} could not be loaded"));
            self.lib.missing_scenes.truncate(before);
            return Err(e);
        }
        if let Some(me) = &me {
            if inst.files.contains(me) {
                return Err(format!("{rel} contains this scene ({me}): a scene cannot contain itself"));
            }
        }
        let n = doc.prefab.len() - 1;
        if self.tree.capacity() - self.tree.len() < n {
            return Err("the scene is full".into());
        }
        // The instance with its nodes, rooted at the instance.
        let mut prefab = Prefab::default();
        for pn in &doc.prefab.nodes[1..] {
            prefab.nodes.push(PrefabNode { parent: pn.parent.and_then(|p| p.checked_sub(1)), ..*pn });
        }
        prefab.texts = doc.prefab.texts.iter().filter(|(k, _)| *k >= 1).map(|(k, t)| (k - 1, t.clone())).collect();
        self.one_shot();
        let sub = SceneDoc { prefab, ..Default::default() };
        let ids = sub.instantiate(&mut self.tree, parent).ok_or("could not add the scene")?;
        let id = ids[0];
        let name = self.unique_child_name(parent, &root_name, Some(id));
        if let Some(node) = self.tree.get_mut(id) {
            node.name = Name::new(&name);
        }
        self.tree.set_local(id, Transform::from_pos(pos));
        for (k, v) in &doc.data {
            if *k >= 1 {
                self.data.push((ids[k - 1], v.clone()));
            }
        }
        for k in &doc.owned {
            self.owned.push(ids[k - 1]);
        }
        self.instances.push((id, inst));
        self.tree.update_transforms();
        self.selected = Some(id);
        self.multi.clear();
        Ok(id)
    }

    /// Save the branch at `id` as the scene file `rel` and put an instance
    /// of it in its place (one undo step).
    pub fn save_branch_as_scene(&mut self, id: NodeId, rel: &str) -> Result<NodeId, String> {
        if id == self.root {
            return Err("this is the scene's root, the whole scene: use Save Scene As".into());
        }
        if !self.contains(id) {
            return Err("no such node".into());
        }
        if self.frozen(id) {
            return Err(FROZEN.into());
        }
        if let Some(i) = self.instance_of(id) {
            return Err(format!("this node already is an instance of {}", i.path));
        }
        let rel = rel.replace('\\', "/");
        if !rel.ends_with(".rscn") {
            return Err("scene files end in .rscn".into());
        }
        if self.rel_path().as_deref() == Some(rel.as_str()) {
            return Err(format!("{rel} is this scene"));
        }
        let parent = self.parent_of(id).ok_or("no parent")?;
        let (local, name) = (self.local(id), self.name_of(id).to_string());
        let (prefab, ids) = Prefab::from_subtree_with_ids(&mut self.tree, id);
        let pos_of = |n: &NodeId| ids.iter().position(|i| i == n);
        let mut doc = SceneDoc { name: name.clone(), prefab, ..Default::default() };
        doc.data = self.data.iter().filter_map(|(n, v)| pos_of(n).map(|i| (i, v.clone()))).collect();
        doc.instances = self.instances.iter().filter_map(|(n, v)| pos_of(n).map(|i| (i, v.clone()))).collect();
        doc.owned = self.owned.iter().filter_map(pos_of).collect();
        doc.owned.sort_unstable();
        if doc.instances.iter().any(|(_, i)| i.files.contains(&rel)) {
            return Err(format!("the branch contains an instance of {rel}: a scene cannot contain itself"));
        }
        // The file is a scene of its own: its root sits at the origin.
        doc.prefab.nodes[0].local = Transform::IDENTITY;
        let text = doc.to_ron(&self.lib.bind(&mut self.meshes));
        let path = self.base.join(&rel);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        std::fs::write(&path, text).map_err(|e| format!("{rel}: {e}"))?;
        self.label_next(format!("Save Branch {name} as Scene"));
        self.delete(id);
        let new = match self.add_instance(parent, &rel, local.pos) {
            Ok(n) => n,
            Err(e) => {
                self.undo();
                return Err(e);
            }
        };
        // One undo step: drop the one add_instance recorded.
        self.undo.pop();
        self.tree.set_local(new, local);
        if let Some(n) = self.tree.get_mut(new) {
            n.name = Name::new(&name);
        }
        self.tree.update_transforms();
        Ok(new)
    }

    /// Unlink an instance: its nodes become the scene's own (editable and
    /// saved here; changes to the scene file no longer show).
    pub fn make_local(&mut self, id: NodeId) -> Result<(), String> {
        if self.frozen(id) {
            return Err(FROZEN.into());
        }
        let Some(i) = self.instances.iter().position(|(n, _)| *n == id) else {
            return Err("this node is not an instanced scene".into());
        };
        self.label_next(format!("Make Local {}", self.name_of(id)));
        self.one_shot();
        self.instances.remove(i);
        let sub = self.subtree(id);
        self.owned.retain(|n| !sub.contains(n));
        Ok(())
    }

    /// Read the instanced scene files again (one changed): the scene, and
    /// its undo history, show what the files hold now.
    pub fn reload_instances(&mut self) -> Result<(), String> {
        let sel = self.selected.map(|s| self.path_to(s));
        let current = self.snapshot();
        // Undo steps first: the current state decides which files are missing.
        for i in 0..self.undo.len() + self.redo.len() {
            let s = if i < self.undo.len() { &self.undo[i] } else { &self.redo[i - self.undo.len()] };
            if s.instances.is_empty() {
                continue;
            }
            let s = s.clone();
            if let Ok(fresh) = self.reexpand(&s) {
                if i < self.undo.len() {
                    self.undo[i] = fresh;
                } else {
                    let r = i - self.undo.len();
                    self.redo[r] = fresh;
                }
            }
        }
        self.lib.missing_scenes.clear();
        let fresh = self.reexpand(&current)?;
        self.restore(&fresh);
        self.selected = sel.and_then(|p| self.tree.get_node(self.tree.root(), &p));
        Ok(())
    }

    /// `s` saved and read back: its instances read their files again.
    fn reexpand(&mut self, s: &Snapshot) -> Result<Snapshot, String> {
        let doc = SceneDoc { name: self.name.clone(), prefab: s.prefab.clone(), data: s.data.clone(), instances: s.instances.clone(), owned: s.owned.clone() };
        let text = doc.to_ron(&self.lib.bind(&mut self.meshes));
        let d = SceneDoc::parse(&text, &mut self.lib.bind(&mut self.meshes))?;
        // The selected node, found again by its path.
        let selected = s.selected.and_then(|i| {
            let path = prefab_path(&s.prefab, i);
            (0..d.prefab.len()).find(|&j| prefab_path(&d.prefab, j) == path)
        });
        let tiles = self.lib.all_tile_cells().to_vec();
        Ok(Snapshot { prefab: d.prefab, data: d.data, instances: d.instances, owned: d.owned, selected, tiles, label: s.label.clone() })
    }

    /// Path of `id` from the tree's top ("Main/Door/Hinge").
    fn path_to(&self, id: NodeId) -> String {
        let mut parts = Vec::new();
        let mut cur = Some(id);
        while let Some(c) = cur.filter(|c| *c != self.tree.root()) {
            parts.push(self.name_of(c).to_string());
            cur = self.parent_of(c);
        }
        parts.reverse();
        parts.join("/")
    }

    // ------------------------------------------------------------ snapshots

    fn snapshot(&mut self) -> Snapshot {
        // Save what the nodes really are, not what the animation preview shows.
        let shown: Vec<(NodeId, Transform, bool, NodeKind)> = self.preview.iter().filter_map(|(id, ..)| self.tree.get(*id).map(|n| (*id, *n.local(), n.visible, n.kind))).collect();
        let real = self.preview.clone();
        self.put_nodes(&real);
        let s = self.snapshot_now();
        self.put_nodes(&shown);
        s
    }

    fn put_nodes(&mut self, v: &[(NodeId, Transform, bool, NodeKind)]) {
        if v.is_empty() {
            return;
        }
        for (id, t, vis, kind) in v {
            self.tree.set_local(*id, *t);
            self.tree.set_visible(*id, *vis);
            if let Some(n) = self.tree.get_mut(*id) {
                n.kind = *kind;
            }
        }
        self.tree.update_transforms();
    }

    /// Show animated values on nodes without changing the scene (the
    /// timeline's preview). `end_preview` puts the real values back.
    pub fn preview_values(&mut self, values: &[(NodeId, rail_render::TrackProp, rail_math::Vec4)]) {
        use rail_render::TrackProp;
        for &(id, prop, v) in values {
            let Some(n) = self.tree.get(id) else { continue };
            if !self.preview.iter().any(|p| p.0 == id) {
                self.preview.push((id, *n.local(), n.visible, n.kind));
            }
            let v3 = Vec3::new(v.x, v.y, v.z);
            match prop {
                TrackProp::Position | TrackProp::Rotation | TrackProp::Scale => {
                    let mut t = *n.local();
                    match prop {
                        TrackProp::Position => t.pos = v3,
                        TrackProp::Rotation => t.rot = rail_math::Quat::new(v.x, v.y, v.z, v.w).normalize(),
                        _ => t.scale = v3,
                    }
                    self.tree.set_local(id, t);
                }
                TrackProp::Visible => self.tree.set_visible(id, v.x > 0.5),
                TrackProp::Color | TrackProp::Intensity => {
                    let kind = match (n.kind, prop) {
                        (NodeKind::MeshInstance { mesh, shading, material, .. }, TrackProp::Color) => NodeKind::MeshInstance { mesh, tint: v3, shading, material },
                        (NodeKind::Sprite2D { texture, size, sheet, .. }, TrackProp::Color) => NodeKind::Sprite2D { texture, size, color: v3, sheet },
                        (NodeKind::AnimatedSprite2D { texture, size, sheet, frames, playback, .. }, TrackProp::Color) => NodeKind::AnimatedSprite2D { texture, size, color: v3, sheet, frames, playback },
                        (NodeKind::Light { intensity, range, shadow, .. }, TrackProp::Color) => NodeKind::Light { color: v3, intensity, range, shadow },
                        (NodeKind::Light { color, range, shadow, .. }, TrackProp::Intensity) => NodeKind::Light { color, intensity: v.x.max(0.0), range, shadow },
                        (k, _) => k,
                    };
                    if let Some(n) = self.tree.get_mut(id) {
                        n.kind = kind;
                    }
                }
            }
        }
        self.tree.update_transforms();
        self.revision += 1;
    }

    /// Show `clip` at `time` on the scene below `root` (the Animator's
    /// parent): node tracks move nodes, bone tracks (`Node:bone`, or a bare
    /// bone name of `root`'s model, as `.glb` clips have) pose skinned
    /// meshes, and BoneAttachment3D nodes on them follow. Nothing is
    /// changed for real; `end_preview` puts everything back.
    pub fn preview_clip(&mut self, root: NodeId, clip: &rail_render::Clip, time: f32) {
        let mut node_values = Vec::new();
        for s in &mut self.preview_skins {
            s.touched = false;
        }
        for t in &clip.tracks {
            let Some(v) = t.sample(time) else { continue };
            let (node_path, bone) = match t.target.rsplit_once(':') {
                Some((n, b)) => (n, Some(b)),
                None => (t.target.as_str(), None),
            };
            let found = self.tree.get_node(root, if node_path.is_empty() { "." } else { node_path });
            match (found, bone) {
                (Some(id), None) => node_values.push((id, t.prop, v)),
                (Some(id), Some(b)) => self.preview_bone(id, b, t.prop, v),
                (None, None) => self.preview_bone(root, &t.target, t.prop, v),
                (None, Some(_)) => {}
            }
        }
        self.preview_values(&node_values);
        self.pose_preview_skins();
    }

    /// One bone value on the skinned mesh `node` (made a posed copy).
    fn preview_bone(&mut self, node: NodeId, bone: &str, prop: rail_render::TrackProp, v: rail_math::Vec4) {
        let Some(NodeKind::MeshInstance { mesh, .. }) = self.kind_of(node) else { return };
        let si = match self.preview_skins.iter().position(|s| s.node == node) {
            Some(i) => i,
            None => {
                let Some(model) = self.lib.model_of(mesh).filter(|m| m.skeleton.is_some()) else { return };
                let mut rest = model.rest_mesh();
                if let Some(shared) = self.meshes.get(mesh) {
                    rest.surfaces.clone_from(&shared.surfaces);
                }
                let own = self.meshes.add(rest);
                self.preview_skins.push(PreviewSkin { node, source: mesh, own, model, pose: rail_render::Pose::default(), palette: Vec::new(), touched: false });
                self.preview_skins.len() - 1
            }
        };
        let s = &mut self.preview_skins[si];
        let Some(sk) = s.model.skeleton.as_ref() else { return };
        let Some(b) = sk.find(bone) else { return };
        if !s.touched {
            s.pose = sk.rest_pose();
            s.touched = true;
        }
        if let Some(l) = s.pose.local.get_mut(b) {
            use rail_render::TrackProp;
            match prop {
                TrackProp::Position => l.t = Vec3::new(v.x, v.y, v.z),
                TrackProp::Rotation => l.r = rail_math::Quat::new(v.x, v.y, v.z, v.w).normalize(),
                TrackProp::Scale => l.s = Vec3::new(v.x, v.y, v.z),
                _ => {}
            }
        }
    }

    /// The SkeletonIK3D children of preview skin `i` turn its bones toward
    /// their targets (after the clip's pose, as in the game).
    fn apply_preview_ik(&mut self, i: usize) {
        let node = self.preview_skins[i].node;
        let Some(mesh_global) = self.tree.global(node) else { return };
        let to_model = mesh_global.inverse();
        for c in self.children(node) {
            let Some(cn) = self.tree.get(c) else { continue };
            let NodeKind::BoneIK { ik } = cn.kind else { continue };
            if !cn.visible_in_tree() || ik.influence <= 0.0 {
                continue;
            }
            let Some(target) = self.tree.get_node(c, ik.target.as_str()).and_then(|t| self.tree.global(t)) else { continue };
            let t = to_model * target;
            let pole = (!ik.pole.as_str().is_empty()).then(|| self.tree.get_node(c, ik.pole.as_str()).and_then(|p| self.tree.global(p))).flatten().map(|p| (to_model * p).transform_point(Vec3::ZERO));
            let rot = ik.use_target_rotation.then(|| rail_render::anim::rotation_of(&t));
            let s = &mut self.preview_skins[i];
            let Some(sk) = s.model.skeleton.as_ref() else { continue };
            let Some(tip) = sk.find(ik.tip.as_str()) else { continue };
            sk.two_bone_ik(&mut s.pose, tip, t.transform_point(Vec3::ZERO), pole, rot, ik.influence);
        }
    }

    /// Show SkeletonIK3D nodes at work in the editor's views while no
    /// animation is previewed: the model in its rest pose with the IK
    /// applied (moving the target updates it). True when it was redone.
    pub fn preview_ik(&mut self) -> bool {
        if self.animator_preview.is_some() || self.revision == self.ik_preview_rev {
            return false;
        }
        let skinned: Vec<NodeId> = self
            .tree
            .iter()
            .filter(|(_, n)| matches!(n.kind, NodeKind::BoneIK { ik } if ik.influence > 0.0) && n.visible_in_tree())
            .filter_map(|(_, n)| n.parent())
            .collect();
        if skinned.is_empty() {
            self.ik_preview_rev = self.revision;
            return false;
        }
        for s in &mut self.preview_skins {
            s.touched = false;
        }
        for node in skinned {
            // Made like a clip preview's copy, from the rest pose.
            let Some(NodeKind::MeshInstance { mesh, .. }) = self.kind_of(node) else { continue };
            let si = match self.preview_skins.iter().position(|s| s.node == node) {
                Some(i) => i,
                None => {
                    let Some(model) = self.lib.model_of(mesh).filter(|m| m.skeleton.is_some()) else { continue };
                    let mut rest = model.rest_mesh();
                    if let Some(shared) = self.meshes.get(mesh) {
                        rest.surfaces.clone_from(&shared.surfaces);
                    }
                    let own = self.meshes.add(rest);
                    self.preview_skins.push(PreviewSkin { node, source: mesh, own, model, pose: rail_render::Pose::default(), palette: Vec::new(), touched: false });
                    self.preview_skins.len() - 1
                }
            };
            let s = &mut self.preview_skins[si];
            if let Some(sk) = s.model.skeleton.as_ref() {
                s.pose = sk.rest_pose();
                s.touched = true;
            }
        }
        self.pose_preview_skins();
        self.ik_preview_rev = self.revision;
        true
    }

    /// Skin the touched preview meshes, show them on their nodes, and put
    /// their BoneAttachment3D children on the bones.
    fn pose_preview_skins(&mut self) {
        for i in 0..self.preview_skins.len() {
            if !self.preview_skins[i].touched {
                continue;
            }
            let node = self.preview_skins[i].node;
            let Some(n) = self.tree.get(node) else { continue };
            let NodeKind::MeshInstance { mesh, tint, shading, material } = n.kind else { continue };
            // Showing something else now (the model was changed): start over.
            if mesh != self.preview_skins[i].source && mesh != self.preview_skins[i].own {
                continue;
            }
            if !self.preview.iter().any(|p| p.0 == node) {
                self.preview.push((node, *n.local(), n.visible, n.kind));
            }
            self.apply_preview_ik(i);
            let s = &mut self.preview_skins[i];
            if let Some(sk) = s.model.skeleton.as_ref() {
                sk.palette(&s.pose, &mut s.palette);
                if let Some(m) = self.meshes.get_mut(s.own) {
                    rail_render::anim::skin_mesh(&s.model.mesh, &s.palette, m);
                }
            }
            let own = s.own;
            if let Some(n) = self.tree.get_mut(node) {
                n.kind = NodeKind::MeshInstance { mesh: own, tint, shading, material };
            }
            for c in self.children(node) {
                let Some(NodeKind::BoneAttachment { bone }) = self.kind_of(c) else { continue };
                let s = &self.preview_skins[i];
                let Some(sk) = s.model.skeleton.as_ref() else { continue };
                let Some(b) = sk.find(bone.as_str()) else { continue };
                let t = Transform::from_mat4(&sk.global_of(&s.pose, b));
                if let Some(cn) = self.tree.get(c) {
                    if !self.preview.iter().any(|p| p.0 == c) {
                        self.preview.push((c, *cn.local(), cn.visible, cn.kind));
                    }
                }
                self.tree.set_local(c, t);
            }
        }
        self.tree.update_transforms();
        self.revision += 1;
    }

    /// Start playing an Animator's clip in the editor (see `step_animator_preview`).
    pub fn start_animator_preview(&mut self, animator: NodeId, clip: &str) -> Result<(), String> {
        if !self.clip_names_of(animator).iter().any(|c| c == clip) {
            return Err(format!("the Animator has no animation \"{clip}\""));
        }
        self.end_preview();
        self.animator_preview = Some(AnimatorPreview { animator, clip: clip.to_string(), time: 0.0 });
        self.step_animator_preview(0.0);
        Ok(())
    }

    /// Stop the Animator preview; the scene shows its real values again.
    pub fn stop_animator_preview(&mut self) {
        if self.animator_preview.take().is_some() {
            self.end_preview();
        }
    }

    /// The Animator clip playing in the editor, if any.
    pub fn animator_preview(&self) -> Option<&AnimatorPreview> {
        self.animator_preview.as_ref()
    }

    /// Advance the Animator preview by `dt` seconds (looping) and show it.
    /// False when none is playing (or it can't anymore: it stops).
    pub fn step_animator_preview(&mut self, dt: f32) -> bool {
        let Some(p) = self.animator_preview.clone() else { return false };
        let clip = match self.kind_of(p.animator) {
            Some(NodeKind::Animator { library, speed, .. }) => self.lib.clips(library).iter().find(|c| c.name == p.clip).cloned().map(|c| (c, speed)),
            _ => None,
        };
        let (Some((clip, speed)), Some(root)) = (clip, self.parent_of(p.animator)) else {
            self.stop_animator_preview();
            return false;
        };
        let len = clip.length.max(1e-3);
        let time = (p.time + dt * speed.max(0.0)) % len;
        if let Some(ap) = self.animator_preview.as_mut() {
            ap.time = time;
        }
        self.preview_clip(root, &clip, time);
        true
    }

    /// Make the card mesh (and the font atlas, for Label3D) the views draw
    /// Sprite3D and Label3D with. Cheap once they exist.
    pub fn prepare_cards(&mut self) {
        let has = |t: &SceneTree, labels: bool| t.iter().any(|(_, n)| if labels { matches!(n.kind, NodeKind::Label3D { .. }) } else { matches!(n.kind, NodeKind::Sprite3D { .. } | NodeKind::Label3D { .. } | NodeKind::Decal { .. }) });
        if self.cards.is_none() {
            if !has(&self.tree, false) {
                return;
            }
            self.cards = Some((self.meshes.add(rail_render::Mesh::card()), None));
        }
        if let Some((card, None)) = self.cards {
            if has(&self.tree, true) {
                let atlas = self.lib.add_texture(rail_ui::SdfFont::builtin().atlas_image());
                self.cards = Some((card, Some(atlas)));
            }
        }
    }

    /// Put PathFollow3D nodes where their Progress says, so the views show
    /// them on their path. True when one moved (the views should redraw).
    pub fn place_path_follows(&mut self) -> bool {
        if !self.tree.iter().any(|(_, n)| matches!(n.kind, NodeKind::PathFollow3D { .. })) {
            return false;
        }
        if rail_scene::update_path_follows(&mut self.tree) == 0 {
            return false;
        }
        self.tree.update_transforms();
        self.particle_tick += 1;
        true
    }

    /// Play the scene's Particles3D nodes in the editor's views. True when
    /// some are playing (the views should redraw).
    pub fn step_particle_preview(&mut self, dt: f32) -> bool {
        if !self.particle_preview {
            if !self.particles.is_empty() {
                self.particles.clear();
                self.particle_tick += 1;
                return true;
            }
            return false;
        }
        let any = self.tree.iter().any(|(_, n)| matches!(n.kind, NodeKind::Particles3D { .. } | NodeKind::Particles2D { .. }) && n.visible_in_tree());
        if !any {
            if !self.particles.is_empty() {
                self.particles.clear();
                self.particle_tick += 1;
                return true;
            }
            return false;
        }
        self.particles.preview_update(&self.tree, dt);
        self.particle_look = Some(self.lib.particle_look(&mut self.meshes));
        self.particle_tick += 1;
        true
    }

    /// A NavigationRegion3D as the game will bake it (the same static
    /// bodies and Mesh shapes): its map and the outline of the walkable
    /// floor. Kept until the scene changes.
    pub fn nav_preview(&mut self, region: NodeId) -> Option<(&rail_scene::NavMap, &[(rail_math::Vec3, rail_math::Vec3)])> {
        let fresh = self.nav_preview.as_ref().is_some_and(|p| p.0 == region && p.1 == self.revision);
        if !fresh {
            self.nav_preview = None;
            let meshes = rail_scene::collide::static_mesh_colliders(&self.tree, &self.meshes);
            let map = rail_scene::navigation::bake(&self.tree, region, &meshes)?;
            let outline = map.outline();
            self.nav_preview = Some((region, self.revision, map, outline));
        }
        self.nav_preview.as_ref().map(|p| (&p.2, p.3.as_slice()))
    }

    /// Start a Particles3D node's preview over (Inspector > Restart).
    pub fn restart_particles(&mut self, id: NodeId) {
        self.particles.request(id, rail_scene::ParticleRequest::Restart);
    }

    /// Put back the real values of nodes the preview moved.
    pub fn end_preview(&mut self) {
        if self.preview.is_empty() {
            return;
        }
        let real = std::mem::take(&mut self.preview);
        self.put_nodes(&real);
        self.revision += 1;
    }

    pub fn previewing(&self) -> bool {
        !self.preview.is_empty()
    }

    fn snapshot_now(&mut self) -> Snapshot {
        let (prefab, ids) = Prefab::from_subtree_with_ids(&mut self.tree, self.root);
        let data = self.data.iter().filter_map(|(n, v)| ids.iter().position(|i| i == n).map(|i| (i, v.clone()))).collect();
        let selected = self.selected.and_then(|s| ids.iter().position(|i| *i == s));
        let instances = self.instances.iter().filter_map(|(n, v)| ids.iter().position(|i| i == n).map(|i| (i, v.clone()))).collect();
        let mut owned: Vec<usize> = self.owned.iter().filter_map(|n| ids.iter().position(|i| i == n)).collect();
        owned.sort_unstable();
        let tiles = self.lib.all_tile_cells().to_vec();
        Snapshot { prefab, data, instances, owned, selected, tiles, label: String::new() }
    }

    fn restore(&mut self, s: &Snapshot) {
        // The old tree's nodes are gone; so is their preview.
        self.preview.clear();
        self.preview_skins.clear();
        self.animator_preview = None;
        let mut tree = SceneTree::new(CAPACITY);
        let top = tree.root();
        let doc = SceneDoc { name: self.name.clone(), prefab: s.prefab.clone(), ..Default::default() };
        let ids = doc.instantiate(&mut tree, top).unwrap_or_default();
        tree.update_transforms();
        self.tree = tree;
        self.root = ids.first().copied().unwrap_or(top);
        self.data = s.data.iter().filter_map(|(i, v)| ids.get(*i).map(|n| (*n, v.clone()))).collect();
        self.instances = s.instances.iter().filter_map(|(i, v)| ids.get(*i).map(|n| (*n, v.clone()))).collect();
        self.owned = s.owned.iter().filter_map(|i| ids.get(*i).copied()).collect();
        self.selected = s.selected.and_then(|i| ids.get(i).copied());
        self.lib.restore_tile_cells(&s.tiles);
        self.multi.clear();
        self.revision += 1;
    }

    // ------------------------------------------------------------ undo

    /// Start (or continue) a change. The first call with a new `key` records
    /// an undo step; repeated calls with the same key (one drag) join it.
    pub fn begin_change(&mut self, key: u64) {
        // Editing the scene ends an animation preview (edits apply to the real values).
        self.end_preview();
        if self.open_change != Some(key) {
            let mut s = self.snapshot();
            s.label = self.next_label.take().unwrap_or_else(|| "Edit".into());
            self.undo.push(s);
            if self.undo.len() > UNDO_LIMIT {
                self.undo.remove(0);
            }
            self.redo.clear();
            self.open_change = Some(key);
        }
        self.dirty = true;
        self.revision += 1;
    }

    /// The current change is finished (mouse released, field left).
    pub fn end_change(&mut self) {
        self.open_change = None;
    }

    /// A key no other change uses (for one-shot actions like Add or Delete).
    pub fn fresh_key(&mut self) -> u64 {
        self.next_key += 1;
        self.next_key
    }

    fn one_shot(&mut self) {
        let k = self.fresh_key();
        self.begin_change(k);
        self.end_change();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        self.open_change = None;
        let Some(s) = self.undo.pop() else { return false };
        let mut now = self.snapshot();
        now.label = s.label.clone();
        self.redo.push(now);
        self.restore(&s);
        self.dirty = true;
        true
    }

    pub fn redo(&mut self) -> bool {
        self.open_change = None;
        let Some(s) = self.redo.pop() else { return false };
        let mut now = self.snapshot();
        now.label = s.label.clone();
        self.undo.push(now);
        self.restore(&s);
        self.dirty = true;
        true
    }

    /// Name the next undo step ("Move Cube"); unnamed steps are "Edit".
    pub fn label_next(&mut self, label: impl Into<String>) {
        if self.open_change.is_none() {
            self.next_label = Some(label.into());
        }
    }

    /// Undo steps, oldest first, and redo steps, next first.
    pub fn history(&self) -> (Vec<&str>, Vec<&str>) {
        (self.undo.iter().map(|s| s.label.as_str()).collect(), self.redo.iter().rev().map(|s| s.label.as_str()).collect())
    }

    /// Undo or redo until exactly `done` steps of the history are applied.
    pub fn jump_to_history(&mut self, done: usize) {
        while self.undo.len() > done {
            if !self.undo() {
                break;
            }
        }
        while self.undo.len() < done {
            if !self.redo() {
                break;
            }
        }
    }

    // ------------------------------------------------------------ selection

    /// All selected nodes: the main one first, then the Ctrl+clicked ones.
    pub fn selection(&self) -> Vec<NodeId> {
        let mut v: Vec<NodeId> = self.selected.into_iter().collect();
        for n in &self.multi {
            if !v.contains(n) && self.contains(*n) {
                v.push(*n);
            }
        }
        v
    }

    /// Select only `id` (or nothing).
    pub fn select_only(&mut self, id: Option<NodeId>) {
        self.selected = id;
        self.multi.clear();
    }

    /// Ctrl+click: add `id` to the selection, or take it out.
    pub fn toggle_select(&mut self, id: NodeId) {
        if self.selected == Some(id) {
            self.selected = self.multi.pop();
        } else if let Some(i) = self.multi.iter().position(|n| *n == id) {
            self.multi.remove(i);
        } else {
            if let Some(cur) = self.selected {
                self.multi.push(cur);
            }
            self.selected = Some(id);
        }
    }

    /// Box selection: select `ids` (the first becomes the main one), or add
    /// them to the selection with `add` (Shift / Ctrl).
    pub fn select_set(&mut self, ids: &[NodeId], add: bool) {
        if !add {
            self.selected = None;
            self.multi.clear();
        }
        for &id in ids {
            if self.is_selected(id) || id == self.root || !self.contains(id) {
                continue;
            }
            match self.selected {
                None => self.selected = Some(id),
                Some(_) => self.multi.push(id),
            }
        }
    }

    pub fn is_selected(&self, id: NodeId) -> bool {
        self.selected == Some(id) || self.multi.contains(&id)
    }

    // ------------------------------------------------------------ reading

    pub fn contains(&self, id: NodeId) -> bool {
        self.tree.contains(id)
    }

    pub fn name_of(&self, id: NodeId) -> &str {
        self.tree.get(id).map(|n| n.name.as_str()).unwrap_or("")
    }

    /// What the node really is: an animation or IK preview may show it
    /// with another mesh for now, but edits start from the real kind.
    pub fn kind_of(&self, id: NodeId) -> Option<NodeKind> {
        if let Some(p) = self.preview.iter().find(|p| p.0 == id) {
            return self.tree.get(id).map(|_| p.3);
        }
        self.tree.get(id).map(|n| n.kind)
    }

    pub fn children(&self, id: NodeId) -> Vec<NodeId> {
        self.tree.children(id).collect()
    }

    pub fn parent_of(&self, id: NodeId) -> Option<NodeId> {
        if id == self.root {
            return None;
        }
        self.tree.get(id).and_then(|n| n.parent())
    }

    /// `id` and everything below it, parents first.
    pub fn subtree(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = vec![id];
        let mut i = 0;
        while i < out.len() {
            out.extend(self.tree.children(out[i]));
            i += 1;
        }
        out
    }

    /// Is `a` an ancestor of `b`?
    pub fn is_ancestor(&self, a: NodeId, b: NodeId) -> bool {
        let mut cur = self.tree.get(b).and_then(|n| n.parent());
        while let Some(c) = cur {
            if c == a {
                return true;
            }
            cur = self.tree.get(c).and_then(|n| n.parent());
        }
        false
    }

    /// Godot type name of a node ("MeshInstance3D", "Camera3D", ...).
    pub fn type_name(&mut self, id: NodeId) -> String {
        let Some(kind) = self.kind_of(id) else { return String::new() };
        let custom = match kind {
            NodeKind::Custom(c) => self.lib.bind(&mut self.meshes).custom_name(c),
            _ => None,
        };
        nodes::type_name(&kind, custom.as_deref())
    }

    pub fn data(&self, id: NodeId) -> Option<&Value> {
        self.data.iter().find(|(n, _)| *n == id).map(|(_, v)| v)
    }

    /// Script file attached to a node (`Script(file: "...")` in its data).
    pub fn script_of(&self, id: NodeId) -> Option<String> {
        let d = self.data(id)?;
        if d.name() != Some("Script") {
            return None;
        }
        d.get("file").and_then(|f| f.as_str()).map(|s| s.to_string()).or_else(|| d.get("plugin").and_then(|f| f.as_str()).map(|s| format!("plugin: {s}")))
    }

    /// Built-in mesh shown by a MeshInstance3D, if it is one of ours.
    pub fn primitive_of(&self, id: NodeId) -> Option<Primitive> {
        match self.kind_of(id)? {
            NodeKind::MeshInstance { mesh, .. } => Primitive::from_resource_name(self.lib.name_of(mesh)?),
            _ => None,
        }
    }

    /// Name of the mesh resource a MeshInstance3D shows.
    pub fn mesh_name(&self, id: NodeId) -> Option<String> {
        match self.kind_of(id)? {
            NodeKind::MeshInstance { mesh, .. } => self.lib.name_of(mesh).map(|s| s.to_string()),
            _ => None,
        }
    }

    /// Model file (project-relative `.glb`/`.gltf`/`.obj`) a MeshInstance3D
    /// shows; None for built-in meshes and other nodes.
    pub fn mesh_file_of(&self, id: NodeId) -> Option<String> {
        let NodeKind::MeshInstance { mesh, .. } = self.kind_of(id)? else { return None };
        let desc = self.lib.desc(self.lib.name_of(mesh)?)?;
        matches!(desc.name(), Some("Gltf" | "Obj")).then(|| desc.items().first()?.as_str().map(str::to_string)).flatten()
    }

    /// Load the model file `rel` (once per scene: the same file shares one
    /// mesh resource, named after the path).
    fn model_handle(&mut self, rel: &str) -> Result<MeshHandle, String> {
        let rel = rel.trim().replace('\\', "/");
        let mut desc = model_resource(&rel).ok_or_else(|| format!("{rel}: not a model file (.glb, .gltf or .obj)"))?;
        if rel.split('/').any(|p| p == "..") || Path::new(&rel).is_absolute() {
            return Err(format!("{rel}: the model must be inside the project folder"));
        }
        if !self.base.join(&rel).is_file() {
            return Err(format!("{rel}: file not found"));
        }
        // Materials imported for it (see `import_model_files`): one per part.
        if let Some(list) = crate::model_import::existing_materials_any(&self.base, &rel) {
            let kind = if rel.to_ascii_lowercase().ends_with(".obj") { "Obj" } else { "Gltf" };
            desc = Value::Tuple(Some(kind.into()), vec![Value::str(&rel), Value::List(list.iter().map(|p| Value::str(p)).collect())]);
        }
        self.lib.bind(&mut self.meshes).mesh(&rel, Some(&desc))
    }

    /// The material file of each surface of a MeshInstance3D's model (""
    /// for a surface without one); empty when the mesh is one surface.
    pub fn surface_materials(&self, id: NodeId) -> Vec<String> {
        let Some(NodeKind::MeshInstance { mesh, .. }) = self.kind_of(id) else { return Vec::new() };
        let Some(m) = self.meshes.get(mesh) else { return Vec::new() };
        m.surfaces.iter().map(|s| s.material.and_then(|h| self.lib.material_path(h)).unwrap_or("").to_string()).collect()
    }

    /// Make the model's textures and materials again from the file
    /// (overwriting edits to them) and show them on every node using it.
    pub fn reimport_model_files(&mut self, rel: &str, decode: crate::model_import::Decoder) -> Result<crate::model_import::ModelImport, String> {
        let r = crate::model_import::import_with(&self.base, rel, decode, true)?;
        for f in &r.written {
            let path = self.base.join(f).to_string_lossy().into_owned();
            self.lib.reload_file(&mut self.meshes, &path)?;
        }
        // Loaded already: rebuild with the (maybe new) material list.
        if self.lib.find(&rel.replace('\\', "/")).is_some() {
            self.model_handle(rel)?;
        }
        self.revision += 1;
        Ok(r)
    }

    /// Make PNG textures and `.rmat` materials for the glTF model at `rel`
    /// (in `models/<name>/` next to it; existing files are kept). Models
    /// added afterwards draw each part with its material.
    pub fn import_model_files(&mut self, rel: &str, decode: crate::model_import::Decoder) -> Result<crate::model_import::ModelImport, String> {
        crate::model_import::import(&self.base, rel, decode)
    }

    /// True if a MeshInstance3D's model file is not there (it shows a
    /// placeholder cube, or the model as it was last loaded).
    pub fn mesh_file_missing(&self, id: NodeId) -> bool {
        self.mesh_file_of(id).is_some_and(|rel| !self.base.join(rel).is_file())
    }

    /// Check the scene's model, animation, texture and material files about
    /// twice a second (`dt`: seconds since the last call) and load the ones
    /// that changed on disk. Returns messages for the Output panel (empty
    /// when nothing happened; no allocation then).
    /// Build again the meshes that come from a model file (or its
    /// `.import` / `.bonemap`), now. Returns messages for the log.
    pub fn reload_model_file(&mut self, path: &str) -> Vec<String> {
        self.end_preview();
        let mut out = Vec::new();
        for p in [path.to_string(), rail_assets::model_import::sidecar_path(path)] {
            match self.lib.reload_file(&mut self.meshes, &p) {
                Ok(0) => {}
                Ok(_) => self.revision += 1,
                Err(e) => out.push(format!("ERROR: {e}")),
            }
        }
        out
    }

    pub fn poll_files(&mut self, dt: f64) -> Vec<String> {
        let mut out = Vec::new();
        self.watch_timer += dt;
        if self.watch_timer < 0.5 {
            return out;
        }
        self.watch_timer = 0.0;
        for f in self.lib.files() {
            self.watch.watch(f);
        }
        let scenes: Vec<String> = self.instance_files().iter().map(|f| self.base.join(f).to_string_lossy().into_owned()).collect();
        for f in &scenes {
            self.watch.watch(f);
        }
        let ids = self.watch.check_now().to_vec();
        let changed: Vec<String> = ids.into_iter().map(|i| self.watch.path(rail_assets::WatchId(i)).to_string()).collect();
        // An instanced scene file changed: show what it holds now.
        let changed_scenes: Vec<String> = changed.iter().filter(|p| scenes.contains(p)).map(|p| rel_path(&self.base, Path::new(p))).collect();
        if !changed_scenes.is_empty() {
            match self.reload_instances() {
                Ok(()) => out.push(format!("Reloaded the instances of {}.", changed_scenes.join(", "))),
                Err(e) => out.push(format!("Could not reload the instances of {}: {e}", changed_scenes.join(", "))),
            }
        }
        for path in changed.into_iter().filter(|p| !scenes.contains(p)) {
            let rel = Path::new(&path).strip_prefix(&self.base).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_else(|_| path.clone());
            match self.lib.reload_file(&mut self.meshes, &path) {
                Ok(0) => {}
                Ok(_) if Path::new(&path).is_file() => out.push(format!("Reloaded {rel}.")),
                Ok(_) => {}
                Err(e) => out.push(format!("Could not reload {rel}: {e}")),
            }
            self.revision += 1;
        }
        for m in self.lib.missing() {
            if !self.reported_missing.contains(m) {
                out.push(format!("WARNING: {m} is missing: its meshes show a magenta placeholder cube. Put the file back or pick another model in the Inspector."));
                self.reported_missing.push(m.clone());
            }
        }
        let missing = self.lib.missing();
        self.reported_missing.retain(|m| missing.contains(m));
        for (path, e) in &self.lib.missing_scenes {
            if !self.reported_scenes.contains(path) {
                out.push(format!("WARNING: the instanced scene {path} could not be loaded ({e}): it shows as an empty node. Fix or restore the file, or delete the node."));
                self.reported_scenes.push(path.clone());
            }
        }
        let gone = &self.lib.missing_scenes;
        self.reported_scenes.retain(|p| gone.iter().any(|(g, _)| g == p));
        out
    }

    /// Show the model file `rel` on a MeshInstance3D (loads it).
    pub fn set_mesh_file(&mut self, id: NodeId, rel: &str, key: u64) -> Result<(), String> {
        if self.frozen(id) || self.instance_of(id).is_some() {
            return Err(FROZEN.into());
        }
        let Some(NodeKind::MeshInstance { tint, shading, material, .. }) = self.kind_of(id) else { return Err("not a MeshInstance3D".into()) };
        let mesh = self.model_handle(rel)?;
        self.set_kind(id, NodeKind::MeshInstance { mesh, tint, shading, material }, key);
        Ok(())
    }

    /// An Animator for the clips of a skinned model file (None: the model
    /// has no skeleton or no clips). Autoplays a clip named like "idle".
    fn model_animator(&mut self, mesh: MeshHandle, rel: &str) -> Result<Option<NodeKind>, String> {
        if self.lib.model_of(mesh).is_none() {
            return Ok(None);
        }
        let library = self.lib.anim_library(&[rel.to_string()])?;
        let clips = self.lib.clips(library);
        if clips.is_empty() {
            return Ok(None);
        }
        let idle = clips.iter().find(|c| c.name.to_ascii_lowercase().contains("idle")).map(|c| c.name.clone()).unwrap_or_default();
        Ok(Some(NodeKind::Animator { library, autoplay: Name::new(&idle), speed: 1.0, root_motion: Default::default() }))
    }

    /// The skeleton of the skinned model a BoneAttachment3D's parent shows
    /// (None: the parent is not a MeshInstance3D with a skinned model).
    fn attachment_skeleton(&self, id: NodeId) -> Option<std::sync::Arc<rail_assets::gltf::Model>> {
        let parent = self.parent_of(id)?;
        let NodeKind::MeshInstance { mesh, .. } = self.kind_of(parent)? else { return None };
        self.lib.model_of(mesh).filter(|m| m.skeleton.is_some())
    }

    /// Bone names a BoneAttachment3D can follow (its parent's model's).
    pub fn bones_for_attachment(&self, id: NodeId) -> Vec<String> {
        self.attachment_skeleton(id).and_then(|m| m.skeleton.as_ref().map(|s| s.bones.iter().map(|b| b.name.clone()).collect())).unwrap_or_default()
    }

    /// Make a BoneAttachment3D follow `bone`, placing it where the bone is
    /// in the model's rest pose (the game moves it with the animation).
    pub fn set_attachment_bone(&mut self, id: NodeId, bone: &str, key: u64) -> Result<(), String> {
        if self.frozen(id) || self.instance_of(id).is_some() {
            return Err(FROZEN.into());
        }
        if !matches!(self.kind_of(id), Some(NodeKind::BoneAttachment { .. })) {
            return Err("not a BoneAttachment3D".into());
        }
        let model = self.attachment_skeleton(id).ok_or("put the BoneAttachment3D under a MeshInstance3D that shows an animated (skinned) model")?;
        let sk = model.skeleton.as_ref().ok_or("the model has no skeleton")?;
        let b = sk.find(bone).ok_or_else(|| format!("the model has no bone \"{bone}\""))?;
        let t = Transform::from_mat4(&sk.global_of(&rail_render::Pose::default(), b));
        self.set_kind(id, NodeKind::BoneAttachment { bone: Name::new(bone) }, key);
        self.set_local(id, t, key);
        Ok(())
    }

    /// What a MeshInstance3D shows, for the Inspector (None: not a mesh node).
    pub fn mesh_info(&self, id: NodeId) -> Option<MeshInfo> {
        let NodeKind::MeshInstance { mesh, .. } = self.kind_of(id)? else { return None };
        let m = self.meshes.get(mesh)?;
        let model = self.lib.model_of(mesh);
        Some(MeshInfo {
            triangles: m.indices.len() / 3,
            vertices: m.vertices.len(),
            bones: model.as_ref().and_then(|md| md.skeleton.as_ref()).map_or(0, |s| s.bones.len()),
            clips: model.as_ref().map(|md| md.clips.iter().map(|c| c.name.clone()).collect()).unwrap_or_default(),
            animator: self.children(id).into_iter().find(|c| matches!(self.kind_of(*c), Some(NodeKind::Animator { .. }))),
        })
    }

    /// Give a MeshInstance3D showing an animated model file an Animator for
    /// its clips (as dropping the file in does). Err if it has none to play
    /// or already has an Animator.
    pub fn add_model_animator(&mut self, id: NodeId) -> Result<NodeId, String> {
        if self.frozen(id) {
            return Err(FROZEN.into());
        }
        let info = self.mesh_info(id).ok_or("not a MeshInstance3D")?;
        if info.animator.is_some() {
            return Err("it already has an Animator".into());
        }
        let rel = self.mesh_file_of(id).ok_or("it shows no model file")?;
        let Some(NodeKind::MeshInstance { mesh, .. }) = self.kind_of(id) else { return Err("not a MeshInstance3D".into()) };
        let kind = self.model_animator(mesh, &rel)?.ok_or_else(|| format!("{rel} has no skeleton animations"))?;
        if self.tree.len() >= self.tree.capacity() {
            return Err("the scene is full".into());
        }
        self.label_next("Add Animator");
        self.one_shot();
        let a = self.tree.add(id, "Animator", kind, Transform::IDENTITY).ok_or("could not add the Animator")?;
        self.tree.update_transforms();
        Ok(a)
    }

    /// A world-space point in `parent`'s space (for placing a new child).
    pub fn to_local(&self, parent: NodeId, world: Vec3) -> Vec3 {
        self.global(parent).inverse().transform_point(world)
    }

    /// Add the model file `rel` under `parent` at `pos` (parent space): a
    /// MeshInstance3D named after the file, selected. A skinned glTF with
    /// animations also gets an Animator under it that plays the file's own
    /// clips (autoplaying one named like "idle", if there is one). One undo
    /// step; nothing changes if the file can't be loaded.
    pub fn add_model(&mut self, parent: NodeId, rel: &str, pos: Vec3) -> Result<NodeId, String> {
        if self.frozen(parent) {
            return Err(FROZEN.into());
        }
        let parent = if self.contains(parent) { parent } else { self.root };
        let rel = rel.trim().replace('\\', "/");
        let mesh = self.model_handle(&rel)?;
        let animator = self.model_animator(mesh, &rel)?;
        if self.tree.len() + 2 > self.tree.capacity() {
            return Err("the scene is full".into());
        }
        let stem = Path::new(&rel).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let name = self.unique_child_name(parent, &stem, None);
        self.label_next("Add model");
        self.one_shot();
        let kind = NodeKind::MeshInstance { mesh, tint: Vec3::ONE, shading: rail_render::Shading::Vertex, material: None };
        let id = self.tree.add(parent, &name, kind, Transform::from_pos(pos)).ok_or("could not add the model")?;
        if let Some(kind) = animator {
            self.tree.add(id, "Animator", kind, Transform::IDENTITY).ok_or("could not add the Animator")?;
        }
        self.tree.update_transforms();
        self.selected = Some(id);
        self.multi.clear();
        Ok(id)
    }

    /// Material file (project-relative) of a MeshInstance3D.
    pub fn material_of(&self, id: NodeId) -> Option<String> {
        match self.kind_of(id)? {
            NodeKind::MeshInstance { material: Some(m), .. } => self.lib.material_path(m).map(str::to_string),
            _ => None,
        }
    }

    /// Give a MeshInstance3D a material file (or none). Loads the file.
    pub fn set_material(&mut self, id: NodeId, path: Option<&str>, key: u64) -> Result<(), String> {
        if self.instance_of(id).is_some() {
            return Err(FROZEN.into());
        }
        let Some(NodeKind::MeshInstance { mesh, tint, shading, material: old }) = self.kind_of(id) else { return Err("not a MeshInstance3D".into()) };
        let path = path.map(|p| p.trim().replace('\\', "/")).filter(|p| !p.is_empty());
        let material = match path.as_deref() {
            Some(p) => Some(self.lib.material(p)?),
            None => None,
        };
        if material != old {
            self.set_kind(id, NodeKind::MeshInstance { mesh, tint, shading, material }, key);
        }
        Ok(())
    }

    /// Write a new default material `materials/<name>.rmat` (a free name)
    /// and return its project-relative path.
    pub fn create_material(&mut self, name: &str) -> Result<String, String> {
        let stem: String = name.trim().chars().map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
        let stem = if stem.is_empty() { "material".to_string() } else { stem };
        let dir = self.base.join("materials");
        std::fs::create_dir_all(&dir).map_err(|e| format!("materials: {e}"))?;
        let file = (1..)
            .map(|i| if i == 1 { format!("{stem}.rmat") } else { format!("{stem}_{i}.rmat") })
            .find(|f| !dir.join(f).exists())
            .expect("unbounded");
        let text = rail_scene::material_to_ron(&rail_render::Material::default(), &rail_scene::MaterialTextures::default());
        std::fs::write(dir.join(&file), text).map_err(|e| format!("materials/{file}: {e}"))?;
        Ok(format!("materials/{file}"))
    }

    /// Animation files of an Animator.
    pub fn anim_paths_of(&self, id: NodeId) -> Vec<String> {
        match self.kind_of(id) {
            Some(NodeKind::Animator { library, .. }) => self.lib.anim_paths(library).to_vec(),
            _ => Vec::new(),
        }
    }

    /// Names of the animations an Animator can play.
    pub fn clip_names_of(&self, id: NodeId) -> Vec<String> {
        match self.kind_of(id) {
            Some(NodeKind::Animator { library, .. }) => self.lib.clips(library).iter().map(|c| c.name.clone()).collect(),
            _ => Vec::new(),
        }
    }

    /// Set an Animator's animation files (loads them).
    pub fn set_anim_paths(&mut self, id: NodeId, paths: Vec<String>, key: u64) -> Result<(), String> {
        if self.frozen(id) || self.instance_of(id).is_some() {
            return Err(FROZEN.into());
        }
        let Some(NodeKind::Animator { autoplay, speed, root_motion, .. }) = self.kind_of(id) else { return Err("not an Animator".into()) };
        let mut clean: Vec<String> = Vec::new();
        for p in paths {
            let p = p.trim().replace('\\', "/");
            if !p.is_empty() && !clean.contains(&p) {
                clean.push(p);
            }
        }
        let library = self.lib.anim_library(&clean)?;
        self.set_kind(id, NodeKind::Animator { library, autoplay, speed, root_motion }, key);
        Ok(())
    }

    /// A node's text (Label, Button).
    pub fn text_of(&self, id: NodeId) -> String {
        self.tree.text(id).to_string()
    }

    /// Change a node's text (one undo step per `key`).
    pub fn set_text(&mut self, id: NodeId, text: &str, key: u64) {
        if !self.contains(id) || self.tree.text(id) == text {
            return;
        }
        self.begin_change(key);
        self.tree.set_text(id, text);
    }

    /// Tree file of an AnimationTree.
    pub fn graph_path_of(&self, id: NodeId) -> Option<String> {
        match self.kind_of(id) {
            Some(NodeKind::AnimationTree { graph, .. }) => self.lib.graph_path(graph).map(str::to_string),
            _ => None,
        }
    }

    /// States and parameters of an AnimationTree's tree, and a problem
    /// with it (e.g. an animation its files do not have).
    pub fn graph_info(&self, id: NodeId) -> (Vec<String>, Vec<String>, Option<String>) {
        let Some(NodeKind::AnimationTree { graph, .. }) = self.kind_of(id) else { return Default::default() };
        let Some((g, lib)) = self.lib.graph(graph) else { return Default::default() };
        let states = match &g.root {
            rail_render::BlendNode::StateMachine(sm) => sm.states.iter().map(|s| s.0.clone()).collect(),
            _ => Vec::new(),
        };
        let mut params = Vec::new();
        g.root.params(&mut params);
        let problem = rail_render::GraphState::new(&g, self.lib.clips(lib)).err();
        (states, params, problem)
    }

    /// Give an AnimationTree a tree file (or none). Loads the file.
    pub fn set_graph(&mut self, id: NodeId, path: Option<&str>, key: u64) -> Result<(), String> {
        if self.frozen(id) || self.instance_of(id).is_some() {
            return Err(FROZEN.into());
        }
        let Some(NodeKind::AnimationTree { active, root_motion, .. }) = self.kind_of(id) else { return Err("not an AnimationTree".into()) };
        let path = path.map(|p| p.trim().replace('\\', "/")).unwrap_or_default();
        let graph = self.lib.anim_graph(&path)?;
        self.set_kind(id, NodeKind::AnimationTree { graph, active, root_motion }, key);
        Ok(())
    }

    /// Write a new animation tree `animations/<name>.rtree` (a free name)
    /// and return its project-relative path.
    pub fn create_anim_tree(&mut self, name: &str) -> Result<String, String> {
        self.new_anim_file(name, "rtree", &rail_scene::animation::empty_graph_ron())
    }

    fn new_anim_file(&mut self, name: &str, ext: &str, text: &str) -> Result<String, String> {
        let stem: String = name.trim().chars().map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
        let stem = if stem.is_empty() { "animation".to_string() } else { stem };
        let dir = self.base.join("animations");
        std::fs::create_dir_all(&dir).map_err(|e| format!("animations: {e}"))?;
        let file = (1..)
            .map(|i| if i == 1 { format!("{stem}.{ext}") } else { format!("{stem}_{i}.{ext}") })
            .find(|f| !dir.join(f).exists())
            .expect("unbounded");
        std::fs::write(dir.join(&file), text).map_err(|e| format!("animations/{file}: {e}"))?;
        Ok(format!("animations/{file}"))
    }

    /// Write a new empty animation `animations/<name>.ranim` (a free name)
    /// and return its project-relative path.
    pub fn create_animation(&mut self, name: &str) -> Result<String, String> {
        self.new_anim_file(name, "ranim", &rail_scene::animation::empty_clip_ron(1.0))
    }

    pub fn local(&self, id: NodeId) -> Transform {
        self.tree.local(id).unwrap_or_default()
    }

    pub fn global(&self, id: NodeId) -> Mat4 {
        self.tree.global(id).unwrap_or(Mat4::IDENTITY)
    }

    /// Number of nodes in the scene.
    pub fn node_count(&self) -> usize {
        self.subtree(self.root).len()
    }

    // ------------------------------------------------------------ editing

    /// `base`, or `base2`, `base3`, ... so siblings never share a name.
    pub fn unique_child_name(&self, parent: NodeId, base: &str, except: Option<NodeId>) -> String {
        let taken = |n: &str| self.tree.children(parent).any(|c| Some(c) != except && self.name_of(c) == n);
        let base: String = Name::new(base.trim()).as_str().to_string();
        let base = if base.is_empty() { "Node".to_string() } else { base };
        if !taken(&base) {
            return base;
        }
        let stem = base.trim_end_matches(|c: char| c.is_ascii_digit());
        let stem = if stem.is_empty() { base.as_str() } else { stem };
        (2..).map(|i| format!("{stem}{i}")).find(|n| !taken(n)).expect("unbounded")
    }

    fn mesh_handle(&mut self, p: Primitive) -> Result<MeshHandle, String> {
        let desc = p.desc();
        self.lib.bind(&mut self.meshes).mesh(p.resource_name(), Some(&desc))
    }

    fn has_current_camera(&self) -> bool {
        self.subtree(self.root).into_iter().any(|n| matches!(self.kind_of(n), Some(NodeKind::Camera { current: true, .. })))
    }

    /// Add a new node under `parent` and select it.
    pub fn add_node(&mut self, parent: NodeId, what: NewNode) -> Result<NodeId, String> {
        if self.frozen(parent) {
            return Err(FROZEN.into());
        }
        let parent = if self.contains(parent) { parent } else { self.root };
        let mut kind = nodes::initial_kind(what);
        if let (NodeKind::MeshInstance { mesh, .. }, NewNode::MeshInstance3D(p)) = (&mut kind, what) {
            *mesh = self.mesh_handle(p)?;
        }
        if let NodeKind::Camera { current, .. } = &mut kind {
            *current = !self.has_current_camera();
        }
        // Friendly starting places: a camera that sees the origin, a light
        // that shines down at an angle. Everything else starts at the parent.
        let local = match what {
            NewNode::Camera3D => Transform::new(Vec3::new(0.0, 1.5, 5.0), crate::euler::from_euler(Vec3::new(-0.25, 0.0, 0.0)), Vec3::ONE),
            NewNode::DirectionalLight3D => Transform::new(Vec3::new(0.0, 4.0, 0.0), crate::euler::from_euler(crate::euler::to_radians(Vec3::new(-50.0, 30.0, 0.0))), Vec3::ONE),
            NewNode::OmniLight3D => Transform::from_pos(Vec3::new(0.0, 2.0, 0.0)),
            // Shines down at the origin.
            NewNode::SpotLight3D => Transform::new(Vec3::new(0.0, 4.0, 0.0), crate::euler::from_euler(Vec3::new(-std::f32::consts::FRAC_PI_2, 0.0, 0.0)), Vec3::ONE),
            // A sprite added to the top of a 2D scene starts in the middle of
            // the 1280×720 game area, where it shows in the game window.
            NewNode::Sprite2D | NewNode::AnimatedSprite2D | NewNode::Camera2D | NewNode::Particles2D | NewNode::StaticBody2D | NewNode::RigidBody2D | NewNode::KinematicBody2D | NewNode::Area2D if parent == self.root => Transform::from_pos(Vec3::new(640.0, 360.0, 0.0)),
            _ => Transform::IDENTITY,
        };
        let name = self.unique_child_name(parent, nodes::default_name(what), None);
        if self.tree.len() >= self.tree.capacity() {
            return Err("the scene is full".into());
        }
        self.one_shot();
        let id = self.tree.add(parent, &name, kind, local).ok_or("could not add the node")?;
        // Text controls start with their type name as text.
        if let NewNode::Control(t @ ("Label" | "Button" | "CheckBox")) = what {
            self.tree.set_text(id, t);
        }
        if let NewNode::Path3D = what {
            self.tree.set_text(id, "0 0 0\n0 0 -4\n4 0 -8");
        }
        if let NewNode::Label3D = what {
            self.tree.set_text(id, "Label3D");
        }
        if let NewNode::Control("OptionButton") = what {
            self.tree.set_text(id, "Low\nMedium\nHigh");
        }
        // A body needs a shape to collide: give it one (Godot warns instead).
        if what.is_body() {
            let shape = what.shape_for_body();
            let shape_name = nodes::default_name(shape);
            self.tree.add(id, shape_name, nodes::initial_kind(shape), Transform::IDENTITY).ok_or("could not add the collision shape")?;
        }
        self.tree.update_transforms();
        self.selected = Some(id);
        Ok(id)
    }

    /// Delete a node and everything under it. The scene root stays.
    pub fn delete(&mut self, id: NodeId) -> bool {
        if self.frozen(id) {
            return false;
        }
        if id == self.root || !self.contains(id) {
            return false;
        }
        self.one_shot();
        let gone = self.subtree(id);
        self.tree.remove(id);
        self.data.retain(|(n, _)| !gone.contains(n));
        self.instances.retain(|(n, _)| !gone.contains(n));
        self.owned.retain(|n| !gone.contains(n));
        if self.selected.is_some_and(|s| gone.contains(&s)) {
            self.selected = None;
        }
        self.multi.retain(|n| !gone.contains(n));
        self.tree.update_transforms();
        true
    }

    /// Copy a node (with its children and data) next to it; selects the copy.
    pub fn duplicate(&mut self, id: NodeId) -> Option<NodeId> {
        if self.frozen(id) {
            return None;
        }
        if id == self.root || !self.contains(id) {
            return None;
        }
        let parent = self.parent_of(id)?;
        let (prefab, ids) = Prefab::from_subtree_with_ids(&mut self.tree, id);
        if self.tree.capacity() - self.tree.len() < prefab.len() {
            return None;
        }
        self.one_shot();
        let doc = SceneDoc { name: String::new(), prefab, ..Default::default() };
        let new_ids = doc.instantiate(&mut self.tree, parent)?;
        let copy = *new_ids.first()?;
        let name = self.unique_child_name(parent, self.name_of(id).to_string().as_str(), Some(copy));
        if let Some(n) = self.tree.get_mut(copy) {
            n.name = Name::new(&name);
        }
        for (old, new) in ids.iter().zip(new_ids.iter()) {
            if let Some(v) = self.data(*old).cloned() {
                self.data.push((*new, v));
            }
            if let Some(v) = self.instance_of(*old).cloned() {
                self.instances.push((*new, v));
            }
            if self.owned.contains(old) {
                self.owned.push(*new);
            }
        }
        self.tree.update_transforms();
        self.selected = Some(copy);
        Some(copy)
    }

    /// Rename (made unique among siblings). Returns the name actually used.
    pub fn rename(&mut self, id: NodeId, new_name: &str) -> Option<String> {
        if self.frozen(id) {
            return None;
        }
        if !self.contains(id) || new_name.trim().is_empty() {
            return None;
        }
        let name = match self.parent_of(id) {
            Some(p) => self.unique_child_name(p, new_name, Some(id)),
            None => Name::new(new_name.trim()).as_str().to_string(),
        };
        if name == self.name_of(id) {
            return Some(name);
        }
        self.one_shot();
        if let Some(n) = self.tree.get_mut(id) {
            n.name = Name::new(&name);
        }
        if id == self.root {
            self.name = name.clone();
        }
        Some(name)
    }

    pub fn can_reparent(&self, id: NodeId, parent: NodeId) -> bool {
        !self.frozen(id) && !self.frozen(parent) && id != self.root && id != parent && self.contains(id) && self.contains(parent) && !self.is_ancestor(id, parent) && self.parent_of(id) != Some(parent) && (parent == self.root || self.is_ancestor(self.root, parent))
    }

    /// Move `id` under `parent`, keeping where it is in the world.
    pub fn reparent(&mut self, id: NodeId, parent: NodeId) -> bool {
        if !self.can_reparent(id, parent) {
            return false;
        }
        let world = self.global(id);
        let pinv = self.global(parent).inverse();
        self.one_shot();
        if !self.tree.reparent(id, parent) {
            self.undo.pop();
            return false;
        }
        let m = pinv * world;
        let ax = |i: usize| {
            let mut v = Vec3::ZERO;
            v.set(i, 1.0);
            m.transform_vector(v)
        };
        let scale = Vec3::new(ax(0).length(), ax(1).length(), ax(2).length());
        let t = Transform {
            pos: m.transform_point(Vec3::ZERO),
            rot: quat_from_axes(ax(0) * (1.0 / scale.x.max(1e-6)), ax(1) * (1.0 / scale.y.max(1e-6)), ax(2) * (1.0 / scale.z.max(1e-6))),
            scale,
        };
        let name = self.unique_child_name(parent, self.name_of(id).to_string().as_str(), Some(id));
        if let Some(n) = self.tree.get_mut(id) {
            n.name = Name::new(&name);
        }
        self.tree.set_local(id, t);
        self.tree.update_transforms();
        true
    }

    /// Set a node's position / rotation / scale. `key` groups one drag.
    pub fn set_local(&mut self, id: NodeId, t: Transform, key: u64) {
        if !self.contains(id) || self.tree.local(id) == Some(t) {
            return;
        }
        self.begin_change(key);
        self.tree.set_local(id, t);
        self.tree.update_transforms();
    }

    /// Replace a node's properties (camera fov, light color, mesh tint, ...).
    pub fn set_kind(&mut self, id: NodeId, kind: NodeKind, key: u64) {
        // A node of an instanced scene can change (saved as an override);
        // the instance's root is its scene file's.
        if self.instance_of(id).is_some() {
            return;
        }
        if self.kind_of(id).is_none_or(|k| k == kind) {
            return;
        }
        self.begin_change(key);
        if let Some(n) = self.tree.get_mut(id) {
            n.kind = kind;
        }
        // Only one camera is the current one.
        if let NodeKind::Camera { current: true, .. } = kind {
            for other in self.subtree(self.root) {
                if other == id {
                    continue;
                }
                if let Some(n) = self.tree.get_mut(other) {
                    if let NodeKind::Camera { current, .. } = &mut n.kind {
                        *current = false;
                    }
                }
            }
        }
    }

    pub fn set_visible(&mut self, id: NodeId, v: bool, key: u64) {
        if self.tree.get(id).is_none_or(|n| n.visible == v) {
            return;
        }
        self.begin_change(key);
        self.tree.set_visible(id, v);
        self.tree.update_transforms();
    }

    /// Show a built-in mesh on a MeshInstance3D.
    pub fn set_primitive(&mut self, id: NodeId, p: Primitive, key: u64) -> Result<(), String> {
        if self.frozen(id) || self.instance_of(id).is_some() {
            return Err(FROZEN.into());
        }
        let Some(NodeKind::MeshInstance { tint, shading, material, .. }) = self.kind_of(id) else { return Err("not a MeshInstance3D".into()) };
        let mesh = self.mesh_handle(p)?;
        self.set_kind(id, NodeKind::MeshInstance { mesh, tint, shading, material }, key);
        Ok(())
    }

    /// Set (or clear) a node's game data.
    pub fn set_data(&mut self, id: NodeId, v: Option<Value>, key: u64) {
        if self.frozen(id) {
            return;
        }
        if !self.contains(id) || self.data(id) == v.as_ref() {
            return;
        }
        self.begin_change(key);
        self.data.retain(|(n, _)| *n != id);
        if let Some(v) = v {
            self.data.push((id, v));
        }
    }

    /// Attach a script file (path relative to the project) or detach (None).
    /// Groups stay; exported values are kept when the same file is attached.
    /// Run the project's Rust plugin `name` on the node
    /// (`Script(plugin: "name")`, see `native`), in place of a script.
    pub fn set_plugin(&mut self, id: NodeId, name: &str) {
        if self.frozen(id) {
            return;
        }
        let k = self.fresh_key();
        let mut fields = self.script_fields(id);
        fields.retain(|(n, _)| !matches!(n.as_str(), "file" | "plugin" | "source" | "exports"));
        fields.insert(0, ("plugin".into(), Value::str(name)));
        self.label_next("Attach Rust Plugin");
        self.write_script_fields(id, fields, k);
        self.end_change();
    }

    pub fn set_script(&mut self, id: NodeId, file: Option<&str>) {
        if self.frozen(id) {
            return;
        }
        let k = self.fresh_key();
        let mut fields = self.script_fields(id);
        let same = fields.iter().any(|(n, v)| n == "file" && v.as_str() == file);
        fields.retain(|(n, _)| !matches!(n.as_str(), "file" | "plugin" | "source") && (same || n != "exports"));
        if let Some(f) = file {
            fields.insert(0, ("file".into(), Value::str(f)));
        }
        self.label_next(if file.is_some() { "Attach Script" } else { "Detach Script" });
        self.write_script_fields(id, fields, k);
        self.end_change();
    }

    /// Fields of the node's `Script(..)` data (empty when it has none).
    fn script_fields(&self, id: NodeId) -> Vec<(String, Value)> {
        match self.data(id) {
            Some(Value::Struct(Some(n), f)) if n == "Script" => f.clone(),
            _ => Vec::new(),
        }
    }

    fn write_script_fields(&mut self, id: NodeId, mut fields: Vec<(String, Value)>, key: u64) {
        fields.retain(|(n, v)| !(matches!(n.as_str(), "exports" | "groups") && is_empty_value(v)));
        let v = (!fields.is_empty()).then(|| Value::Struct(Some("Script".into()), fields));
        self.set_data(id, v, key);
    }

    /// Groups the node belongs to (Node tab), stored in its `Script(groups: [..])`.
    pub fn groups_of(&self, id: NodeId) -> Vec<String> {
        match self.data(id).filter(|d| d.name() == Some("Script")).and_then(|d| d.get("groups")) {
            Some(Value::List(items)) => items.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
            _ => Vec::new(),
        }
    }

    pub fn set_groups(&mut self, id: NodeId, groups: &[String], key: u64) {
        if self.frozen(id) {
            return;
        }
        let mut clean: Vec<String> = Vec::new();
        for g in groups {
            let g = g.trim();
            if !g.is_empty() && !clean.iter().any(|c| c == g) {
                clean.push(g.to_string());
            }
        }
        let mut fields = self.script_fields(id);
        fields.retain(|(n, _)| n != "groups");
        fields.push(("groups".into(), Value::List(clean.iter().map(|g| Value::str(g)).collect())));
        self.write_script_fields(id, fields, key);
    }

    /// Values of the script's `@export` variables that were changed in the
    /// Inspector (stored in the scene as `Script(exports: (speed: 2.0))`).
    pub fn exports_of(&self, id: NodeId) -> Vec<(String, Value)> {
        match self.data(id).filter(|d| d.name() == Some("Script")).and_then(|d| d.get("exports")) {
            Some(Value::Struct(_, f)) | Some(Value::Map(f)) => f.clone(),
            _ => Vec::new(),
        }
    }

    /// Set one exported value (`None` goes back to the script's default).
    pub fn set_export(&mut self, id: NodeId, name: &str, v: Option<Value>, key: u64) {
        if self.frozen(id) {
            return;
        }
        let mut ex = self.exports_of(id);
        ex.retain(|(n, _)| n != name);
        if let Some(v) = v {
            ex.push((name.to_string(), v));
        }
        let mut fields = self.script_fields(id);
        fields.retain(|(n, _)| n != "exports");
        fields.push(("exports".into(), Value::Struct(None, ex)));
        self.write_script_fields(id, fields, key);
    }
}

fn is_empty_value(v: &Value) -> bool {
    match v {
        Value::List(l) => l.is_empty(),
        Value::Struct(_, f) | Value::Map(f) => f.is_empty(),
        Value::Unit => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rail-model-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn new_3d_scenes_come_with_a_sun_and_the_modern_look() {
        let dir = std::env::temp_dir();
        let mut s = EditScene::new_lit(SceneTemplate::ThreeD, &dir);
        let kinds: Vec<NodeKind> = s.subtree(s.root).into_iter().filter_map(|n| s.kind_of(n)).collect();
        assert!(kinds.iter().any(|k| matches!(k, NodeKind::Light { shadow: true, range, .. } if *range == 0.0)));
        assert!(kinds.iter().any(|k| matches!(k, NodeKind::WorldEnvironment { look, .. } if *look == rail_render::Look::MODERN)));
        assert!(!s.dirty);
        let flat = EditScene::new_lit(SceneTemplate::TwoD, &dir);
        assert_eq!(flat.subtree(flat.root).len(), 1, "2D: just the root");
        // Saved and read back: the look stays.
        let text = s.to_ron();
        assert!(text.contains("tonemap: Aces") && text.contains("shadow: true"), "{text}");
    }

    #[test]
    fn acceptance_scene_builds_saves_and_reopens() {
        let dir = tmp("accept");
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let cube = s.add_node(root, NewNode::MeshInstance3D(Primitive::Box)).unwrap();
        let cam = s.add_node(root, NewNode::Camera3D).unwrap();
        let sun = s.add_node(root, NewNode::DirectionalLight3D).unwrap();
        assert_eq!(s.name_of(cube), "Cube");
        assert_eq!(s.type_name(cube), "MeshInstance3D");
        assert_eq!(s.type_name(cam), "Camera3D");
        assert_eq!(s.type_name(sun), "DirectionalLight3D");
        assert!(matches!(s.kind_of(cam), Some(NodeKind::Camera { current: true, .. })));
        assert_eq!(s.selected, Some(sun));

        // Move the cube and color it red (two separate undo steps).
        let mut t = s.local(cube);
        t.pos = Vec3::new(1.0, 2.0, 3.0);
        s.set_local(cube, t, 1);
        s.end_change();
        if let Some(NodeKind::MeshInstance { mesh, shading, material, .. }) = s.kind_of(cube) {
            s.set_kind(cube, NodeKind::MeshInstance { mesh, tint: Vec3::new(1.0, 0.0, 0.0), shading, material }, 2);
        }
        s.end_change();
        s.set_script(cube, Some("scripts/rotate.rail"));
        assert_eq!(s.script_of(cube).as_deref(), Some("scripts/rotate.rail"));

        let file = dir.join("main.rscn");
        s.save_as(&file).unwrap();
        assert!(!s.dirty);
        assert_eq!(s.title(), "main.rscn");

        let mut r = EditScene::open(&file, &dir).unwrap();
        let root = r.root;
        let names: Vec<String> = r.children(root).iter().map(|c| r.name_of(*c).to_string()).collect();
        assert_eq!(names, ["Cube", "Camera3D", "DirectionalLight3D"]);
        let cube = r.children(root)[0];
        assert_eq!(r.local(cube).pos, Vec3::new(1.0, 2.0, 3.0));
        assert!(matches!(r.kind_of(cube), Some(NodeKind::MeshInstance { tint, .. }) if tint == Vec3::new(1.0, 0.0, 0.0)));
        assert_eq!(r.primitive_of(cube), Some(Primitive::Box));
        assert_eq!(r.script_of(cube).as_deref(), Some("scripts/rotate.rail"));
        assert_eq!(r.type_name(cube), "MeshInstance3D");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("BoxMesh"), "{text}");
    }

    #[test]
    fn undo_redo_groups_drags_and_restores_selection() {
        let dir = tmp("undo");
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let cube = s.add_node(root, NewNode::MeshInstance3D(Primitive::Box)).unwrap();
        // One drag = many set_local calls with one key = one undo step.
        for i in 1..=10 {
            let mut t = s.local(cube);
            t.pos.x = i as f32;
            s.set_local(cube, t, 77);
        }
        s.end_change();
        assert_eq!(s.local(cube).pos.x, 10.0);
        assert!(s.undo());
        let cube = s.children(s.root)[0];
        assert_eq!(s.local(cube).pos.x, 0.0);
        assert_eq!(s.selected, Some(cube), "selection survives undo");
        assert!(s.redo());
        let cube = s.children(s.root)[0];
        assert_eq!(s.local(cube).pos.x, 10.0);
        // Undo the add itself.
        assert!(s.undo());
        assert!(s.undo());
        assert!(s.children(s.root).is_empty());
        assert!(!s.undo());
        assert!(s.redo());
        assert_eq!(s.children(s.root).len(), 1);
        // A new edit clears redo.
        let n = s.add_node(s.root, NewNode::Node3D).unwrap();
        assert!(!s.can_redo());
        assert_eq!(s.name_of(n), "Node3D");
    }

    #[test]
    fn duplicate_delete_rename_reparent() {
        let dir = tmp("ops");
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let group = s.add_node(root, NewNode::Node3D).unwrap();
        let mut t = s.local(group);
        t.pos = Vec3::new(10.0, 0.0, 0.0);
        s.set_local(group, t, 5);
        s.end_change();
        let cube = s.add_node(root, NewNode::MeshInstance3D(Primitive::Box)).unwrap();
        s.set_script(cube, Some("scripts/a.rail"));

        // Duplicate keeps data and gets a unique name.
        let copy = s.duplicate(cube).unwrap();
        assert_eq!(s.name_of(copy), "Cube2");
        assert_eq!(s.script_of(copy).as_deref(), Some("scripts/a.rail"));
        assert_eq!(s.selected, Some(copy));

        // Rename to a taken name is made unique; root rename renames the scene.
        assert_eq!(s.rename(copy, "Cube").as_deref(), Some("Cube2"));
        assert_eq!(s.rename(copy, "Box").as_deref(), Some("Box"));
        assert_eq!(s.rename(root, "Level").as_deref(), Some("Level"));
        assert_eq!(s.name, "Level");

        // Reparent keeps the world position.
        let before = s.global(cube).transform_point(Vec3::ZERO);
        assert!(s.can_reparent(cube, group));
        assert!(s.reparent(cube, group));
        let after = s.global(cube).transform_point(Vec3::ZERO);
        assert!((before - after).length() < 1e-4);
        assert_eq!(s.local(cube).pos, Vec3::new(-10.0, 0.0, 0.0));
        assert!(!s.can_reparent(group, cube), "no cycles");
        assert!(!s.can_reparent(root, group), "root stays");

        // Delete removes the subtree and its data; root cannot be deleted.
        assert!(s.delete(group));
        assert!(!s.contains(cube));
        assert!(s.script_of(copy).is_some());
        assert!(!s.delete(root));
        assert_eq!(s.node_count(), 2);
    }

    #[test]
    fn primitives_lights_cameras() {
        let dir = tmp("kinds");
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let m = s.add_node(root, NewNode::MeshInstance3D(Primitive::Sphere)).unwrap();
        assert_eq!(s.name_of(m), "Sphere");
        s.set_primitive(m, Primitive::Prism, 9).unwrap();
        s.end_change();
        assert_eq!(s.primitive_of(m), Some(Primitive::Prism));
        let omni = s.add_node(root, NewNode::OmniLight3D).unwrap();
        assert_eq!(s.type_name(omni), "OmniLight3D");
        let c1 = s.add_node(root, NewNode::Camera3D).unwrap();
        let c2 = s.add_node(root, NewNode::Camera3D).unwrap();
        assert!(matches!(s.kind_of(c2), Some(NodeKind::Camera { current: false, .. })), "second camera is not current");
        // Making c2 current clears c1.
        if let Some(NodeKind::Camera { fov, near, far, .. }) = s.kind_of(c2) {
            s.set_kind(c2, NodeKind::Camera { fov, near, far, current: true }, 10);
        }
        assert!(matches!(s.kind_of(c1), Some(NodeKind::Camera { current: false, .. })));
        // 2D scene template.
        let mut s2 = EditScene::new(SceneTemplate::TwoD, &dir);
        assert_eq!(s2.type_name(s2.root), "Node2D");
        let sp = s2.add_node(s2.root, NewNode::Sprite2D).unwrap();
        assert_eq!(s2.type_name(sp), "Sprite2D");
    }

    #[test]
    fn opens_existing_project_scenes() {
        // The sample walk scene uses resources, scripts and custom nodes.
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/assets/walk");
        let mut s = EditScene::open(base.join("main.rscn"), &base).unwrap();
        assert!(s.node_count() > 10);
        let windmill = s.subtree(s.root).into_iter().find(|n| s.name_of(*n) == "Windmill").unwrap();
        assert_eq!(s.script_of(windmill).as_deref(), Some("scripts/windmill.rail"));
        let before = s.to_ron();
        // Saving without changes keeps the same content.
        let dir = tmp("walk");
        s.save_as(dir.join("copy.rscn")).unwrap();
        let mut again = EditScene::open(dir.join("copy.rscn"), &base).unwrap();
        assert_eq!(again.to_ron(), before);
    }

    #[test]
    fn multi_select_history_groups_and_exports() {
        let dir = tmp("multi");
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let a = s.add_node(root, NewNode::MeshInstance3D(Primitive::Box)).unwrap();
        let b = s.add_node(root, NewNode::MeshInstance3D(Primitive::Sphere)).unwrap();
        s.select_only(Some(a));
        s.toggle_select(b);
        assert_eq!(s.selection(), vec![b, a]);
        s.toggle_select(a);
        assert_eq!(s.selection(), vec![b]);

        // One undo step can move several nodes; steps carry labels.
        let k = s.fresh_key();
        s.label_next("Move 2 nodes");
        for n in [a, b] {
            let t = Transform { pos: Vec3::new(3.0, 0.0, 0.0), ..s.local(n) };
            s.set_local(n, t, k);
        }
        s.end_change();
        let (undo, redo) = s.history();
        assert_eq!(undo.last().copied(), Some("Move 2 nodes"));
        assert!(redo.is_empty());
        let done = undo.len();
        s.jump_to_history(done - 1);
        assert_eq!(s.local(s.children(s.root)[0]).pos.x, 0.0);
        assert_eq!(s.history().1, vec!["Move 2 nodes"]);
        s.jump_to_history(done);
        assert_eq!(s.local(s.children(s.root)[0]).pos.x, 3.0);

        // Groups and exported values live in the node's Script data.
        let a = s.children(s.root)[0];
        let k = s.fresh_key();
        s.set_groups(a, &["red".into(), " red ".into(), "goal".into()], k);
        s.end_change();
        assert_eq!(s.groups_of(a), ["red", "goal"]);
        assert_eq!(s.script_of(a), None, "groups alone are not a script");
        s.set_script(a, Some("scripts/a.rail"));
        let k = s.fresh_key();
        s.set_export(a, "speed", Some(Value::Num(4.0)), k);
        s.end_change();
        assert_eq!(s.exports_of(a), vec![("speed".to_string(), Value::Num(4.0))]);
        assert_eq!(s.groups_of(a), ["red", "goal"], "attaching keeps groups");
        let path = dir.join("m.rscn");
        s.save_as(&path).unwrap();
        let again = EditScene::open(&path, &dir).unwrap();
        let a2 = again.children(again.root)[0];
        assert_eq!(again.exports_of(a2), vec![("speed".to_string(), Value::Num(4.0))]);
        assert_eq!(again.script_of(a2).as_deref(), Some("scripts/a.rail"));
        let mut s = again;
        s.set_script(a2, Some("scripts/b.rail"));
        assert!(s.exports_of(a2).is_empty(), "another script starts from its own defaults");
        s.set_script(a2, None);
        assert_eq!(s.groups_of(a2), ["red", "goal"]);
    }

    #[test]
    fn materials_are_assigned_saved_and_undone() {
        let dir = std::env::temp_dir().join(format!("rail-edit-mat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let cube = s.add_node(root, NewNode::MeshInstance3D(Primitive::Box)).unwrap();
        s.end_change();
        let path = s.create_material("Red Wood").unwrap();
        assert_eq!(path, "materials/Red_Wood.rmat");
        assert_eq!(s.create_material("Red Wood").unwrap(), "materials/Red_Wood_2.rmat");
        s.set_material(cube, Some(&path), 2).unwrap();
        s.end_change();
        assert_eq!(s.material_of(cube).as_deref(), Some("materials/Red_Wood.rmat"));
        let text = s.to_ron();
        assert!(text.contains("material: \"materials/Red_Wood.rmat\""), "{text}");
        // Reopen: the material comes back.
        s.save_as(dir.join("main.rscn")).unwrap();
        let s2 = EditScene::open(dir.join("main.rscn"), &dir).unwrap();
        let c2 = s2.tree.children(s2.root).next().unwrap();
        assert_eq!(s2.material_of(c2).as_deref(), Some("materials/Red_Wood.rmat"));
        s.undo();
        assert_eq!(s.material_of(cube), None);
        assert!(s.set_material(cube, Some("materials/none.rmat"), 3).is_err());
        assert!(s.set_material(root, None, 3).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn animators_get_files_and_save_them() {
        let dir = std::env::temp_dir().join(format!("rail-edit-anim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let anim = s.add_node(root, NewNode::Animator).unwrap();
        assert!(s.clip_names_of(anim).is_empty());
        let a = s.create_animation("Door Open").unwrap();
        assert_eq!(a, "animations/Door_Open.ranim");
        let b = s.create_animation("idle").unwrap();
        s.set_anim_paths(anim, vec![a.clone(), b.clone(), a.clone(), " ".into()], 1).unwrap();
        s.end_change();
        assert_eq!(s.anim_paths_of(anim), vec![a.clone(), b.clone()]);
        assert_eq!(s.clip_names_of(anim), vec!["Door_Open".to_string(), "idle".to_string()]);
        let text = s.to_ron();
        assert!(text.contains("animations: [\"animations/Door_Open.ranim\", \"animations/idle.ranim\"]"), "{text}");
        s.save_as(dir.join("main.rscn")).unwrap();
        let s2 = EditScene::open(dir.join("main.rscn"), &dir).unwrap();
        let p2 = s2.tree.children(s2.root).next().unwrap();
        assert_eq!(s2.clip_names_of(p2).len(), 2);
        s.undo();
        assert!(s.anim_paths_of(anim).is_empty());
        // A second, empty Animator does not see the first one's clips.
        let other = s.add_node(root, NewNode::Animator).unwrap();
        assert!(s.clip_names_of(other).is_empty());
        assert!(s.set_anim_paths(anim, vec!["animations/none.ranim".into()], 2).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn animation_trees_get_files_and_report_problems() {
        let dir = std::env::temp_dir().join(format!("rail-edit-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let t = s.add_node(root, NewNode::AnimationTree).unwrap();
        assert_eq!(s.graph_path_of(t), None);
        let path = s.create_anim_tree("Hero").unwrap();
        assert_eq!(path, "animations/Hero.rtree");
        s.set_graph(t, Some(&path), 1).unwrap();
        s.end_change();
        let (states, params, problem) = s.graph_info(t);
        assert_eq!(states, vec!["idle".to_string()]);
        assert!(params.is_empty());
        assert!(problem.unwrap().contains("idle"), "the new tree has no animation files yet");
        assert!(s.to_ron().contains("AnimationTree(tree: \"animations/Hero.rtree\", active: true)"), "{}", s.to_ron());
        s.save_as(dir.join("main.rscn")).unwrap();
        let s2 = EditScene::open(dir.join("main.rscn"), &dir).unwrap();
        let t2 = s2.tree.children(s2.root).next().unwrap();
        assert_eq!(s2.graph_path_of(t2).as_deref(), Some("animations/Hero.rtree"));
        s.set_graph(t, None, 2).unwrap();
        assert_eq!(s.graph_path_of(t), None);
        assert!(s.set_graph(t, Some("animations/none.rtree"), 3).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two-bone skinned glTF with clips "Run" and "Idle" (tip turns 90° in 1 s).
    const SKINNED_GLTF: &str = r#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0,2]}],"nodes":[{"name":"root","children":[1]},{"name":"tip","translation":[0,1,0]},{"mesh":0,"skin":0}],"skins":[{"joints":[0,1],"inverseBindMatrices":3}],"meshes":[{"primitives":[{"attributes":{"POSITION":0,"JOINTS_0":1,"WEIGHTS_0":2}}]}],"buffers":[{"uri":"data:application/octet-stream;base64,AACAPwAAAAAAAAAAAACAPwAAAEAAAAAAAAAAAAAAAEAAAAAAAAAAAAEAAAABAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAAAAAAAAAAAAAAAIA/AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAAAAAAIA/AAAAAAAAAAAAAAAAAAAAAAAAgD8AAAAAAAAAAAAAAAAAAAAAAACAPwAAgD8AAAAAAAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAAAAAAIA/AAAAAAAAAAAAAIC/AAAAAAAAgD8AAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA8wQ1PwAAAADzBDU/","byteLength":264}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":12},{"buffer":0,"byteOffset":48,"byteLength":48},{"buffer":0,"byteOffset":96,"byteLength":128},{"buffer":0,"byteOffset":224,"byteLength":8},{"buffer":0,"byteOffset":232,"byteLength":32}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"},{"bufferView":1,"componentType":5121,"count":3,"type":"VEC4"},{"bufferView":2,"componentType":5126,"count":3,"type":"VEC4"},{"bufferView":3,"componentType":5126,"count":2,"type":"MAT4"},{"bufferView":4,"componentType":5126,"count":2,"type":"SCALAR"},{"bufferView":5,"componentType":5126,"count":2,"type":"VEC4"}],"animations":[{"name":"Run","channels":[{"sampler":0,"target":{"node":1,"path":"rotation"}}],"samplers":[{"input":4,"output":5}]},{"name":"Idle","channels":[{"sampler":0,"target":{"node":1,"path":"rotation"}}],"samplers":[{"input":4,"output":5}]}]}"#;

    #[test]
    fn models_are_added_from_files_with_their_animations() {
        let dir = std::env::temp_dir().join(format!("rail-edit-model-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("models")).unwrap();
        std::fs::write(dir.join("models/hero.gltf"), SKINNED_GLTF).unwrap();
        std::fs::write(dir.join("models/rock.obj"), "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let before = s.node_count();

        // A skinned glTF with clips: the mesh plus an Animator playing them.
        let hero = s.add_model(root, "models\\hero.gltf", Vec3::new(1.0, 0.0, 2.0)).unwrap();
        assert_eq!(s.name_of(hero), "hero");
        assert_eq!(s.selection(), vec![hero]);
        assert_eq!(s.local(hero).pos, Vec3::new(1.0, 0.0, 2.0));
        assert_eq!(s.mesh_file_of(hero).as_deref(), Some("models/hero.gltf"));
        let kids = s.children(hero);
        assert_eq!(kids.len(), 1);
        assert_eq!(s.type_name(kids[0]), "Animator");
        assert_eq!(s.anim_paths_of(kids[0]), vec!["models/hero.gltf".to_string()]);
        assert_eq!(s.clip_names_of(kids[0]), vec!["Run".to_string(), "Idle".to_string()]);
        assert!(matches!(s.kind_of(kids[0]), Some(NodeKind::Animator { autoplay, .. }) if autoplay.as_str() == "Idle"));

        // A second copy shares the mesh resource and gets its own name.
        let hero2 = s.add_model(root, "models/hero.gltf", Vec3::ZERO).unwrap();
        assert_eq!(s.name_of(hero2), "hero2");
        assert_eq!(s.mesh_name(hero), s.mesh_name(hero2));

        // An OBJ has no animations: just the mesh.
        let rock = s.add_model(root, "models/rock.obj", Vec3::ZERO).unwrap();
        assert!(s.children(rock).is_empty());
        assert_eq!(s.mesh_file_of(rock).as_deref(), Some("models/rock.obj"));

        // Info for the Inspector.
        let info = s.mesh_info(hero).unwrap();
        assert_eq!((info.triangles, info.vertices, info.bones), (1, 3, 2));
        assert_eq!(info.clips, vec!["Run".to_string(), "Idle".to_string()]);
        assert_eq!(info.animator, Some(kids[0]));
        assert!(s.add_model_animator(hero).is_err(), "already has one");
        assert_eq!(s.mesh_info(rock).unwrap().bones, 0);
        assert!(s.add_model_animator(rock).is_err(), "no animations in an OBJ");

        // Built-in meshes have no file; a file can be put on one.
        let cube = s.add_node(root, NewNode::MeshInstance3D(Primitive::Box)).unwrap();
        assert_eq!(s.mesh_file_of(cube), None);
        let k = s.fresh_key();
        s.set_mesh_file(cube, "models/rock.obj", k).unwrap();
        assert_eq!(s.mesh_file_of(cube).as_deref(), Some("models/rock.obj"));
        // Switching a node to an animated model: its Animator on request.
        s.end_change();
        let k2 = s.fresh_key();
        s.set_mesh_file(cube, "models/hero.gltf", k2).unwrap();
        s.end_change();
        assert_eq!(s.mesh_info(cube).unwrap().animator, None);
        let anim = s.add_model_animator(cube).unwrap();
        assert_eq!(s.parent_of(anim), Some(cube));
        assert_eq!(s.clip_names_of(anim).len(), 2);
        s.undo();
        assert_eq!(s.mesh_info(cube).unwrap().animator, None);
        s.undo();
        assert_eq!(s.mesh_file_of(cube).as_deref(), Some("models/rock.obj"));

        // Bad files change nothing.
        let n = s.node_count();
        assert!(s.add_model(root, "models/missing.glb", Vec3::ZERO).is_err());
        assert!(s.add_model(root, "notes.txt", Vec3::ZERO).is_err());
        assert!(s.add_model(root, "../outside.obj", Vec3::ZERO).is_err());
        assert!(s.set_mesh_file(cube, "models/missing.obj", k).is_err());
        assert_eq!(s.node_count(), n);
        assert_eq!(s.mesh_file_of(cube).as_deref(), Some("models/rock.obj"));

        // One undo step per change; a model's mesh and Animator go together.
        for _ in 0..4 {
            s.undo(); // mesh file, cube, rock, hero2
        }
        assert_eq!(s.node_count(), before + 2, "only the first hero (and its Animator) is left");
        s.undo();
        assert_eq!(s.node_count(), before);

        // Saved and opened again: same files, the Animator still plays them.
        s.redo();
        s.save_as(dir.join("main.rscn")).unwrap();
        let text = std::fs::read_to_string(dir.join("main.rscn")).unwrap();
        assert!(text.contains("Gltf(\"models/hero.gltf\")"), "{text}");
        let s2 = EditScene::open(dir.join("main.rscn"), &dir).unwrap();
        let h2 = s2.children(s2.root).into_iter().find(|&n| s2.name_of(n) == "hero").unwrap();
        assert_eq!(s2.mesh_file_of(h2).as_deref(), Some("models/hero.gltf"));
        assert_eq!(s2.clip_names_of(s2.children(h2)[0]).len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bone_attachments_pick_a_bone_of_the_model_above() {
        let dir = std::env::temp_dir().join(format!("rail-edit-boneatt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hero.gltf"), SKINNED_GLTF).unwrap();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let hero = s.add_model(root, "hero.gltf", Vec3::ZERO).unwrap();
        let hand = s.add_node(hero, NewNode::BoneAttachment3D).unwrap();
        assert_eq!(s.type_name(hand), "BoneAttachment3D");
        assert_eq!(s.bones_for_attachment(hand), ["root", "tip"]);
        let k = s.fresh_key();
        s.set_attachment_bone(hand, "tip", k).unwrap();
        s.end_change();
        assert_eq!(s.local(hand).pos, Vec3::new(0.0, 1.0, 0.0), "at the bone's rest place");
        assert!(matches!(s.kind_of(hand), Some(NodeKind::BoneAttachment { bone }) if bone.as_str() == "tip"));
        assert!(s.set_attachment_bone(hand, "nope", 9).is_err());
        // One undo step for the bone and the place.
        s.undo();
        assert_eq!(s.local(hand).pos, Vec3::ZERO);
        assert!(matches!(s.kind_of(hand), Some(NodeKind::BoneAttachment { bone }) if bone.as_str().is_empty()));
        s.redo();
        // Not under a skinned model: no bones, a clear error.
        let loose = s.add_node(root, NewNode::BoneAttachment3D).unwrap();
        assert!(s.bones_for_attachment(loose).is_empty());
        assert!(s.set_attachment_bone(loose, "tip", 3).unwrap_err().contains("MeshInstance3D"));
        // Saved and opened again.
        s.save_as(dir.join("main.rscn")).unwrap();
        let s2 = EditScene::open(dir.join("main.rscn"), &dir).unwrap();
        let h2 = s2.children(s2.root).into_iter().find(|&n| s2.name_of(n) == "hero").unwrap();
        let a2 = s2.children(h2).into_iter().find(|&n| matches!(s2.kind_of(n), Some(NodeKind::BoneAttachment { .. }))).unwrap();
        assert!(matches!(s2.kind_of(a2), Some(NodeKind::BoneAttachment { bone }) if bone.as_str() == "tip"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_import_settings_scale_and_turn_skinned_models() {
        let dir = std::env::temp_dir().join(format!("rail-edit-modelimport-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hero.gltf"), SKINNED_GLTF).unwrap();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let hero = s.add_model(root, "hero.gltf", Vec3::ZERO).unwrap();
        let vertex = |s: &EditScene| {
            let NodeKind::MeshInstance { mesh, .. } = s.tree.get(hero).unwrap().kind else { panic!() };
            s.meshes.get(mesh).unwrap().vertices[1].pos
        };
        assert!((vertex(&s) - Vec3::new(1.0, 2.0, 0.0)).length() < 1e-4);
        let path = dir.join("hero.gltf").to_string_lossy().into_owned();
        // Twice the size: the skinned mesh grows with its skeleton.
        rail_assets::model_import::ModelImport { scale: 2.0, up: rail_assets::model_import::UpAxis::Y }.write(&path).unwrap();
        assert!(s.reload_model_file(&path).is_empty());
        assert!((vertex(&s) - Vec3::new(2.0, 4.0, 0.0)).length() < 1e-4, "{:?}", vertex(&s));
        // Z up: what pointed up along +Z... here +Y turns to -Z.
        rail_assets::model_import::ModelImport { scale: 1.0, up: rail_assets::model_import::UpAxis::Z }.write(&path).unwrap();
        assert!(s.reload_model_file(&path).is_empty());
        assert!((vertex(&s) - Vec3::new(1.0, 0.0, -2.0)).length() < 1e-4, "{:?}", vertex(&s));
        // Back to the defaults: the .import file goes away.
        rail_assets::model_import::ModelImport::default().write(&path).unwrap();
        assert!(!dir.join("hero.gltf.import").exists());
        s.reload_model_file(&path);
        assert!((vertex(&s) - Vec3::new(1.0, 2.0, 0.0)).length() < 1e-4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ik_preview_shows_a_copy_and_keeps_the_scene() {
        let dir = std::env::temp_dir().join(format!("rail-edit-ikprev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hero.gltf"), SKINNED_GLTF).unwrap();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let hero = s.add_model(root, "hero.gltf", Vec3::ZERO).unwrap();
        let ik = s.add_node(hero, NewNode::SkeletonIK3D).unwrap();
        let target = s.add_node(root, NewNode::Node3D).unwrap();
        let k = s.fresh_key();
        let Some(NodeKind::BoneIK { ik: mut settings }) = s.kind_of(ik) else { panic!() };
        settings.tip = rail_scene::Name::new("tip");
        settings.target = rail_scene::Name::new(&format!("../../{}", s.name_of(target)));
        settings.influence = 1.0;
        s.set_kind(ik, NodeKind::BoneIK { ik: settings }, k);
        s.end_change();
        let saved = s.to_ron();
        let real = s.kind_of(hero);
        assert!(s.preview_ik(), "a skinned model with an IK: previewed");
        assert!(!s.preview_ik(), "nothing changed since: not redone");
        assert!(s.previewing());
        assert_ne!(Some(s.tree.get(hero).unwrap().kind), real, "the view shows a posed copy");
        assert_eq!(s.kind_of(hero), real, "edits start from the real mesh");
        assert_eq!(s.to_ron(), saved, "the scene file does not change");
        // Moving the target: done again.
        let mut t = s.local(target);
        t.pos = Vec3::new(0.5, 1.0, 0.0);
        let k = s.fresh_key();
        s.set_local(target, t, k);
        s.end_change();
        assert!(s.preview_ik());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn animator_preview_poses_skinned_models_in_the_editor() {
        let dir = std::env::temp_dir().join(format!("rail-edit-animprev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hero.gltf"), SKINNED_GLTF).unwrap();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let hero = s.add_model(root, "hero.gltf", Vec3::ZERO).unwrap();
        let anim = s.children(hero)[0];
        let hand = s.add_node(hero, NewNode::BoneAttachment3D).unwrap();
        let k = s.fresh_key();
        s.set_attachment_bone(hand, "tip", k).unwrap();
        s.end_change();
        let sword = s.add_node(hand, NewNode::Node3D).unwrap();
        let mut t = s.local(sword);
        t.pos = Vec3::new(1.0, 0.0, 0.0);
        let k = s.fresh_key();
        s.set_local(sword, t, k);
        s.end_change();
        let saved = s.to_ron();
        let tip_vertex = |s: &EditScene| {
            // What the view shows (kind_of is the real, saved kind).
            let NodeKind::MeshInstance { mesh, .. } = s.tree.get(hero).unwrap().kind else { panic!() };
            s.meshes.get(mesh).unwrap().vertices[1].pos
        };
        let sword_at = |s: &EditScene| s.global(sword).transform_point(Vec3::ZERO);
        assert!((tip_vertex(&s) - Vec3::new(1.0, 2.0, 0.0)).length() < 1e-4);
        assert!((sword_at(&s) - Vec3::new(1.0, 1.0, 0.0)).length() < 1e-4);

        assert!(s.start_animator_preview(anim, "Dance").is_err());
        s.start_animator_preview(anim, "Idle").unwrap();
        assert_eq!(s.animator_preview().map(|p| p.clip.as_str()), Some("Idle"));
        assert!(s.step_animator_preview(0.5));
        // Half way: the tip turned 45° about Y; the mesh and the sword with it.
        let h = std::f32::consts::FRAC_1_SQRT_2;
        assert!((tip_vertex(&s) - Vec3::new(h, 2.0, -h)).length() < 0.03, "{:?}", tip_vertex(&s));
        assert!((sword_at(&s) - Vec3::new(h, 1.0, -h)).length() < 0.03, "{:?}", sword_at(&s));
        // The scene itself did not change.
        assert_eq!(s.to_ron(), saved);
        // It loops: 1.25 s into a 1 s clip is 0.25 s.
        assert!(s.step_animator_preview(0.75));
        assert!((s.animator_preview().unwrap().time - 0.25).abs() < 1e-4);
        // Stopped: everything back.
        s.stop_animator_preview();
        assert!(!s.step_animator_preview(0.1));
        assert!(!s.previewing());
        assert!((tip_vertex(&s) - Vec3::new(1.0, 2.0, 0.0)).length() < 1e-4);
        assert!((sword_at(&s) - Vec3::new(1.0, 1.0, 0.0)).length() < 1e-4);
        assert_eq!(s.to_ron(), saved);

        // A .ranim clip naming the bone as "Node:bone" (the timeline) poses it too.
        let clip = rail_render::Clip {
            name: "turn".into(),
            length: 1.0,
            looping: false,
            tracks: vec![rail_render::Track {
                target: "hero:tip".into(),
                prop: rail_render::TrackProp::Rotation,
                interp: rail_render::Interp::Linear,
                times: vec![0.0],
                values: vec![rail_math::Vec4::new(0.0, h, 0.0, h)],
            }],
            events: Vec::new(),
            source: None,
        };
        s.preview_clip(root, &clip, 0.0);
        assert!((tip_vertex(&s) - Vec3::new(0.0, 2.0, -1.0)).length() < 0.03, "{:?}", tip_vertex(&s));
        s.end_preview();
        assert!((tip_vertex(&s) - Vec3::new(1.0, 2.0, 0.0)).length() < 1e-4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rust_plugins_are_attached_like_scripts() {
        let dir = std::env::temp_dir();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let n = s.add_node(root, NewNode::Node3D).unwrap();
        s.set_script(n, Some("scripts/a.rail"));
        s.set_plugin(n, "Spin");
        assert_eq!(s.script_of(n).as_deref(), Some("plugin: Spin"));
        assert!(s.to_ron().contains(r#"Script(plugin: "Spin")"#), "{}", s.to_ron());
        s.undo();
        assert_eq!(s.script_of(n).as_deref(), Some("scripts/a.rail"));
        s.redo();
        s.set_script(n, None);
        assert_eq!(s.script_of(n), None);
    }

    #[test]
    fn model_files_reload_and_missing_ones_show_placeholders() {
        let dir = std::env::temp_dir().join(format!("rail-edit-reload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("models")).unwrap();
        std::fs::write(dir.join("models/hero.gltf"), SKINNED_GLTF).unwrap();
        std::fs::write(dir.join("models/rock.obj"), "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let rock = s.add_model(root, "models/rock.obj", Vec3::ZERO).unwrap();
        let hero = s.add_model(root, "models/hero.gltf", Vec3::ZERO).unwrap();
        let anim = s.children(hero)[0];
        assert!(s.poll_files(1.0).is_empty(), "nothing changed");
        assert!(s.poll_files(0.1).is_empty(), "too soon to look");

        // Edited on disk: loaded again.
        std::fs::write(dir.join("models/rock.obj"), "v 0 0 0\nv 1 0 0\nv 0 1 0\nv 1 1 0\nf 1 2 3\nf 2 4 3\n").unwrap();
        let rev = s.revision;
        let msgs = s.poll_files(1.0);
        assert!(msgs.iter().any(|m| m == "Reloaded models/rock.obj."), "{msgs:?}");
        assert_eq!(s.mesh_info(rock).unwrap().triangles, 2);
        assert!(s.revision > rev, "the viewport redraws");

        // Deleted: a placeholder cube and one warning.
        std::fs::remove_file(dir.join("models/hero.gltf")).unwrap();
        let msgs = s.poll_files(1.0);
        assert!(msgs.iter().any(|m| m.starts_with("WARNING: models/hero.gltf is missing")), "{msgs:?}");
        assert!(s.mesh_file_missing(hero));
        assert!(!s.mesh_file_missing(rock));
        assert_eq!(s.mesh_info(hero).unwrap().triangles, 12, "placeholder cube");
        assert!(s.poll_files(1.0).is_empty(), "reported once");

        // A scene whose model is gone still opens.
        s.save_as(dir.join("main.rscn")).unwrap();
        let mut s2 = EditScene::open(dir.join("main.rscn"), &dir).unwrap();
        let h2 = s2.children(s2.root).into_iter().find(|&n| s2.name_of(n) == "hero").unwrap();
        assert!(s2.mesh_file_missing(h2));
        assert_eq!(s2.mesh_file_of(h2).as_deref(), Some("models/hero.gltf"), "the reference is kept");
        assert!(s2.poll_files(1.0).iter().any(|m| m.contains("models/hero.gltf is missing")));
        assert!(s2.to_ron().contains("Gltf(\"models/hero.gltf\")"), "saving keeps the file name");

        // Back again: the real model and its animations return.
        std::fs::write(dir.join("models/hero.gltf"), SKINNED_GLTF).unwrap();
        let msgs = s.poll_files(1.0);
        assert!(msgs.iter().any(|m| m == "Reloaded models/hero.gltf."), "{msgs:?}");
        assert!(!s.mesh_file_missing(hero));
        assert_eq!(s.mesh_info(hero).unwrap().triangles, 1);
        assert_eq!(s.clip_names_of(anim).len(), 2);
        assert!(s.lib.missing().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ui_controls_are_added_with_text_and_undone() {
        let dir = std::env::temp_dir().join(format!("rail-edit-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = EditScene::new(SceneTemplate::TwoD, &dir);
        let root = s.root;
        let vbox = s.add_node(root, NewNode::Control("VBoxContainer")).unwrap();
        let label = s.add_node(vbox, NewNode::Control("Label")).unwrap();
        assert_eq!(s.text_of(label), "Label");
        assert_eq!(nodes::type_name(&s.kind_of(vbox).unwrap(), None), "VBoxContainer");
        s.end_change();
        s.set_text(label, "Skor: 0", 1);
        s.end_change();
        assert_eq!(s.text_of(label), "Skor: 0");
        assert!(s.to_ron().contains("text: \"Skor: 0\""));
        s.undo();
        let l = s.tree.children(s.tree.children(s.root).next().unwrap()).next().unwrap();
        assert_eq!(s.text_of(l), "Label", "undo brings the old text back");
        s.save_as(dir.join("ui.rscn")).unwrap();
        let s2 = EditScene::open(dir.join("ui.rscn"), &dir).unwrap();
        let l2 = s2.tree.children(s2.tree.children(s2.root).next().unwrap()).next().unwrap();
        assert_eq!(s2.text_of(l2), "Label");
        for t in nodes::ADD_NODE_TYPES.iter().filter(|t| t.category == nodes::Category::Ui) {
            assert_eq!(nodes::type_name(&nodes::initial_kind(t.node), None), t.type_name);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nodes_of_instances_keep_changes_as_overrides() {
        let dir = tmp("overrides");
        let mut crate_scene = EditScene::new(SceneTemplate::ThreeD, &dir);
        crate_scene.rename(crate_scene.root, "Crate");
        let body = crate_scene.add_node(crate_scene.root, NewNode::MeshInstance3D(Primitive::Box)).unwrap();
        crate_scene.rename(body, "Body");
        let lid = crate_scene.add_node(body, NewNode::Node3D).unwrap();
        crate_scene.rename(lid, "Lid");
        crate_scene.save_as(dir.join("crate.rscn")).unwrap();

        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        s.save_as(dir.join("main.rscn")).unwrap();
        let root = s.root;
        let a = s.add_instance(root, "crate.rscn", Vec3::ZERO).unwrap();
        let b = s.add_instance(root, "crate.rscn", Vec3::new(3.0, 0.0, 0.0)).unwrap();
        let body_a = s.children(a)[0];
        let lid_a = s.children(body_a)[0];
        // A red crate with its lid moved up; the other stays as it is.
        let Some(NodeKind::MeshInstance { mesh, shading, material, .. }) = s.kind_of(body_a) else { panic!() };
        s.set_kind(body_a, NodeKind::MeshInstance { mesh, tint: Vec3::new(1.0, 0.0, 0.0), shading, material }, 1);
        s.set_local(lid_a, Transform::from_pos(Vec3::new(0.0, 0.7, 0.0)), 2);
        s.set_visible(lid_a, false, 3);
        assert!(s.is_overridden(body_a) && s.is_overridden(lid_a));
        assert!(!s.is_overridden(s.children(b)[0]));
        s.save().unwrap();
        let text = std::fs::read_to_string(dir.join("main.rscn")).unwrap();
        assert!(text.contains("overrides") && text.contains("path: \"Body\"") && text.contains("path: \"Body/Lid\""), "{text}");
        assert_eq!(text.matches("overrides").count(), 1, "only the changed instance: {text}");
        // Reopened: the changes are there; the crate scene itself is not touched.
        let again = EditScene::open(dir.join("main.rscn"), &dir).unwrap();
        let ia = again.children(again.root).into_iter().find(|n| again.name_of(*n) == s.name_of(a)).unwrap();
        let ba = again.children(ia)[0];
        let la = again.children(ba)[0];
        assert!(matches!(again.kind_of(ba), Some(NodeKind::MeshInstance { tint, .. }) if tint == Vec3::new(1.0, 0.0, 0.0)));
        assert_eq!(again.local(la).pos, Vec3::new(0.0, 0.7, 0.0));
        assert!(!again.tree.get(la).unwrap().visible);
        assert!(!std::fs::read_to_string(dir.join("crate.rscn")).unwrap().contains("1, 0, 0"));
        // The crate scene changes elsewhere: the overrides stay on top.
        let mut s2 = EditScene::open(dir.join("main.rscn"), &dir).unwrap();
        s2.poll_files(1.0);
        crate_scene.add_node(crate_scene.root, NewNode::Node3D).unwrap();
        crate_scene.save().unwrap();
        s2.poll_files(1.0);
        let ia = s2.children(s2.root).into_iter().find(|n| s2.name_of(*n) == s.name_of(a)).unwrap();
        let ba = s2.children(ia).into_iter().find(|n| s2.name_of(*n) == "Body").unwrap();
        assert!(s2.is_overridden(ba));
        // Revert: as the file has it, and nothing is saved for it.
        s2.revert_override(ba, 9);
        let la = s2.children(ba)[0];
        s2.revert_override(la, 10);
        assert!(!s2.to_ron().contains("overrides"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn instanced_scenes_link_freeze_reload_and_unlink() {
        let dir = tmp("instances");
        // A small door scene: root, a box, and a node under the box.
        let mut door = EditScene::new(SceneTemplate::ThreeD, &dir);
        door.rename(door.root, "Door");
        let panel = door.add_node(door.root, NewNode::MeshInstance3D(Primitive::Box)).unwrap();
        door.rename(panel, "Panel");
        door.add_node(panel, NewNode::Node3D).unwrap();
        door.save_as(dir.join("parts/door.rscn")).unwrap();

        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        s.save_as(dir.join("main.rscn")).unwrap();
        let root = s.root;
        let a = s.add_instance(root, "parts/door.rscn", Vec3::new(1.0, 0.0, 0.0)).unwrap();
        assert_eq!(s.name_of(a), "Door");
        assert_eq!(s.instance_of(a).unwrap().path, "parts/door.rscn");
        assert_eq!(s.local(a).pos, Vec3::new(1.0, 0.0, 0.0));
        let p = s.children(a)[0];
        assert_eq!(s.name_of(p), "Panel");
        assert!(s.frozen(p) && !s.frozen(a));
        assert_eq!(s.pick_target(s.children(p)[0]), a);
        // Its nodes cannot be rearranged here; a change to one is an override.
        let before = s.local(p);
        s.set_local(p, Transform::from_pos(Vec3::ONE), 1);
        assert!(s.is_overridden(p));
        s.revert_override(p, 90);
        assert_eq!(s.local(p), before);
        assert!(!s.is_overridden(p));
        assert!(!s.delete(p) && s.rename(p, "X").is_none() && s.add_node(p, NewNode::Node3D).is_err());
        assert!(!s.can_reparent(p, root) && s.duplicate(p).is_none());
        assert!(s.set_primitive(a, Primitive::Sphere, 2).is_err(), "the instance's own kind comes from its file");
        // The instance itself moves, renames, and takes children.
        s.set_local(a, Transform::from_pos(Vec3::new(2.0, 0.0, 0.0)), 3);
        s.add_node(a, NewNode::Node3D).unwrap();
        let b = s.add_instance(root, "parts/door.rscn", Vec3::ZERO).unwrap();
        assert_ne!(s.name_of(a), s.name_of(b));
        let count = s.node_count();
        // A scene cannot contain itself.
        assert!(s.add_instance(root, "main.rscn", Vec3::ZERO).unwrap_err().contains("itself"));
        assert!(s.add_instance(root, "parts/none.rscn", Vec3::ZERO).is_err());

        // Saved as links; reopened the same.
        s.save().unwrap();
        let text = std::fs::read_to_string(dir.join("main.rscn")).unwrap();
        assert!(text.contains("parts/door.rscn") && !text.contains("Panel"), "{text}");
        let mut again = EditScene::open(dir.join("main.rscn"), &dir).unwrap();
        assert_eq!(again.node_count(), count);
        let a2 = again.children(again.root).into_iter().find(|n| again.instance_of(*n).is_some()).unwrap();
        assert!(again.frozen(again.children(a2)[0]));
        assert_eq!(again.to_ron(), s.to_ron());

        // The door changes: the instances follow (and so does the undo history).
        s.poll_files(1.0);
        door.add_node(door.root, NewNode::Node3D).unwrap();
        door.save().unwrap();
        let msgs = s.poll_files(1.0);
        assert!(msgs.iter().any(|m| m.contains("Reloaded the instances of parts/door.rscn")), "{msgs:?}");
        assert_eq!(s.node_count(), count + 2);
        assert!(s.undo());
        assert_eq!(s.node_count(), count + 1 - 3, "undoing the second door, the first has the new node");
        assert!(s.redo());

        // Make Local: the nodes become the scene's own.
        let a = s.children(s.root).into_iter().find(|n| s.name_of(*n) == "Door").unwrap();
        s.make_local(a).unwrap();
        let p = s.children(a).into_iter().find(|n| s.name_of(*n) == "Panel").unwrap();
        assert!(!s.frozen(p) && s.instance_of(a).is_none());
        assert!(s.to_ron().contains("Panel"));
        assert!(s.undo() && s.instance_of(s.children(s.root).into_iter().find(|n| s.name_of(*n) == "Door").unwrap()).is_some());

        // Save Branch as Scene: the branch goes to a file, an instance replaces it.
        let lamp = s.add_node(s.root, NewNode::Node3D).unwrap();
        s.rename(lamp, "Lamp");
        s.set_local(lamp, Transform::from_pos(Vec3::new(0.0, 3.0, 0.0)), 9);
        let bulb = s.add_node(lamp, NewNode::MeshInstance3D(Primitive::Sphere)).unwrap();
        s.rename(bulb, "Bulb");
        let n = s.node_count();
        let li = s.save_branch_as_scene(lamp, "parts/lamp.rscn").unwrap();
        assert_eq!((s.name_of(li), s.local(li).pos, s.node_count()), ("Lamp", Vec3::new(0.0, 3.0, 0.0), n));
        assert!(s.frozen(s.children(li)[0]));
        let lamp_file = std::fs::read_to_string(dir.join("parts/lamp.rscn")).unwrap();
        assert!(lamp_file.contains("Bulb") && !lamp_file.contains("(0, 3, 0)"), "{lamp_file}");
        assert!(s.save_branch_as_scene(li, "parts/x.rscn").is_err(), "already an instance");
        assert!(s.undo());
        let lamp = s.children(s.root).into_iter().find(|n| s.name_of(*n) == "Lamp").unwrap();
        assert!(s.instance_of(lamp).is_none() && !s.frozen(s.children(lamp)[0]), "one undo step puts the branch back");

        // A missing instanced scene: the scene still opens, with a warning.
        std::fs::write(dir.join("gone.rscn"), r#"Scene(name: "g", nodes: [(name: "g"), (name: "X", instance: "parts/none.rscn")])"#).unwrap();
        let mut g = EditScene::open(dir.join("gone.rscn"), &dir).unwrap();
        assert!(g.poll_files(1.0).iter().any(|m| m.starts_with("WARNING") && m.contains("parts/none.rscn")));
        assert!(g.to_ron().contains("parts/none.rscn"), "the link stays");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
