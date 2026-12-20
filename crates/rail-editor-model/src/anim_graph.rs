//! The animation tree editor's logic: an `.rtree` file being edited, its
//! state machines (states, transitions, layout), the content of a state
//! (a clip or a blend of clips), undo, and a live preview on the scene.

use crate::scene::EditScene;
use crate::timeline;
use rail_math::{Vec2, Vec4};
use rail_render::{AnimGraph, BlendNode, GraphState, StateMachine, Transition};
use rail_scene::animation::{graph_to_ron, parse_graph};
use rail_scene::NodeId;
use std::path::Path;

/// What is selected in the graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sel {
    None,
    State(usize),
    Transition(usize),
}

/// Kinds of state content the editor can make.
pub const KINDS: [&str; 8] = ["Clip", "Blend1D", "Blend2D", "Blend2", "Add", "TimeScale", "Layer", "StateMachine"];

pub fn kind_name(n: &BlendNode) -> &'static str {
    match n {
        BlendNode::Clip { .. } => "Clip",
        BlendNode::Blend1D { .. } => "Blend1D",
        BlendNode::Blend2D { .. } => "Blend2D",
        BlendNode::Blend2 { .. } => "Blend2",
        BlendNode::Add { .. } => "Add",
        BlendNode::TimeScale { .. } => "TimeScale",
        BlendNode::Layer { .. } => "Layer",
        BlendNode::StateMachine(_) => "StateMachine",
    }
}

fn clip(name: &str) -> BlendNode {
    BlendNode::Clip { name: name.to_string(), speed: 1.0 }
}

/// New content of kind `kind`, using the first clips of `clips`.
pub fn default_node(kind: &str, clips: &[String]) -> BlendNode {
    let c = |i: usize| clips.get(i).or(clips.first()).cloned().unwrap_or_else(|| "idle".into());
    match kind {
        "Blend1D" => BlendNode::Blend1D { param: "speed".into(), points: vec![(0.0, clip(&c(0))), (1.0, clip(&c(1)))], sync: true },
        "Blend2D" => BlendNode::Blend2D { x: "move_x".into(), y: "move_y".into(), points: vec![(Vec2::new(0.0, 0.0), clip(&c(0))), (Vec2::new(0.0, 1.0), clip(&c(1)))], sync: true },
        "Blend2" => BlendNode::Blend2 { param: "blend".into(), a: Box::new(clip(&c(0))), b: Box::new(clip(&c(1))) },
        "Add" => BlendNode::Add { param: "amount".into(), base: Box::new(clip(&c(0))), add: Box::new(clip(&c(1))) },
        "TimeScale" => BlendNode::TimeScale { param: "rate".into(), input: Box::new(clip(&c(0))) },
        "Layer" => BlendNode::Layer { param: "aim".into(), base: Box::new(clip(&c(0))), layer: Box::new(clip(&c(1))), bones: vec!["Spine".into()] },
        "StateMachine" => BlendNode::StateMachine(Box::new(StateMachine { states: vec![("idle".into(), clip(&c(0)))], start: 0, transitions: Vec::new(), positions: vec![Vec2::new(0.0, 0.0)] })),
        _ => clip(&c(0)),
    }
}

/// A short description of a transition: "jumping · 0.2 s", "at end".
pub fn transition_label(t: &Transition) -> String {
    let mut parts = Vec::new();
    if let Some(c) = &t.condition {
        parts.push(c.clone());
    }
    if t.at_end {
        parts.push("at end".into());
    }
    if parts.is_empty() {
        parts.push("travel".into());
    }
    if t.fade > 0.0 {
        parts.push(format!("{} s", t.fade));
    }
    parts.join(" · ")
}

/// One `.rtree` file open in the editor.
pub struct GraphEdit {
    pub rel: String,
    pub graph: AnimGraph,
    saved: AnimGraph,
    undo: Vec<AnimGraph>,
    redo: Vec<AnimGraph>,
    /// Nested state machines entered: state indices from the top.
    pub path: Vec<usize>,
    pub selected: Sel,
}

impl GraphEdit {
    pub fn open(base: &Path, rel: &str) -> Result<GraphEdit, String> {
        let src = std::fs::read_to_string(base.join(rel)).map_err(|e| format!("{rel}: {e}"))?;
        let graph = parse_graph(&src).map_err(|e| format!("{rel}: {e}"))?;
        let mut g = GraphEdit { rel: rel.to_string(), saved: graph.clone(), graph, undo: Vec::new(), redo: Vec::new(), path: Vec::new(), selected: Sel::None };
        g.layout();
        g.saved = g.graph.clone();
        Ok(g)
    }

    pub fn dirty(&self) -> bool {
        self.graph != self.saved
    }

    pub fn save(&mut self, base: &Path) -> Result<(), String> {
        std::fs::write(base.join(&self.rel), graph_to_ron(&self.graph)).map_err(|e| format!("{}: {e}", self.rel))?;
        self.saved = self.graph.clone();
        Ok(())
    }

    pub fn revert(&mut self) {
        self.checkpoint();
        self.graph = self.saved.clone();
        self.fix_path();
    }

    pub fn checkpoint(&mut self) {
        self.undo.push(self.graph.clone());
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(g) = self.undo.pop() else { return false };
        self.redo.push(std::mem::replace(&mut self.graph, g));
        self.fix_path();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(g) = self.redo.pop() else { return false };
        self.undo.push(std::mem::replace(&mut self.graph, g));
        self.fix_path();
        true
    }

    /// Leave nested machines that no longer exist; drop stale selections.
    fn fix_path(&mut self) {
        while !self.path.is_empty() && self.sm().is_none() {
            self.path.pop();
        }
        let n = self.sm().map(|s| (s.states.len(), s.transitions.len())).unwrap_or((0, 0));
        self.selected = match self.selected {
            Sel::State(i) if i < n.0 => Sel::State(i),
            Sel::Transition(i) if i < n.1 => Sel::Transition(i),
            _ => Sel::None,
        };
    }

    /// The state machine being shown (None: the tree's root is not one).
    pub fn sm(&self) -> Option<&StateMachine> {
        let mut node = &self.graph.root;
        for &i in &self.path {
            let BlendNode::StateMachine(sm) = node else { return None };
            node = &sm.states.get(i)?.1;
        }
        match node {
            BlendNode::StateMachine(sm) => Some(sm),
            _ => None,
        }
    }

    pub fn sm_mut(&mut self) -> Option<&mut StateMachine> {
        let mut node = &mut self.graph.root;
        for &i in &self.path {
            let BlendNode::StateMachine(sm) = node else { return None };
            node = &mut sm.states.get_mut(i)?.1;
        }
        match node {
            BlendNode::StateMachine(sm) => Some(sm),
            _ => None,
        }
    }

    /// Names of the machines from the top down to the shown one.
    pub fn breadcrumbs(&self) -> Vec<String> {
        let mut out = vec!["root".to_string()];
        let mut node = &self.graph.root;
        for &i in &self.path {
            let BlendNode::StateMachine(sm) = node else { break };
            let Some((name, n)) = sm.states.get(i) else { break };
            out.push(name.clone());
            node = n;
        }
        out
    }

    /// Make the tree's root a state machine (wrapping what it was).
    pub fn root_to_state_machine(&mut self) {
        if matches!(self.graph.root, BlendNode::StateMachine(_)) {
            return;
        }
        self.checkpoint();
        let old = std::mem::replace(&mut self.graph.root, clip("idle"));
        self.graph.root = BlendNode::StateMachine(Box::new(StateMachine { states: vec![("start".into(), old)], start: 0, transitions: Vec::new(), positions: vec![Vec2::new(0.0, 0.0)] }));
        self.path.clear();
    }

    /// Give every state in every machine a position (a grid for new ones).
    pub fn layout(&mut self) {
        fn place(node: &mut BlendNode) {
            let BlendNode::StateMachine(sm) = node else { return };
            sm.positions.resize(sm.states.len(), Vec2::new(f32::NAN, f32::NAN));
            for i in 0..sm.states.len() {
                if !(sm.positions[i].x.is_finite() && sm.positions[i].y.is_finite()) {
                    sm.positions[i] = Vec2::new((i % 4) as f32 * 220.0, (i / 4) as f32 * 120.0);
                }
            }
            for s in &mut sm.states {
                place(&mut s.1);
            }
        }
        place(&mut self.graph.root);
    }

    fn free_name(sm: &StateMachine, base: &str) -> String {
        let base = if base.trim().is_empty() { "state" } else { base.trim() };
        if !sm.states.iter().any(|s| s.0 == base) {
            return base.to_string();
        }
        (2..).map(|i| format!("{base}{i}")).find(|n| !sm.states.iter().any(|s| s.0 == *n)).expect("unbounded")
    }

    /// Add a state at `pos` (name made unique). Returns its index.
    pub fn add_state(&mut self, name: &str, node: BlendNode, pos: Vec2) -> Option<usize> {
        self.sm()?;
        self.checkpoint();
        let sm = self.sm_mut()?;
        let name = Self::free_name(sm, name);
        sm.states.push((name, node));
        sm.positions.resize(sm.states.len() - 1, Vec2::ZERO);
        sm.positions.push(pos);
        let i = sm.states.len() - 1;
        self.selected = Sel::State(i);
        Some(i)
    }

    pub fn rename_state(&mut self, i: usize, name: &str) -> Result<(), String> {
        let name = name.trim();
        let sm = self.sm().ok_or("no state machine")?;
        if name.is_empty() {
            return Err("a state needs a name".into());
        }
        if sm.states.iter().enumerate().any(|(j, s)| j != i && s.0 == name) {
            return Err(format!("there is already a state '{name}'"));
        }
        if sm.states.get(i).is_some_and(|s| s.0 == name) {
            return Ok(());
        }
        self.checkpoint();
        if let Some(s) = self.sm_mut().and_then(|sm| sm.states.get_mut(i)) {
            s.0 = name.to_string();
        }
        Ok(())
    }

    /// Remove a state and its transitions (the last state stays).
    pub fn remove_state(&mut self, i: usize) {
        if self.sm().is_none_or(|sm| sm.states.len() <= 1 || i >= sm.states.len()) {
            return;
        }
        self.checkpoint();
        let Some(sm) = self.sm_mut() else { return };
        sm.states.remove(i);
        if i < sm.positions.len() {
            sm.positions.remove(i);
        }
        sm.transitions.retain(|t| t.to != i && t.from != Some(i));
        for t in &mut sm.transitions {
            if t.to > i {
                t.to -= 1;
            }
            if let Some(f) = &mut t.from {
                if *f > i {
                    *f -= 1;
                }
            }
        }
        if sm.start == i {
            sm.start = 0;
        } else if sm.start > i {
            sm.start -= 1;
        }
        self.selected = Sel::None;
    }

    pub fn set_start(&mut self, i: usize) {
        if self.sm().is_some_and(|sm| i < sm.states.len() && sm.start != i) {
            self.checkpoint();
            if let Some(sm) = self.sm_mut() {
                sm.start = i;
            }
        }
    }

    /// Move a state's box (no checkpoint: call it when the drag starts).
    pub fn move_state(&mut self, i: usize, pos: Vec2) {
        if let Some(p) = self.sm_mut().and_then(|sm| sm.positions.get_mut(i)) {
            *p = pos;
        }
    }

    /// Add a transition (`from` None = from any state). An existing one
    /// between the same states is returned instead.
    pub fn add_transition(&mut self, from: Option<usize>, to: usize) -> Option<usize> {
        let sm = self.sm()?;
        if to >= sm.states.len() || from.is_some_and(|f| f >= sm.states.len() || f == to) {
            return None;
        }
        if let Some(i) = sm.transitions.iter().position(|t| t.from == from && t.to == to) {
            self.selected = Sel::Transition(i);
            return Some(i);
        }
        self.checkpoint();
        let sm = self.sm_mut()?;
        sm.transitions.push(Transition { from, to, fade: 0.2, condition: None, at_end: false });
        let i = sm.transitions.len() - 1;
        self.selected = Sel::Transition(i);
        Some(i)
    }

    pub fn remove_transition(&mut self, i: usize) {
        if self.sm().is_some_and(|sm| i < sm.transitions.len()) {
            self.checkpoint();
            if let Some(sm) = self.sm_mut() {
                sm.transitions.remove(i);
            }
            self.selected = Sel::None;
        }
    }

    /// Change a transition (no checkpoint: call it when editing starts).
    pub fn set_transition(&mut self, i: usize, t: Transition) {
        if let Some(x) = self.sm_mut().and_then(|sm| sm.transitions.get_mut(i)) {
            *x = t;
        }
    }

    /// Replace a state's content (no checkpoint).
    pub fn set_state_node(&mut self, i: usize, node: BlendNode) {
        let mut node = node;
        if let BlendNode::StateMachine(sm) = &mut node {
            sm.positions.resize(sm.states.len(), Vec2::ZERO);
        }
        if let Some(s) = self.sm_mut().and_then(|sm| sm.states.get_mut(i)) {
            s.1 = node;
        }
    }

    /// Open a state that is a state machine.
    pub fn enter(&mut self, i: usize) -> bool {
        if self.sm().and_then(|sm| sm.states.get(i)).is_some_and(|s| matches!(s.1, BlendNode::StateMachine(_))) {
            self.path.push(i);
            self.selected = Sel::None;
            return true;
        }
        false
    }

    /// Back up `levels` machines.
    pub fn leave(&mut self, levels: usize) {
        for _ in 0..levels {
            if let Some(i) = self.path.pop() {
                self.selected = Sel::State(i);
            }
        }
    }

    /// Every parameter the tree reads.
    pub fn params(&self) -> Vec<String> {
        let mut v = Vec::new();
        self.graph.root.params(&mut v);
        v
    }
}

/// The tree running on the scene while the editor shows it.
pub struct GraphPreview {
    pub state: GraphState,
    pose: Vec<Option<Vec4>>,
    /// Graph it was built from (rebuilt when the edit changes).
    built: AnimGraph,
}

impl GraphPreview {
    /// Build a preview of `graph` with clips from its animation files.
    pub fn new(scene: &mut EditScene, graph: &AnimGraph) -> Result<GraphPreview, String> {
        let lib = scene.lib.anim_library(&graph.animations)?;
        let state = GraphState::new(graph, scene.lib.clips(lib))?;
        Ok(GraphPreview { state, pose: Vec::new(), built: graph.clone() })
    }

    /// Is this preview of an older version of `graph`?
    pub fn stale(&self, graph: &AnimGraph) -> bool {
        self.built != *graph
    }

    /// Advance `dt` and show the result on nodes under `root` (bones are
    /// left out). Returns the top state's name.
    pub fn step(&mut self, dt: f32, scene: &mut EditScene, root: NodeId) -> Option<String> {
        self.state.update(dt, &mut self.pose);
        let values: Vec<_> = self
            .state
            .keys
            .keys
            .iter()
            .zip(&self.pose)
            .filter(|((t, _), _)| !t.contains(':'))
            .filter_map(|((t, p), v)| Some((timeline::resolve(scene, root, t)?, *p, (*v)?)))
            .collect();
        scene.preview_values(&values);
        self.state.state().map(str::to_string)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nodes::NewNode;
    use crate::{Primitive, SceneTemplate};
    use rail_math::Vec3;

    #[test]
    fn states_transitions_and_nesting() {
        let dir = std::env::temp_dir().join(format!("rail-graph-edit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let rel = s.create_anim_tree("hero").unwrap();
        let mut g = GraphEdit::open(&dir, &rel).unwrap();
        assert!(!g.dirty(), "layout of a new file is not a change");
        assert_eq!(g.sm().unwrap().positions.len(), 1);
        let clips = vec!["idle".to_string(), "walk".to_string(), "jump".to_string()];
        let walk = g.add_state("walk", default_node("Blend1D", &clips), Vec2::new(200.0, 0.0)).unwrap();
        let again = g.add_state("walk", default_node("Clip", &clips), Vec2::new(0.0, 100.0)).unwrap();
        assert_eq!(g.sm().unwrap().states[again].0, "walk2", "names stay unique");
        assert!(g.rename_state(again, "walk").is_err());
        g.rename_state(again, "jump").unwrap();
        let t = g.add_transition(Some(0), walk).unwrap();
        assert_eq!(g.add_transition(Some(0), walk), Some(t), "no duplicate");
        assert_eq!(g.add_transition(Some(1), 1), None, "not to itself");
        let any = g.add_transition(None, again).unwrap();
        g.add_transition(Some(again), 0).unwrap();
        let mut tr = g.sm().unwrap().transitions[t].clone();
        tr.condition = Some("moving".into());
        g.checkpoint();
        g.set_transition(t, tr);
        assert_eq!(transition_label(&g.sm().unwrap().transitions[t]), "moving · 0.2 s");
        assert_eq!(transition_label(&g.sm().unwrap().transitions[any]), "travel · 0.2 s");
        g.set_start(walk);
        // Removing a state fixes the transitions and start.
        g.remove_state(0);
        let sm = g.sm().unwrap();
        assert_eq!(sm.states.iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["walk", "jump"]);
        assert_eq!(sm.start, 0);
        assert_eq!(sm.transitions.len(), 1);
        assert_eq!((sm.transitions[0].from, sm.transitions[0].to), (None, 1));
        assert!(g.undo());
        assert_eq!(g.sm().unwrap().states.len(), 3);
        assert!(g.redo());
        // Nested machine: enter, edit, leave.
        g.checkpoint();
        g.set_state_node(1, default_node("StateMachine", &clips));
        assert!(g.enter(1));
        assert_eq!(g.breadcrumbs(), vec!["root".to_string(), "jump".to_string()]);
        g.add_state("fall", default_node("Clip", &clips), Vec2::new(50.0, 50.0)).unwrap();
        assert_eq!(g.sm().unwrap().states.len(), 2);
        g.leave(1);
        assert_eq!(g.selected, Sel::State(1));
        assert!(!g.enter(0), "a blend space is not a machine");
        g.move_state(0, Vec2::new(10.0, 20.0));
        // Saved with positions; reopens the same.
        g.save(&dir).unwrap();
        let h = GraphEdit::open(&dir, &rel).unwrap();
        assert_eq!(h.graph, g.graph);
        assert_eq!(h.sm().unwrap().positions[0], Vec2::new(10.0, 20.0));
        assert!(h.params().contains(&"speed".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_runs_the_tree_on_the_scene() {
        let dir = std::env::temp_dir().join(format!("rail-graph-prev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("animations")).unwrap();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let cube = s.add_node(root, NewNode::MeshInstance3D(Primitive::Box)).unwrap();
        let name = s.name_of(cube).to_string();
        for (clip, x) in [("idle", 0.0), ("walk", 10.0)] {
            std::fs::write(dir.join(format!("animations/{clip}.ranim")), format!("Animation(length: 1, loop: true, tracks: [Track(target: \"{name}\", prop: Position, keys: [(0, ({x}, 0, 0))])])")).unwrap();
        }
        let rel = s.create_anim_tree("hero").unwrap();
        let mut g = GraphEdit::open(&dir, &rel).unwrap();
        g.graph.animations = vec!["animations/idle.ranim".into(), "animations/walk.ranim".into()];
        g.set_state_node(0, default_node("Blend1D", &["idle".into(), "walk".into()]));
        let mut p = GraphPreview::new(&mut s, &g.graph).unwrap();
        p.state.set_param("speed", 0.5);
        let st = p.step(0.1, &mut s, root);
        assert_eq!(st.as_deref(), Some("idle"));
        assert!((s.local(cube).pos.x - 5.0).abs() < 1e-4);
        assert!(!p.stale(&g.graph));
        g.graph.animations.pop();
        assert!(p.stale(&g.graph));
        assert!(GraphPreview::new(&mut s, &g.graph).is_err(), "walk is gone");
        s.end_preview();
        assert_eq!(s.local(cube).pos, Vec3::ZERO);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
