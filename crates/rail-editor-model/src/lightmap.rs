//! Baking lightmaps in the editor (LightmapGI > Bake): the bake runs on its
//! own thread while the editor keeps working; when it is done its files are
//! written next to the scene and the 3D view shows the baked light.

use crate::scene::EditScene;
use rail_scene::lightmap::{self, BakeProgress, BakedLightmap, LightmapSettings, Lightmaps};
use rail_scene::{NodeId, NodeKind};
use std::path::PathBuf;
use std::sync::Arc;

/// A bake on its way.
pub struct LightmapJob {
    pub progress: Arc<BakeProgress>,
    handle: Option<std::thread::JoinHandle<Result<BakedLightmap, String>>>,
    dir: PathBuf,
    /// How many meshes it bakes.
    pub meshes: usize,
}

/// The editor's lightmap state of a scene.
#[derive(Default)]
pub struct LightmapState {
    /// What the views draw (empty: none, or not shown).
    pub maps: Lightmaps,
    pub job: Option<LightmapJob>,
    /// The last bake's or load's outcome, for the Inspector.
    pub status: String,
    /// Show baked light in the 3D view (on by default).
    pub hidden: bool,
    /// The revision `maps` was matched to the tree for, and the files'
    /// modification time it was loaded from.
    synced_rev: u64,
    loaded_from: Option<(PathBuf, std::time::SystemTime)>,
}

impl EditScene {
    /// The scene's LightmapGI node (the first one).
    pub fn lightmap_node(&self) -> Option<NodeId> {
        self.tree.iter().find(|(_, n)| matches!(n.kind, NodeKind::Lightmap { .. })).map(|(id, _)| id)
    }

    /// Where this scene's lightmap files go (None until it is saved).
    pub fn lightmap_dir(&self) -> Option<PathBuf> {
        self.path.as_ref().map(|p| lightmap::lightmap_dir(p))
    }

    /// Nodes the bake would light: static meshes with no script on them or
    /// above them (a script may move them).
    pub fn lightmap_candidates(&self) -> Vec<lightmap::BakeMesh> {
        let keep = |id: NodeId| {
            let mut cur = Some(id);
            while let Some(c) = cur {
                if self.script_of(c).is_some() {
                    return false;
                }
                cur = self.parent_of(c);
            }
            true
        };
        lightmap::bake_meshes(&self.tree, self.tree.root(), &self.meshes, Some(self.lib.materials()), &keep)
    }

    /// How many meshes a bake would light (without copying them).
    pub fn lightmap_candidate_count(&self) -> usize {
        self.tree
            .ordered()
            .iter()
            .filter(|&&id| {
                lightmap::is_static(&self.tree, &self.meshes, id) && {
                    let mut cur = Some(id);
                    let mut free = true;
                    while let Some(c) = cur {
                        if self.script_of(c).is_some() {
                            free = false;
                            break;
                        }
                        cur = self.parent_of(c);
                    }
                    free
                }
            })
            .count()
    }

    /// Start baking (the scene must be saved: the files go next to it).
    pub fn start_lightmap_bake(&mut self, settings: LightmapSettings) -> Result<usize, String> {
        if self.lightmaps.job.is_some() {
            return Err("a bake is already running".into());
        }
        let dir = self.lightmap_dir().ok_or("save the scene first: the lightmap is kept next to it")?;
        // The real scene, not what an animation preview shows.
        self.end_preview();
        self.tree.update_transforms();
        let meshes = self.lightmap_candidates();
        if meshes.is_empty() {
            return Err("nothing to bake: no MeshInstance3D that stays still (not under a RigidBody3D or CharacterBody3D, not animated, no script)".into());
        }
        let light = lightmap::scene_light(&self.tree, self.lib.texture_store());
        let textures = self.lib.textures();
        let progress = Arc::new(BakeProgress::default());
        let p = progress.clone();
        let n = meshes.len();
        let handle = std::thread::Builder::new()
            .name("rail-lightmap".into())
            .spawn(move || lightmap::bake(&meshes, &textures, &light, settings, &p))
            .map_err(|e| format!("could not start the bake: {e}"))?;
        self.lightmaps.job = Some(LightmapJob { progress, handle: Some(handle), dir, meshes: n });
        self.lightmaps.status = format!("Baking {n} meshes…");
        Ok(n)
    }

    /// 0..1 while a bake runs.
    pub fn lightmap_progress(&self) -> Option<f32> {
        self.lightmaps.job.as_ref().map(|j| j.progress.permille.load(std::sync::atomic::Ordering::Relaxed) as f32 / 1000.0)
    }

    pub fn cancel_lightmap_bake(&mut self) {
        if let Some(j) = &self.lightmaps.job {
            j.progress.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Call every frame: finishes a bake that is done (writes its files and
    /// shows it), and keeps the shown lightmap matched to the scene. True
    /// when what the views show changed.
    pub fn poll_lightmaps(&mut self) -> bool {
        let mut changed = false;
        let finished = self.lightmaps.job.as_ref().is_some_and(|j| j.handle.as_ref().is_none_or(|h| h.is_finished()));
        if finished {
            if let Some(mut job) = self.lightmaps.job.take() {
                let result = job.handle.take().map(|h| h.join().unwrap_or_else(|_| Err("the bake stopped with an error".into())));
                match result {
                    Some(Ok(baked)) => match lightmap::save(&job.dir, &baked) {
                        Ok(()) => {
                            let texels: u64 = baked.pages.iter().map(|p| p.w as u64 * p.h as u64).sum();
                            let probes = baked.probes.as_ref().map_or(0, |p| p.values.iter().filter(|v| v.is_some()).count());
                            self.lightmaps.status = format!("Baked {} meshes: {} page(s), {:.1} M texels of {:.2} m; {probes} light probes.", job.meshes, baked.pages.len(), texels as f64 / 1e6, baked.texel);
                            self.show_lightmap(&baked, job.dir.clone());
                            changed = true;
                        }
                        Err(e) => self.lightmaps.status = format!("Could not save the lightmap: {e}"),
                    },
                    Some(Err(e)) => self.lightmaps.status = format!("Not baked: {e}"),
                    None => {}
                }
            }
        }
        changed |= self.sync_lightmaps();
        changed
    }

    /// Show a bake (its pages become textures, its meshes are made).
    fn show_lightmap(&mut self, baked: &BakedLightmap, dir: PathBuf) {
        let lib = &mut self.lib;
        let mut add = |img: rail_render::Image| {
            let t = lib.add_texture(img);
            lib.set_texture_sampler(t, rail_render::Sampler { linear: true, repeat: false });
            t
        };
        self.lightmaps.maps = lightmap::apply(baked, &self.tree, self.tree.root(), &mut self.meshes, &mut add);
        let mtime = std::fs::metadata(dir.join("lightmap.ron")).and_then(|m| m.modified()).ok();
        self.lightmaps.loaded_from = mtime.map(|t| (dir, t));
        self.lightmaps.synced_rev = self.revision;
        self.revision += 1;
        self.lightmaps.synced_rev = self.revision;
    }

    /// Load the scene's lightmap files when they are new (opened scene, a
    /// bake from elsewhere), and match the shown one to the tree after edits.
    fn sync_lightmaps(&mut self) -> bool {
        if self.lightmap_node().is_none() {
            if self.lightmaps.loaded_from.is_some() {
                self.lightmaps.maps = Lightmaps::default();
                self.lightmaps.loaded_from = None;
                return true;
            }
            return false;
        }
        if let Some(dir) = self.lightmap_dir() {
            let mtime = std::fs::metadata(dir.join("lightmap.ron")).and_then(|m| m.modified()).ok();
            let current = self.lightmaps.loaded_from.as_ref().filter(|(d, _)| *d == dir).map(|(_, t)| *t);
            if let Some(t) = mtime.filter(|t| current != Some(*t)) {
                match lightmap::load(&dir) {
                    Ok(b) => {
                        self.show_lightmap(&b, dir);
                        return true;
                    }
                    Err(e) => {
                        self.lightmaps.status = format!("Lightmap not loaded: {e}");
                        self.lightmaps.loaded_from = Some((dir, t));
                    }
                }
            }
        }
        if self.lightmaps.synced_rev != self.revision {
            self.lightmaps.maps.remap(&self.tree, self.tree.root(), &self.meshes);
            self.lightmaps.synced_rev = self.revision;
        }
        false
    }

    /// The lightmap the views draw (None when hidden or none).
    pub fn shown_lightmaps(&self) -> Option<&Lightmaps> {
        (!self.lightmaps.hidden && !self.lightmaps.maps.is_empty()).then_some(&self.lightmaps.maps)
    }
}

#[cfg(test)]
mod tests {
    use crate::scene::{EditScene, SceneTemplate};
    use rail_scene::NodeKind;

    #[test]
    fn a_saved_scene_bakes_its_static_meshes_and_shows_them() {
        let dir = std::env::temp_dir().join(format!("rail-editor-lightmap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let floor = s.add_node(root, crate::nodes::NewNode::MeshInstance3D(crate::nodes::Primitive::Plane)).unwrap();
        let lm = s.add_node(root, crate::nodes::NewNode::LightmapGI).unwrap();
        assert!(matches!(s.kind_of(lm), Some(NodeKind::Lightmap { .. })));
        assert!(s.start_lightmap_bake(rail_scene::lightmap::LightmapSettings { texel: 0.25, bounces: 0, quality: 0 }).is_err(), "not saved yet");
        s.save_as(dir.join("level.rscn")).unwrap();
        let n = s.start_lightmap_bake(rail_scene::lightmap::LightmapSettings { texel: 0.25, bounces: 0, quality: 0 }).unwrap();
        assert!(n >= 1);
        let start = std::time::Instant::now();
        while s.lightmaps.job.is_some() {
            s.poll_lightmaps();
            assert!(start.elapsed().as_secs() < 60, "the bake ends");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(s.lightmaps.status.starts_with("Baked"), "{}", s.lightmaps.status);
        assert!(dir.join("level.lightmap/lightmap.ron").exists() && dir.join("level.lightmap/page0.png").exists());
        assert!(s.shown_lightmaps().is_some_and(|m| m.of(floor).is_some()));
        // Moving the floor keeps it baked (the light is from before; bake
        // again); the scene file never gets the baked mesh.
        s.save().unwrap();
        let text = std::fs::read_to_string(dir.join("level.rscn")).unwrap();
        assert!(text.contains("LightmapGI(") && !text.contains("Baked"), "{text}");
        // Opened again: the files are loaded with it.
        let mut again = EditScene::open(dir.join("level.rscn"), &dir).unwrap();
        again.poll_lightmaps();
        let f2 = again.tree.iter().find(|(_, n)| matches!(n.kind, NodeKind::MeshInstance { .. })).map(|(id, _)| id).unwrap();
        assert!(again.shown_lightmaps().is_some_and(|m| m.of(f2).is_some()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
