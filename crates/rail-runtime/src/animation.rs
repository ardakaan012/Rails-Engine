//! Animator playback: clips from `.ranim` files and glTF models
//! move nodes (position, rotation, scale, visibility, color, light
//! intensity) and bones of skinned meshes, cross-fade, queue, and call
//! script functions at event keys.
//!
//! Track paths start at the animator's parent (`.` = the parent).
//! `Node:bone` is a bone of a MeshInstance3D showing a skinned glTF mesh;
//! a bare `bone` that names no node is a bone of the parent itself (how
//! clips from a `.glb` name their tracks);
//! the first time a clip moves one of its bones the node gets its own copy
//! of the mesh, deformed every frame.

use rail_assets::gltf::Model;
use rail_math::{Mat4, Quat, Vec3, Vec4};
use rail_render::anim::retarget_clip;
use rail_render::{skin_mesh, AnimGraph, Clip, GraphState, MeshHandle, MeshStore, Pose, RootMotion, TrackProp};
use rail_scene::{AnimGraphHandle, AnimLibHandle, MeshLibrary, NodeId, NodeKind, SceneTree, Transform};
use std::rc::Rc;
use std::sync::Arc;

struct Playing {
    clip: Arc<Clip>,
    /// The clip's name, for scripts (made once, when it starts).
    name: Rc<str>,
    time: f32,
}

struct AnimState {
    node: NodeId,
    lib: AnimLibHandle,
    cur: Option<Playing>,
    /// The clip being faded out, and fade (elapsed, total) seconds.
    prev: Option<Playing>,
    fade: (f32, f32),
    playing: bool,
    queue: Vec<String>,
}

struct Skin {
    node: NodeId,
    model: Arc<Model>,
    mesh: MeshHandle,
    pose: Pose,
    touched: bool,
    palette: Vec<Mat4>,
    /// Bone turns as they were before IK changed them (put back next frame,
    /// so IK starts from the animation, not from its own last result).
    ik_undo: Vec<(usize, Quat)>,
    /// Extra turn and scale per bone set by scripts (`set_bone_rotation`,
    /// `set_bone_scale`), added on top of the animation before IK.
    extra: Vec<(usize, Quat, Vec3)>,
    /// Bones as they were before `extra` changed them (put back next frame).
    extra_undo: Vec<(usize, rail_render::anim::Trs)>,
}

/// What a track resolves to this frame.
enum Target {
    Node(NodeId),
    Bone(usize, usize),
}

/// A running AnimationTree.
struct TreeRun {
    node: NodeId,
    graph: AnimGraphHandle,
    /// The tree it was built from (rebuilt when the file changes).
    source: Option<Arc<AnimGraph>>,
    state: Option<GraphState>,
    /// Parameters set by scripts (kept across rebuilds).
    params: Vec<(String, f32)>,
    pose: Vec<Option<Vec4>>,
    /// The parent's skeleton was given to the state (for Layer masks).
    skeleton_known: bool,
}

/// Root motion of one Animator or AnimationTree this update.
#[derive(Clone, Copy, Debug)]
pub struct RootMove {
    /// The Animator / AnimationTree.
    pub anim: NodeId,
    /// The node it animates (its parent: the model whose bone moved).
    pub model: NodeId,
    /// In the model's space.
    pub motion: RootMotion,
    /// The engine moves the character by it.
    pub apply: bool,
}

/// All Animators and AnimationTrees of a scene.
#[derive(Default)]
pub struct Animations {
    animators: Vec<AnimState>,
    trees: Vec<TreeRun>,
    skins: Vec<Skin>,
    /// BoneAttachment3D nodes found this frame (reused, no allocation).
    attachments: Vec<NodeId>,
    /// The scene has BoneAttachment3D nodes (so updates are needed even
    /// without Animators).
    has_attachments: bool,
    /// SkeletonIK3D nodes found this frame (reused).
    iks: Vec<NodeId>,
    has_ik: bool,
    /// Some skin has script turns / scales (`set_bone_extra`).
    has_extra: bool,
    /// Clips fitted to another skeleton: (clip, model, fitted clip).
    retargets: Vec<(Arc<Clip>, Arc<Model>, Arc<Clip>)>,
    /// Top-level state changes of AnimationTrees: (tree, new state).
    pub state_changes: Vec<(NodeId, Rc<str>)>,
    /// Events and endings of the last update: (node, function) calls and
    /// (animator, finished animation) signals.
    pub calls: Vec<(NodeId, Rc<str>)>,
    pub finished: Vec<(NodeId, Rc<str>)>,
    /// Root motion of the last update (Animators and trees with a root
    /// motion bone).
    pub root_moves: Vec<RootMove>,
}

impl Animations {
    /// Find the scene's Animators and start their autoplay clips.
    pub fn build(tree: &SceneTree, lib: &MeshLibrary) -> (Animations, Vec<String>) {
        let mut a = Animations { has_attachments: tree.iter().any(|(_, n)| matches!(n.kind, NodeKind::BoneAttachment { .. })), has_ik: tree.iter().any(|(_, n)| matches!(n.kind, NodeKind::BoneIK { .. })), ..Default::default() };
        let errors = a.add_missing(tree, lib);
        (a, errors)
    }

    /// Pick up Animators added since (spawned scenes). Returns
    /// problems with autoplay names.
    pub fn add_missing(&mut self, tree: &SceneTree, lib: &MeshLibrary) -> Vec<String> {
        let mut errors = Vec::new();
        self.animators.retain(|p| tree.contains(p.node));
        self.trees.retain(|t| tree.contains(t.node));
        for (id, node) in tree.iter() {
            let NodeKind::AnimationTree { graph, .. } = node.kind else { continue };
            if self.trees.iter().any(|t| t.node == id) {
                continue;
            }
            let mut run = TreeRun { node: id, graph, source: None, state: None, params: Vec::new(), pose: Vec::new(), skeleton_known: false };
            let model = model_above(tree, lib, &self.skins, id);
            if let Err(e) = run.rebuild(lib, model.as_ref()) {
                errors.push(format!("AnimationTree '{}': {e}", node.name.as_str()));
            }
            self.trees.push(run);
        }
        for (id, node) in tree.iter() {
            let NodeKind::Animator { library, autoplay, .. } = node.kind else { continue };
            if self.animators.iter().any(|p| p.node == id) {
                continue;
            }
            self.animators.push(AnimState { node: id, lib: library, cur: None, prev: None, fade: (0.0, 0.0), playing: false, queue: Vec::new() });
            if !autoplay.as_str().is_empty() {
                if let Err(e) = self.play(tree, lib, id, autoplay.as_str(), 0.0) {
                    errors.push(e);
                }
            }
        }
        errors
    }

    /// The Animator for `n`: `n` itself, or its first Animator child.
    fn animator_index(&self, tree: &SceneTree, n: NodeId) -> Option<usize> {
        let find = |id: NodeId| self.animators.iter().position(|p| p.node == id);
        if let Some(i) = find(n) {
            return Some(i);
        }
        tree.children(n).find_map(find)
    }

    fn animator_err(tree: &SceneTree, n: NodeId) -> String {
        let name = tree.get(n).map(|x| x.name.as_str().to_string()).unwrap_or_default();
        format!("'{name}' is not an Animator and has no Animator child")
    }

    /// Play `name` (cross-fading over `fade` seconds). Playing the clip that
    /// is already playing keeps it going.
    pub fn play(&mut self, tree: &SceneTree, lib: &MeshLibrary, n: NodeId, name: &str, fade: f32) -> Result<(), String> {
        let i = self.animator_index(tree, n).ok_or_else(|| Self::animator_err(tree, n))?;
        let p = &mut self.animators[i];
        let clips = lib.clips(p.lib);
        let clip = clips.iter().find(|c| c.name == name).cloned().ok_or_else(|| {
            let names: Vec<&str> = clips.iter().map(|c| c.name.as_str()).collect();
            if names.is_empty() {
                format!("play(\"{name}\"): this Animator has no animations; add .ranim or .glb files to it in the Inspector")
            } else {
                format!("play(\"{name}\"): no such animation (has: {})", names.join(", "))
            }
        })?;
        if p.playing && p.cur.as_ref().is_some_and(|c| c.clip.name == name) {
            return Ok(());
        }
        let clip = self.fit_clip(tree, lib, self.animators[i].node, clip);
        let p = &mut self.animators[i];
        p.queue.clear();
        p.prev = if fade > 0.0 { p.cur.take() } else { None };
        p.fade = (0.0, fade);
        p.cur = Some(Playing { name: clip.name.as_str().into(), clip, time: 0.0 });
        p.playing = true;
        Ok(())
    }

    /// Play `name` after the current animation (now, if nothing plays).
    pub fn queue(&mut self, tree: &SceneTree, lib: &MeshLibrary, n: NodeId, name: &str) -> Result<(), String> {
        let i = self.animator_index(tree, n).ok_or_else(|| Self::animator_err(tree, n))?;
        if !self.animators[i].playing {
            return self.play(tree, lib, n, name, 0.0);
        }
        if !lib.clips(self.animators[i].lib).iter().any(|c| c.name == name) {
            return Err(format!("queue(\"{name}\"): no such animation"));
        }
        self.animators[i].queue.push(name.to_string());
        Ok(())
    }

    /// Stop (the pose stays where it is).
    pub fn stop(&mut self, tree: &SceneTree, n: NodeId) -> Result<(), String> {
        let i = self.animator_index(tree, n).ok_or_else(|| Self::animator_err(tree, n))?;
        let p = &mut self.animators[i];
        p.playing = false;
        p.prev = None;
        p.queue.clear();
        Ok(())
    }

    fn tree_index(&self, tree: &SceneTree, n: NodeId) -> Option<usize> {
        let find = |id: NodeId| self.trees.iter().position(|t| t.node == id);
        find(n).or_else(|| tree.children(n).find_map(find))
    }

    fn tree_err(tree: &SceneTree, n: NodeId) -> String {
        let name = tree.get(n).map(|x| x.name.as_str().to_string()).unwrap_or_default();
        format!("'{name}' is not an AnimationTree and has no AnimationTree child")
    }

    /// Set a tree parameter (blend amounts, speeds, conditions: on > 0.5).
    pub fn set_param(&mut self, tree: &SceneTree, n: NodeId, name: &str, v: f32) -> Result<(), String> {
        let i = self.tree_index(tree, n).ok_or_else(|| Self::tree_err(tree, n))?;
        let t = &mut self.trees[i];
        match t.params.iter_mut().find(|p| p.0 == name) {
            Some(p) => p.1 = v,
            None => t.params.push((name.to_string(), v)),
        }
        if let Some(s) = &mut t.state {
            s.set_param(name, v);
        }
        Ok(())
    }

    /// Go to a state of the tree's state machine.
    pub fn travel(&mut self, tree: &SceneTree, n: NodeId, state: &str) -> Result<(), String> {
        let i = self.tree_index(tree, n).ok_or_else(|| Self::tree_err(tree, n))?;
        match &mut self.trees[i].state {
            Some(s) => {
                if s.travel(state) {
                    Ok(())
                } else {
                    Err(format!("travel(\"{state}\"): the tree has no such state"))
                }
            }
            None => Err("travel(): the AnimationTree has no working tree file".into()),
        }
    }

    /// Current top state of every AnimationTree.
    pub fn tree_states(&self) -> Vec<(NodeId, Rc<str>)> {
        self.trees.iter().filter_map(|t| Some((t.node, t.state.as_ref()?.state()?.into()))).collect()
    }

    /// Animators that are playing, into `out` (cleared first; no
    /// allocation once it has grown).
    pub fn playing_into(&self, out: &mut Vec<rail_script::v2::api::PlayingAnim>) {
        out.clear();
        for p in self.animators.iter().filter(|p| p.playing) {
            if let Some(c) = &p.cur {
                out.push(rail_script::v2::api::PlayingAnim { node: p.node, name: c.name.clone(), time: c.time, length: c.clip.length });
            }
        }
    }

    /// Jump to `t` seconds in the Animator's current animation (no fade).
    pub fn seek(&mut self, tree: &SceneTree, n: NodeId, t: f32) -> Result<(), String> {
        let i = self.animator_index(tree, n).ok_or_else(|| Self::animator_err(tree, n))?;
        let p = &mut self.animators[i];
        let c = p.cur.as_mut().ok_or("seek(): nothing is playing (play an animation first)")?;
        c.time = t.clamp(0.0, c.clip.length.max(0.0));
        p.prev = None;
        Ok(())
    }

    /// Set the Animator's speed (its `speed` property).
    pub fn set_speed(&mut self, tree: &mut SceneTree, n: NodeId, speed: f32) -> Result<(), String> {
        let i = self.animator_index(tree, n).ok_or_else(|| Self::animator_err(tree, n))?;
        let node = self.animators[i].node;
        if let Some(x) = tree.get_mut(node) {
            if let NodeKind::Animator { speed: s, .. } = &mut x.kind {
                *s = speed.max(0.0);
            }
        }
        Ok(())
    }

    /// Resolve `Node/Path` or `Node/Path:bone` from `root`.
    fn target(&mut self, tree: &mut SceneTree, lib: &MeshLibrary, meshes: &mut MeshStore, root: NodeId, path: &str) -> Option<Target> {
        let (node_path, bone) = match path.rsplit_once(':') {
            Some((p, b)) => (p, Some(b)),
            None => (path, None),
        };
        let (id, bone) = match (tree.get_node(root, if node_path.is_empty() { "." } else { node_path }), bone) {
            (Some(id), bone) => (id, bone),
            // glTF clips name only the bone: a bone of the animator's parent
            // (an Animator under the MeshInstance3D showing the model).
            (None, None) => (root, Some(path)),
            // Bone names with a colon ("mixamorig:Hips"): the whole path.
            (None, Some(_)) => (root, Some(path)),
        };
        let Some(bone) = bone else { return Some(Target::Node(id)) };
        let si = self.skin_index(tree, lib, meshes, id)?;
        let b = self.skins[si].model.skeleton.as_ref()?.find(bone)?;
        Some(Target::Bone(si, b))
    }

    /// The skin of a MeshInstance3D showing a skinned model; the first time,
    /// the node gets its own copy of the mesh to deform.
    fn skin_index(&mut self, tree: &mut SceneTree, lib: &MeshLibrary, meshes: &mut MeshStore, id: NodeId) -> Option<usize> {
        let si = match self.skins.iter().position(|s| s.node == id) {
            Some(i) => i,
            None => {
                let NodeKind::MeshInstance { mesh, tint, shading, material } = tree.get(id)?.kind else { return None };
                let model = lib.model_of(mesh)?;
                let sk = model.skeleton.as_ref()?;
                let mut rest = model.rest_mesh();
                // Keep the shared mesh's surfaces (their materials).
                if let Some(shared) = meshes.get(mesh) {
                    rest.surfaces.clone_from(&shared.surfaces);
                }
                let own = meshes.add(rest);
                if let Some(n) = tree.get_mut(id) {
                    n.kind = NodeKind::MeshInstance { mesh: own, tint, shading, material };
                }
                let pose = sk.rest_pose();
                self.skins.push(Skin { node: id, model, mesh: own, pose, touched: false, palette: Vec::new(), ik_undo: Vec::new(), extra: Vec::new(), extra_undo: Vec::new() });
                self.skins.len() - 1
            }
        };
        Some(si)
    }

    /// Advance every animator by `dt` and pose the scene. Fills `calls`
    /// (events) and `finished` (animations that ended).
    pub fn update(&mut self, dt: f32, tree: &mut SceneTree, lib: &MeshLibrary, meshes: &mut MeshStore) {
        self.calls.clear();
        self.finished.clear();
        self.root_moves.clear();
        self.animators.retain(|p| tree.contains(p.node));
        self.skins.retain(|s| tree.contains(s.node));
        for s in &mut self.skins {
            if !s.ik_undo.is_empty() {
                for (b, r) in s.ik_undo.drain(..) {
                    if let Some(l) = s.pose.local.get_mut(b) {
                        l.r = r;
                    }
                }
                s.touched = true;
            }
            for (b, t) in s.extra_undo.drain(..) {
                if let Some(l) = s.pose.local.get_mut(b) {
                    *l = t;
                }
            }
        }
        for s in &mut self.skins {
            s.touched = false;
        }
        for pi in 0..self.animators.len() {
            let node = self.animators[pi].node;
            let (speed, root_motion) = match tree.get(node).map(|n| n.kind) {
                Some(NodeKind::Animator { speed, root_motion, .. }) => (speed.max(0.0), root_motion),
                _ => (1.0, Default::default()),
            };
            let bone = root_motion.bone();
            let mut motion = RootMotion::default();
            let root = tree.get(node).and_then(|n| n.parent()).unwrap_or(node);
            // Advance.
            let mut events: Vec<(String, String)> = Vec::new();
            let mut next: Option<String> = None;
            {
                let p = &mut self.animators[pi];
                if p.playing {
                    if let Some(c) = &mut p.cur {
                        let len = c.clip.length.max(1e-4);
                        let (from, mut to) = (c.time, c.time + dt * speed);
                        let mut wrapped_from = None;
                        if to >= len {
                            if c.clip.looping {
                                wrapped_from = Some(from);
                                to %= len;
                            } else {
                                to = len;
                            }
                        }
                        match wrapped_from {
                            Some(f) => {
                                events.extend(c.clip.events_between(f, len).map(|e| (e.target.clone(), e.method.clone())));
                                events.extend(c.clip.events_between(-1.0, to).map(|e| (e.target.clone(), e.method.clone())));
                            }
                            None => {
                                let lo = if from == 0.0 { -1.0 } else { from };
                                events.extend(c.clip.events_between(lo, to).map(|e| (e.target.clone(), e.method.clone())));
                            }
                        }
                        if let Some(b) = bone {
                            let w = if p.prev.is_some() && p.fade.1 > 0.0 { (p.fade.0 / p.fade.1).clamp(0.0, 1.0) } else { 1.0 };
                            motion.add_weighted(c.clip.root_motion(b, from, to, wrapped_from.is_some()), w);
                        }
                        c.time = to;
                        if !c.clip.looping && to >= len && from < len {
                            self.finished.push((node, c.name.clone()));
                            if p.queue.is_empty() {
                                p.playing = false;
                            } else {
                                next = Some(p.queue.remove(0));
                            }
                        }
                    }
                    if let Some(prev) = &mut p.prev {
                        let len = prev.clip.length.max(1e-4);
                        let from = prev.time;
                        prev.time += dt * speed;
                        let wrapped = prev.clip.looping && prev.time >= len;
                        prev.time = if prev.clip.looping { prev.time % len } else { prev.time.min(len) };
                        if let Some(b) = bone {
                            let w = if p.fade.1 > 0.0 { 1.0 - (p.fade.0 / p.fade.1).clamp(0.0, 1.0) } else { 0.0 };
                            motion.add_weighted(prev.clip.root_motion(b, from, prev.time, wrapped), w);
                        }
                        p.fade.0 += dt * speed;
                        if p.fade.0 >= p.fade.1 {
                            p.prev = None;
                        }
                    }
                }
            }
            if let Some(n) = next {
                let found = lib.clips(self.animators[pi].lib).iter().find(|c| c.name == n).cloned();
                if let Some(clip) = found {
                    let clip = self.fit_clip(tree, lib, node, clip);
                    let p = &mut self.animators[pi];
                    p.cur = Some(Playing { name: clip.name.as_str().into(), clip, time: 0.0 });
                    p.playing = true;
                }
            }
            for (target, method) in events {
                if let Some(id) = tree.get_node(root, if target.is_empty() { "." } else { &target }) {
                    self.calls.push((id, method.into()));
                }
            }
            if bone.is_some() {
                self.root_moves.push(RootMove { anim: node, model: root, motion, apply: root_motion.apply });
            }
            self.apply_animator(pi, root, bone, tree, lib, meshes);
        }
        self.state_changes.clear();
        self.trees.retain(|t| tree.contains(t.node));
        for ti in 0..self.trees.len() {
            let node = self.trees[ti].node;
            let Some(NodeKind::AnimationTree { graph, active, root_motion }) = tree.get(node).map(|n| n.kind) else { continue };
            {
                let t = &mut self.trees[ti];
                // A different file, or the file changed: build it again.
                let changed = t.graph != graph || lib.graph(graph).map(|g| g.0).as_ref().map(Arc::as_ptr) != t.source.as_ref().map(Arc::as_ptr);
                if changed {
                    t.graph = graph;
                    let model = model_above(tree, lib, &self.skins, node);
                    let t = &mut self.trees[ti];
                    let _ = t.rebuild(lib, model.as_ref());
                }
            }
            if !active {
                continue;
            }
            let root = tree.get(node).and_then(|n| n.parent()).unwrap_or(node);
            if !self.trees[ti].skeleton_known {
                // Layer masks cover the bones below the listed ones.
                let model = match tree.get(root).map(|n| n.kind) {
                    Some(NodeKind::MeshInstance { mesh, .. }) => self.skins.iter().find(|s| s.node == root).map(|s| s.model.clone()).or_else(|| lib.model_of(mesh)),
                    _ => None,
                };
                if let (Some(sk), Some(st)) = (model.as_ref().and_then(|m| m.skeleton.as_ref()), &mut self.trees[ti].state) {
                    let bones: Vec<(String, Option<usize>)> = sk.bones.iter().map(|b| (b.name.clone(), b.parent)).collect();
                    st.set_skeleton(&bones);
                }
                self.trees[ti].skeleton_known = true;
            }
            let t = &mut self.trees[ti];
            let Some(state) = &mut t.state else { continue };
            state.set_root_bone(root_motion.bone());
            let out = state.update(dt, &mut t.pose);
            if root_motion.bone().is_some() {
                self.root_moves.push(RootMove { anim: node, model: root, motion: out.root_motion, apply: root_motion.apply });
            }
            let values: Vec<(String, TrackProp, Vec4)> = state.keys.keys.iter().zip(&t.pose).filter_map(|((target, prop), v)| Some((target.clone(), *prop, (*v)?))).collect();
            if let Some(s) = out.state_changed {
                self.state_changes.push((node, s.as_str().into()));
            }
            for (target, method) in out.events {
                if let Some(id) = tree.get_node(root, if target.is_empty() { "." } else { &target }) {
                    self.calls.push((id, method.into()));
                }
            }
            self.apply_values(root, values, tree, lib, meshes);
        }
        // Turns and scales from scripts, on top of the animation.
        for s in &mut self.skins {
            for &(b, r, sc) in &s.extra {
                let Some(l) = s.pose.local.get_mut(b) else { continue };
                s.extra_undo.push((b, *l));
                l.r = (r * l.r).normalize();
                l.s = Vec3::new(l.s.x * sc.x, l.s.y * sc.y, l.s.z * sc.z);
                s.touched = true;
            }
        }
        // IK after the animation: targets placed by bone attachments (a
        // rifle in the right hand) are where this frame's pose puts them.
        if self.has_ik {
            self.follow_bones(tree, lib);
            tree.update_transforms();
            self.apply_ik(tree, lib, meshes);
        }
        // Deform touched skinned meshes.
        for s in &mut self.skins {
            if !s.touched {
                continue;
            }
            let Some(sk) = s.model.skeleton.as_ref() else { continue };
            sk.palette(&s.pose, &mut s.palette);
            if let Some(m) = meshes.get_mut(s.mesh) {
                skin_mesh(&s.model.mesh, &s.palette, m);
            }
        }
        self.follow_bones(tree, lib);
    }

    /// A script's extra turn (`rot`) and/or scale of a bone of the skinned
    /// model `node` shows, kept until changed (identity / 1: removed).
    pub fn set_bone_extra(&mut self, tree: &mut SceneTree, lib: &MeshLibrary, meshes: &mut MeshStore, node: NodeId, bone: &str, rot: Option<Quat>, scale: Option<Vec3>) -> Result<(), String> {
        let si = self.skin_index(tree, lib, meshes, node).ok_or("this MeshInstance3D shows no skinned model")?;
        let sk = self.skins[si].model.skeleton.as_ref().ok_or("this MeshInstance3D shows no skinned model")?;
        let b = sk.find(bone).ok_or_else(|| format!("the model has no bone '{bone}'"))?;
        self.set_bone_extra_at(tree, lib, meshes, node, b, rot, scale)
    }

    /// `set_bone_extra` by the bone's index (nothing to look up).
    #[allow(clippy::too_many_arguments)]
    pub fn set_bone_extra_at(&mut self, tree: &mut SceneTree, lib: &MeshLibrary, meshes: &mut MeshStore, node: NodeId, b: usize, rot: Option<Quat>, scale: Option<Vec3>) -> Result<(), String> {
        let si = self.skin_index(tree, lib, meshes, node).ok_or("this MeshInstance3D shows no skinned model")?;
        let s = &mut self.skins[si];
        let sk = s.model.skeleton.as_ref().ok_or("this MeshInstance3D shows no skinned model")?;
        if b >= sk.bones.len() {
            return Err(format!("the model has no bone {b} (it has {})", sk.bones.len()));
        }
        if s.pose.local.len() < sk.bones.len() {
            s.pose = sk.rest_pose();
        }
        let i = match s.extra.iter().position(|e| e.0 == b) {
            Some(i) => i,
            None => {
                s.extra.push((b, Quat::IDENTITY, Vec3::ONE));
                s.extra.len() - 1
            }
        };
        if let Some(r) = rot {
            s.extra[i].1 = r.normalize();
        }
        if let Some(sc) = scale {
            s.extra[i].2 = sc;
        }
        let (_, r, sc) = s.extra[i];
        if (r.w.abs() > 0.999_999) && (sc - Vec3::ONE).length() < 1e-6 {
            s.extra.remove(i);
        }
        self.has_extra = self.skins.iter().any(|s| !s.extra.is_empty());
        Ok(())
    }

    /// The skinned model `node` shows and each bone's place in model
    /// space now (rest pose if nothing moved it yet).
    pub fn bone_globals(&mut self, tree: &mut SceneTree, lib: &MeshLibrary, meshes: &mut MeshStore, node: NodeId) -> Option<(Arc<Model>, Vec<Mat4>)> {
        let si = self.skin_index(tree, lib, meshes, node)?;
        let s = &self.skins[si];
        let sk = s.model.skeleton.as_ref()?;
        Some((s.model.clone(), (0..sk.bones.len()).map(|i| sk.global_of(&s.pose, i)).collect()))
    }

    /// The part of the skinned model `node` that `bone` and the bones below
    /// it move, as it is posed now (model space, no bone weights).
    pub fn part_mesh(&mut self, tree: &mut SceneTree, lib: &MeshLibrary, meshes: &mut MeshStore, node: NodeId, bone: usize) -> Option<rail_render::Mesh> {
        let si = self.skin_index(tree, lib, meshes, node)?;
        let s = &self.skins[si];
        let sk = s.model.skeleton.as_ref()?;
        if bone >= sk.bones.len() {
            return None;
        }
        let posed = meshes.get(s.mesh)?;
        rail_render::anim::split_part(posed, &s.model.mesh.skin, &sk.branch(bone))
    }

    /// Each bone's world matrix now into `world` (by index) and, the first
    /// time, their names into `names`; reuses both buffers. False when
    /// `node` shows no skinned model.
    pub fn bone_world_into(&mut self, tree: &mut SceneTree, lib: &MeshLibrary, meshes: &mut MeshStore, node: NodeId, world: &mut Vec<Mat4>, names: &mut Vec<Rc<str>>) -> bool {
        let Some(si) = self.skin_index(tree, lib, meshes, node) else { return false };
        let Some(g) = tree.global(node) else { return false };
        let s = &self.skins[si];
        let Some(sk) = s.model.skeleton.as_ref() else { return false };
        if names.len() != sk.bones.len() {
            names.clear();
            names.extend(sk.bones.iter().map(|b| Rc::from(b.name.as_str())));
        }
        world.clear();
        for (i, b) in sk.bones.iter().enumerate() {
            let local = s.pose.local.get(i).unwrap_or(&b.rest).to_mat4();
            let m = match b.parent {
                Some(p) if p < i => world[p] * local,
                _ => b.pre * local,
            };
            world.push(m);
        }
        for m in world.iter_mut() {
            *m = g * *m;
        }
        true
    }

    /// Put bones where `globals` says (model space; others keep their turn
    /// relative to their parent, so they come along), skin the mesh and
    /// move the BoneAttachment3D nodes. For ragdolls.
    pub fn set_bone_globals(&mut self, tree: &mut SceneTree, lib: &MeshLibrary, meshes: &mut MeshStore, node: NodeId, globals: &[(usize, Mat4)]) {
        let Some(si) = self.skin_index(tree, lib, meshes, node) else { return };
        let s = &mut self.skins[si];
        let Some(sk) = s.model.skeleton.as_ref() else { return };
        if s.pose.local.len() < sk.bones.len() {
            s.pose = sk.rest_pose();
        }
        let n = sk.bones.len();
        let mut g: Vec<Mat4> = Vec::with_capacity(n);
        for i in 0..n {
            let b = &sk.bones[i];
            let parent = match b.parent {
                Some(p) if p < i => g[p],
                _ => b.pre,
            };
            match globals.iter().find(|x| x.0 == i) {
                Some((_, m)) => {
                    let (t, r, sc) = (parent.inverse() * *m).to_trs();
                    s.pose.local[i] = rail_render::anim::Trs { t, r: r.normalize(), s: sc };
                    g.push(*m);
                }
                None => g.push(parent * s.pose.local[i].to_mat4()),
            }
        }
        s.touched = true;
        sk.palette(&s.pose, &mut s.palette);
        if let Some(m) = meshes.get_mut(s.mesh) {
            skin_mesh(&s.model.mesh, &s.palette, m);
        }
        self.follow_bones(tree, lib);
    }

    /// Turn the bones of every SkeletonIK3D so its tip reaches its target.
    fn apply_ik(&mut self, tree: &mut SceneTree, lib: &MeshLibrary, meshes: &mut MeshStore) {
        self.iks.clear();
        self.iks.extend(tree.ordered().iter().copied().filter(|&id| matches!(tree.get(id).map(|n| n.kind), Some(NodeKind::BoneIK { .. }))));
        for i in 0..self.iks.len() {
            let id = self.iks[i];
            let Some(node) = tree.get(id) else { continue };
            let NodeKind::BoneIK { ik } = node.kind else { continue };
            if !node.visible_in_tree() || ik.influence <= 0.0 {
                continue;
            }
            let Some(parent) = node.parent() else { continue };
            let Some(si) = self.skin_index(tree, lib, meshes, parent) else { continue };
            let skin = &mut self.skins[si];
            let Some(sk) = skin.model.skeleton.as_ref() else { continue };
            let Some(tip) = sk.find(ik.tip.as_str()) else { continue };
            let mut b = Some(tip);
            for _ in 0..3 {
                let Some(i) = b else { break };
                if let Some(l) = skin.pose.local.get(i) {
                    if !skin.ik_undo.iter().any(|(x, _)| *x == i) {
                        skin.ik_undo.push((i, l.r));
                    }
                }
                b = sk.bones[i].parent;
            }
            let Some(target) = tree.get_node(id, ik.target.as_str()).and_then(|t| tree.global(t)) else { continue };
            let Some(mesh) = tree.global(parent) else { continue };
            let to_model = mesh.inverse();
            let t = to_model * target;
            let pole = (!ik.pole.as_str().is_empty()).then(|| tree.get_node(id, ik.pole.as_str()).and_then(|p| tree.global(p))).flatten().map(|p| (to_model * p).transform_point(Vec3::ZERO));
            let rot = ik.use_target_rotation.then(|| rail_render::anim::rotation_of(&t));
            if sk.two_bone_ik(&mut skin.pose, tip, t.transform_point(Vec3::ZERO), pole, rot, ik.influence) {
                skin.touched = true;
            }
        }
    }

    /// `clip` fitted to the skeleton of the model the Animator `anim` moves
    /// (its parent), when it was made for another one (made once).
    fn fit_clip(&mut self, tree: &SceneTree, lib: &MeshLibrary, anim: NodeId, clip: Arc<Clip>) -> Arc<Clip> {
        let Some(src) = clip.source.clone() else { return clip };
        let Some(model) = model_above(tree, lib, &self.skins, anim) else { return clip };
        if let Some((_, _, f)) = self.retargets.iter().find(|(c, m, _)| Arc::ptr_eq(c, &clip) && Arc::ptr_eq(m, &model)) {
            return f.clone();
        }
        let Some(dst) = model.skeleton.as_ref() else { return clip };
        let fitted = retarget_clip(&clip, &src, dst).map(Arc::new).unwrap_or_else(|| clip.clone());
        self.retargets.push((clip, model, fitted.clone()));
        fitted
    }

    /// Put every BoneAttachment3D on its bone: the current pose of the
    /// skinned model its parent MeshInstance3D shows (the rest pose if no
    /// animation has moved it yet). Call `update_transforms` after.
    pub fn follow_bones(&mut self, tree: &mut SceneTree, lib: &MeshLibrary) {
        self.attachments.clear();
        self.attachments.extend(tree.ordered().iter().copied().filter(|&id| matches!(tree.get(id).map(|n| n.kind), Some(NodeKind::BoneAttachment { .. }))));
        for i in 0..self.attachments.len() {
            let id = self.attachments[i];
            let Some(node) = tree.get(id) else { continue };
            let NodeKind::BoneAttachment { bone } = node.kind else { continue };
            let Some(parent) = node.parent() else { continue };
            let Some(NodeKind::MeshInstance { mesh, .. }) = tree.get(parent).map(|n| n.kind) else { continue };
            let m = match self.skins.iter().find(|s| s.node == parent) {
                Some(s) => {
                    let Some(sk) = s.model.skeleton.as_ref() else { continue };
                    let Some(b) = sk.find(bone.as_str()) else { continue };
                    sk.global_of(&s.pose, b)
                }
                None => {
                    let Some(model) = lib.model_of(mesh) else { continue };
                    let Some(sk) = model.skeleton.as_ref() else { continue };
                    let Some(b) = sk.find(bone.as_str()) else { continue };
                    sk.global_of(&Pose::default(), b)
                }
            };
            tree.set_local(id, Transform::from_mat4(&m));
        }
    }

    /// Write one animator's current values (blended with the fading clip).
    fn apply_animator(&mut self, pi: usize, root: NodeId, bone: Option<&str>, tree: &mut SceneTree, lib: &MeshLibrary, meshes: &mut MeshStore) {
        let p = &self.animators[pi];
        let Some(cur) = &p.cur else { return };
        let (cur_clip, cur_t) = (cur.clip.clone(), cur.time);
        let prev = p.prev.as_ref().map(|x| (x.clip.clone(), x.time));
        let w = if p.fade.1 > 0.0 { (p.fade.0 / p.fade.1).clamp(0.0, 1.0) } else { 1.0 };
        let mut values: Vec<(String, TrackProp, Vec4)> = Vec::new();
        // The root-motion bone stays in place (its motion moves the character).
        let sample = |t: &rail_render::Track, at: f32| if bone.is_some_and(|b| b == t.target) { t.sample_in_place(at) } else { t.sample(at) };
        for t in &cur_clip.tracks {
            let Some(v1) = sample(t, cur_t) else { continue };
            let v = match prev.as_ref().and_then(|(c, pt)| c.tracks.iter().find(|x| x.target == t.target && x.prop == t.prop).and_then(|x| sample(x, *pt))) {
                Some(v0) => blend(t.prop, v0, v1, w),
                None => v1,
            };
            values.push((t.target.clone(), t.prop, v));
        }
        // Tracks only the fading clip has keep its values until it is gone.
        if let Some((c, pt)) = &prev {
            for t in &c.tracks {
                if !cur_clip.tracks.iter().any(|x| x.target == t.target && x.prop == t.prop) {
                    if let Some(v) = sample(t, *pt) {
                        values.push((t.target.clone(), t.prop, v));
                    }
                }
            }
        }
        self.apply_values(root, values, tree, lib, meshes);
    }

    /// Write (target, property, value) triples to nodes and bones.
    fn apply_values(&mut self, root: NodeId, values: Vec<(String, TrackProp, Vec4)>, tree: &mut SceneTree, lib: &MeshLibrary, meshes: &mut MeshStore) {
        for (target, prop, v) in values {
            match self.target(tree, lib, meshes, root, &target) {
                Some(Target::Node(id)) => apply_node(tree, id, prop, v),
                Some(Target::Bone(si, b)) => {
                    let s = &mut self.skins[si];
                    if !s.touched {
                        // Bones without tracks rest.
                        if let Some(sk) = s.model.skeleton.as_ref() {
                            s.pose = sk.rest_pose();
                        }
                        s.touched = true;
                    }
                    if let Some(l) = s.pose.local.get_mut(b) {
                        match prop {
                            TrackProp::Position => l.t = Vec3::new(v.x, v.y, v.z),
                            TrackProp::Rotation => l.r = Quat::new(v.x, v.y, v.z, v.w).normalize(),
                            TrackProp::Scale => l.s = Vec3::new(v.x, v.y, v.z),
                            _ => {}
                        }
                    }
                }
                None => {}
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.animators.is_empty() && self.trees.is_empty() && !self.has_attachments && !self.has_ik && !self.has_extra
    }
}

impl TreeRun {
    /// (Re)build from the library's current tree file; keeps parameters.
    fn rebuild(&mut self, lib: &MeshLibrary, model: Option<&Arc<Model>>) -> Result<(), String> {
        self.state = None;
        self.source = None;
        self.skeleton_known = false;
        let Some((g, clips)) = lib.graph(self.graph) else { return Err("no tree file (set Tree in the Inspector)".into()) };
        self.source = Some(g.clone());
        let clips = lib.clips(clips);
        // Clips made for another skeleton, fitted to the model's.
        let fitted: Vec<Arc<Clip>>;
        let clips = match model.and_then(|m| m.skeleton.as_ref()) {
            Some(dst) if clips.iter().any(|c| c.source.is_some()) => {
                fitted = clips.iter().map(|c| c.source.as_ref().and_then(|src| retarget_clip(c, src, dst)).map(Arc::new).unwrap_or_else(|| c.clone())).collect();
                &fitted[..]
            }
            _ => clips,
        };
        let mut st = GraphState::new(&g, clips)?;
        for (k, v) in &self.params {
            st.set_param(k, *v);
        }
        self.state = Some(st);
        Ok(())
    }
}

fn blend(prop: TrackProp, a: Vec4, b: Vec4, w: f32) -> Vec4 {
    match prop {
        TrackProp::Rotation => {
            let q = Quat::new(a.x, a.y, a.z, a.w).slerp(Quat::new(b.x, b.y, b.z, b.w), w);
            Vec4::new(q.x, q.y, q.z, q.w)
        }
        TrackProp::Visible => {
            if w < 0.5 {
                a
            } else {
                b
            }
        }
        _ => a.lerp(b, w),
    }
}

fn apply_node(tree: &mut SceneTree, id: NodeId, prop: TrackProp, v: Vec4) {
    let v3 = Vec3::new(v.x, v.y, v.z);
    match prop {
        TrackProp::Position | TrackProp::Rotation | TrackProp::Scale => {
            let Some(mut t) = tree.local(id) else { return };
            match prop {
                TrackProp::Position => t.pos = v3,
                TrackProp::Rotation => t.rot = Quat::new(v.x, v.y, v.z, v.w).normalize(),
                _ => t.scale = v3,
            }
            tree.set_local(id, t);
        }
        TrackProp::Visible => tree.set_visible(id, v.x > 0.5),
        TrackProp::Color | TrackProp::Intensity => {
            let Some(n) = tree.get_mut(id) else { return };
            n.kind = match (n.kind, prop) {
                (NodeKind::MeshInstance { mesh, shading, material, .. }, TrackProp::Color) => NodeKind::MeshInstance { mesh, tint: v3, shading, material },
                (NodeKind::Sprite2D { texture, size, sheet, .. }, TrackProp::Color) => NodeKind::Sprite2D { texture, size, color: v3, sheet },
                        (NodeKind::AnimatedSprite2D { texture, size, sheet, frames, playback, .. }, TrackProp::Color) => NodeKind::AnimatedSprite2D { texture, size, color: v3, sheet, frames, playback },
                (NodeKind::Light { intensity, range, shadow, .. }, TrackProp::Color) => NodeKind::Light { color: v3, intensity, range, shadow },
                (NodeKind::Light { color, range, shadow, .. }, TrackProp::Intensity) => NodeKind::Light { color, intensity: v.x.max(0.0), range, shadow },
                (k, _) => k,
            };
        }
    }
}

/// The skinned model shown by the parent of `n` (an Animator or tree).
fn model_above(tree: &SceneTree, lib: &MeshLibrary, skins: &[Skin], n: NodeId) -> Option<Arc<Model>> {
    let parent = tree.get(n)?.parent()?;
    if let Some(s) = skins.iter().find(|s| s.node == parent) {
        return Some(s.model.clone());
    }
    let NodeKind::MeshInstance { mesh, .. } = tree.get(parent)?.kind else { return None };
    lib.model_of(mesh)
}
