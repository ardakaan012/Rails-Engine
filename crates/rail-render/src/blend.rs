//! Animation trees: blend clips by parameters and switch between states.
//!
//! An [`AnimGraph`] is a tree of [`BlendNode`]s. A [`GraphState`] is one
//! running copy of it: it keeps clip times, the current state of every
//! state machine, cross-fades and parameter values, and each update gives
//! one value per animated (target, property) pair.
//!
//! - `Clip`: one animation (with its own speed).
//! - `Blend2`: mixes two inputs by a 0..1 parameter.
//! - `Blend1D`: inputs placed on a line (e.g. speed 0, 3, 8: idle, walk,
//!   run); the parameter picks the two around it and mixes them.
//! - `Blend2D`: inputs placed on a plane (e.g. move direction); the nearer
//!   points weigh more.
//! - `Add`: adds a clip's motion (relative to its first frame) on top of
//!   the base, scaled by a 0..1 parameter (leaning, breathing, recoil).
//! - `TimeScale`: plays its input faster or slower by a parameter.
//! - `Layer`: puts an input over the base on some bones only (the listed
//!   bones and everything below them), by a 0..1 parameter: legs run
//!   while the upper body aims. Needs the skeleton (`set_skeleton`) for
//!   "below"; without it only the listed bones themselves.
//! - `StateMachine`: named states and transitions (on a condition
//!   parameter, at the end of a state, or by `travel`), cross-fading.
//!
//! Blend spaces with `sync` keep their clips in step (walk and run feet
//! land together).

use crate::anim::{Clip, RootMotion, TrackProp};
use rail_math::{Quat, Vec2, Vec4};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum BlendNode {
    Clip { name: String, speed: f32 },
    Blend2 { param: String, a: Box<BlendNode>, b: Box<BlendNode> },
    Blend1D { param: String, points: Vec<(f32, BlendNode)>, sync: bool },
    Blend2D { x: String, y: String, points: Vec<(Vec2, BlendNode)>, sync: bool },
    /// `add` must be a clip: its values minus its first frame are added.
    Add { param: String, base: Box<BlendNode>, add: Box<BlendNode> },
    TimeScale { param: String, input: Box<BlendNode> },
    /// `layer` replaces `base` on `bones` and the bones below them, by `param` (0..1).
    Layer { param: String, base: Box<BlendNode>, layer: Box<BlendNode>, bones: Vec<String> },
    StateMachine(Box<StateMachine>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Transition {
    /// `None`: from any state.
    pub from: Option<usize>,
    pub to: usize,
    /// Cross-fade time in seconds.
    pub fade: f32,
    /// Take it when this parameter is on (> 0.5).
    pub condition: Option<String>,
    /// Take it when the current state's animation has ended.
    pub at_end: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StateMachine {
    pub states: Vec<(String, BlendNode)>,
    pub start: usize,
    pub transitions: Vec<Transition>,
    /// Where the graph editor draws each state (empty = not placed yet).
    pub positions: Vec<Vec2>,
}

/// A whole tree, with the animation files its clips come from.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimGraph {
    pub animations: Vec<String>,
    pub root: BlendNode,
}

impl BlendNode {
    /// Names of every clip the tree uses.
    pub fn clip_names(&self, out: &mut Vec<String>) {
        match self {
            BlendNode::Clip { name, .. } => {
                if !out.contains(name) {
                    out.push(name.clone());
                }
            }
            BlendNode::Blend2 { a, b, .. } => {
                a.clip_names(out);
                b.clip_names(out);
            }
            BlendNode::Blend1D { points, .. } => points.iter().for_each(|p| p.1.clip_names(out)),
            BlendNode::Blend2D { points, .. } => points.iter().for_each(|p| p.1.clip_names(out)),
            BlendNode::Add { base, add, .. } => {
                base.clip_names(out);
                add.clip_names(out);
            }
            BlendNode::TimeScale { input, .. } => input.clip_names(out),
            BlendNode::Layer { base, layer, .. } => {
                base.clip_names(out);
                layer.clip_names(out);
            }
            BlendNode::StateMachine(sm) => sm.states.iter().for_each(|s| s.1.clip_names(out)),
        }
    }

    /// Names of every parameter the tree reads.
    pub fn params(&self, out: &mut Vec<String>) {
        let mut push = |p: &String| {
            if !out.contains(p) {
                out.push(p.clone());
            }
        };
        match self {
            BlendNode::Clip { .. } => {}
            BlendNode::Blend2 { param, a, b } => {
                push(param);
                a.params(out);
                b.params(out);
            }
            BlendNode::Blend1D { param, points, .. } => {
                push(param);
                points.iter().for_each(|p| p.1.params(out));
            }
            BlendNode::Blend2D { x, y, points, .. } => {
                push(x);
                push(y);
                points.iter().for_each(|p| p.1.params(out));
            }
            BlendNode::Add { param, base, add } => {
                push(param);
                base.params(out);
                add.params(out);
            }
            BlendNode::TimeScale { param, input } => {
                push(param);
                input.params(out);
            }
            BlendNode::Layer { param, base, layer, .. } => {
                push(param);
                base.params(out);
                layer.params(out);
            }
            BlendNode::StateMachine(sm) => {
                for t in &sm.transitions {
                    if let Some(c) = &t.condition {
                        push(c);
                    }
                }
                sm.states.iter().for_each(|s| s.1.params(out));
            }
        }
    }
}

// ------------------------------------------------------------------ running

/// The (target, property) pairs a tree animates; poses are indexed by them.
#[derive(Default, Debug)]
pub struct KeyTable {
    pub keys: Vec<(String, TrackProp)>,
    index: HashMap<(String, TrackProp), usize>,
}

impl KeyTable {
    fn key(&mut self, target: &str, prop: TrackProp) -> usize {
        if let Some(&i) = self.index.get(&(target.to_string(), prop)) {
            return i;
        }
        self.keys.push((target.to_string(), prop));
        self.index.insert((target.to_string(), prop), self.keys.len() - 1);
        self.keys.len() - 1
    }
}

/// One value per key (None = this input does not animate it).
pub type PoseValues = Vec<Option<Vec4>>;

fn mix(prop: TrackProp, a: Vec4, b: Vec4, w: f32) -> Vec4 {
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

/// `a` ← mix(a, b, w), key by key.
fn mix_into(keys: &KeyTable, a: &mut PoseValues, b: &PoseValues, w: f32) {
    for (i, (x, y)) in a.iter_mut().zip(b).enumerate() {
        *x = match (*x, *y) {
            (Some(p), Some(q)) => Some(mix(keys.keys[i].1, p, q, w)),
            (None, Some(q)) => Some(q),
            (p, None) => p,
        };
    }
}

enum Inst {
    Clip { clip: Arc<Clip>, map: Vec<usize>, time: f32, speed: f32 },
    Blend2 { param: String, a: Box<Inst>, b: Box<Inst> },
    Blend1D { param: String, pts: Vec<(f32, Inst)>, sync: bool, phase: f32 },
    Blend2D { x: String, y: String, pts: Vec<(Vec2, Inst)>, sync: bool, phase: f32 },
    Add { param: String, base: Box<Inst>, add: Box<Inst>, reference: PoseValues },
    TimeScale { param: String, input: Box<Inst> },
    /// `mask`: per key, on the masked bones (made at the first update after
    /// the keys or the skeleton changed: `mask_gen`).
    Layer { param: String, base: Box<Inst>, layer: Box<Inst>, bones: Vec<String>, mask: Vec<bool>, mask_gen: u32, top: PoseValues },
    Sm(Box<SmInst>),
}

struct SmInst {
    names: Vec<String>,
    states: Vec<Inst>,
    start: usize,
    transitions: Vec<Transition>,
    cur: usize,
    /// Fading-out state and fade (elapsed, total).
    prev: Option<(usize, f32, f32)>,
    travel: Option<usize>,
    changed: bool,
}

/// What an update may produce besides the pose.
#[derive(Default, Debug)]
pub struct GraphOutput {
    /// (target path, function) of events passed this frame.
    pub events: Vec<(String, String)>,
    /// The top state machine moved to this state.
    pub state_changed: Option<String>,
    /// How far the root-motion bone carried the character this update
    /// (the clips' motions by their weights; see `set_root_bone`).
    pub root_motion: RootMotion,
}

struct Ctx<'a> {
    keys: &'a KeyTable,
    params: &'a [(String, f32)],
    out: &'a mut GraphOutput,
    /// Bone names and parent indices (empty: not known).
    bones: &'a [(String, Option<usize>)],
    /// Changes when `bones` does (Layer masks are made again).
    bones_gen: u32,
    /// The root-motion bone (None: off, or inside Add / Layer tops, whose
    /// motion does not move the character).
    root: Option<&'a str>,
}

/// Is the bone a key's target names (`"Spine"` or `"hero:Spine"`) one of
/// `listed`, or below one of them in `skeleton`?
fn in_mask(target: &str, listed: &[String], skeleton: &[(String, Option<usize>)]) -> bool {
    let bone = target.rsplit_once(':').map_or(target, |(_, b)| b);
    if listed.iter().any(|l| l == bone) {
        return true;
    }
    let mut at = skeleton.iter().position(|b| b.0 == bone);
    let mut guard = 0;
    while let Some(i) = at {
        if listed.iter().any(|l| *l == skeleton[i].0) {
            return true;
        }
        at = skeleton[i].1.filter(|&p| p < skeleton.len());
        guard += 1;
        if guard > skeleton.len() {
            break;
        }
    }
    false
}

impl Ctx<'_> {
    fn param(&self, name: &str) -> f32 {
        self.params.iter().find(|p| p.0 == name).map(|p| p.1).unwrap_or(0.0)
    }
}

impl Inst {
    fn build(node: &BlendNode, clips: &[Arc<Clip>], keys: &mut KeyTable) -> Result<Inst, String> {
        Ok(match node {
            BlendNode::Clip { name, speed } => {
                let clip = clips.iter().find(|c| c.name == *name).cloned().ok_or_else(|| {
                    let names: Vec<&str> = clips.iter().map(|c| c.name.as_str()).collect();
                    format!("no animation '{name}' (the tree's files have: {})", if names.is_empty() { "none".to_string() } else { names.join(", ") })
                })?;
                let map = clip.tracks.iter().map(|t| keys.key(&t.target, t.prop)).collect();
                Inst::Clip { clip, map, time: 0.0, speed: *speed }
            }
            BlendNode::Blend2 { param, a, b } => Inst::Blend2 { param: param.clone(), a: Box::new(Inst::build(a, clips, keys)?), b: Box::new(Inst::build(b, clips, keys)?) },
            BlendNode::Blend1D { param, points, sync } => {
                let mut pts = points.iter().map(|(x, n)| Ok((*x, Inst::build(n, clips, keys)?))).collect::<Result<Vec<_>, String>>()?;
                pts.sort_by(|a, b| a.0.total_cmp(&b.0));
                Inst::Blend1D { param: param.clone(), pts, sync: *sync, phase: 0.0 }
            }
            BlendNode::Blend2D { x, y, points, sync } => Inst::Blend2D {
                x: x.clone(),
                y: y.clone(),
                pts: points.iter().map(|(p, n)| Ok((*p, Inst::build(n, clips, keys)?))).collect::<Result<Vec<_>, String>>()?,
                sync: *sync,
                phase: 0.0,
            },
            BlendNode::Add { param, base, add } => {
                let BlendNode::Clip { .. } = **add else { return Err("Add: the added input must be a Clip".into()) };
                let add = Inst::build(add, clips, keys)?;
                let base = Inst::build(base, clips, keys)?;
                Inst::Add { param: param.clone(), base: Box::new(base), add: Box::new(add), reference: Vec::new() }
            }
            BlendNode::TimeScale { param, input } => Inst::TimeScale { param: param.clone(), input: Box::new(Inst::build(input, clips, keys)?) },
            BlendNode::Layer { param, base, layer, bones } => Inst::Layer {
                param: param.clone(),
                base: Box::new(Inst::build(base, clips, keys)?),
                layer: Box::new(Inst::build(layer, clips, keys)?),
                bones: bones.clone(),
                mask: Vec::new(),
                mask_gen: u32::MAX,
                top: Vec::new(),
            },
            BlendNode::StateMachine(sm) => Inst::Sm(Box::new(SmInst {
                names: sm.states.iter().map(|s| s.0.clone()).collect(),
                states: sm.states.iter().map(|s| Inst::build(&s.1, clips, keys)).collect::<Result<Vec<_>, String>>()?,
                start: sm.start,
                transitions: sm.transitions.clone(),
                cur: sm.start,
                prev: None,
                travel: None,
                changed: false,
            })),
        })
    }

    /// Start over (entering a state).
    fn reset(&mut self) {
        match self {
            Inst::Clip { time, .. } => *time = 0.0,
            Inst::Blend2 { a, b, .. } => {
                a.reset();
                b.reset();
            }
            Inst::Blend1D { pts, phase, .. } => {
                *phase = 0.0;
                pts.iter_mut().for_each(|p| p.1.reset());
            }
            Inst::Blend2D { pts, phase, .. } => {
                *phase = 0.0;
                pts.iter_mut().for_each(|p| p.1.reset());
            }
            Inst::Add { base, add, .. } => {
                base.reset();
                add.reset();
            }
            Inst::TimeScale { input, .. } => input.reset(),
            Inst::Layer { base, layer, .. } => {
                base.reset();
                layer.reset();
            }
            Inst::Sm(sm) => {
                sm.cur = sm.start;
                sm.prev = None;
                sm.travel = None;
                sm.states.iter_mut().for_each(Inst::reset);
            }
        }
    }

    /// The animation has ended (only clips that do not loop end).
    fn finished(&self) -> bool {
        match self {
            Inst::Clip { clip, time, .. } => !clip.looping && *time >= clip.length,
            Inst::Blend2 { a, b, .. } => a.finished() && b.finished(),
            Inst::Blend1D { pts, .. } => pts.iter().all(|p| p.1.finished()),
            Inst::Blend2D { pts, .. } => pts.iter().all(|p| p.1.finished()),
            Inst::Add { base, .. } => base.finished(),
            Inst::TimeScale { input, .. } => input.finished(),
            Inst::Layer { base, .. } => base.finished(),
            Inst::Sm(sm) => sm.states[sm.cur].finished(),
        }
    }

    /// Length in seconds (for syncing blend spaces).
    fn length(&self) -> f32 {
        match self {
            Inst::Clip { clip, speed, .. } => clip.length / speed.abs().max(1e-3),
            _ => 0.0,
        }
    }

    /// Advance by `dt` and write values into `pose` (already sized).
    /// `weight` is how much this input counts in the end (for events).
    fn eval(&mut self, dt: f32, weight: f32, cx: &mut Ctx, pose: &mut PoseValues) {
        let n = pose.len();
        match self {
            Inst::Clip { clip, map, time, speed } => {
                let len = clip.length.max(1e-4);
                let (from, mut to) = (*time, *time + dt * *speed);
                let mut wrap = false;
                if to >= len {
                    if clip.looping {
                        to %= len;
                        wrap = true;
                    } else {
                        to = len;
                    }
                }
                if weight >= 0.5 && dt > 0.0 {
                    let mut push = |a: f32, b: f32| cx.out.events.extend(clip.events_between(a, b).map(|e| (e.target.clone(), e.method.clone())));
                    if wrap {
                        push(from, len);
                        push(-1.0, to);
                    } else {
                        push(if from == 0.0 { -1.0 } else { from }, to);
                    }
                }
                if let Some(root) = cx.root {
                    if weight > 0.0 && dt > 0.0 {
                        let m = clip.root_motion(root, from, to, wrap);
                        cx.out.root_motion.add_weighted(m, weight);
                    }
                }
                *time = to;
                for (t, &k) in clip.tracks.iter().zip(map.iter()) {
                    let v = if cx.root.is_some_and(|r| r == t.target) { t.sample_in_place(*time) } else { t.sample(*time) };
                    if let Some(v) = v {
                        pose[k] = Some(v);
                    }
                }
            }
            Inst::Blend2 { param, a, b } => {
                let w = cx.param(param).clamp(0.0, 1.0);
                a.eval(dt, weight * (1.0 - w), cx, pose);
                let mut other = vec![None; n];
                b.eval(dt, weight * w, cx, &mut other);
                mix_into(cx.keys, pose, &other, w);
            }
            Inst::Blend1D { param, pts, sync, phase } => {
                if pts.is_empty() {
                    return;
                }
                let x = cx.param(param);
                // The two points around x (or the end one).
                let hi = pts.partition_point(|p| p.0 <= x).min(pts.len() - 1);
                let lo = hi.saturating_sub(1);
                let (lo, hi, w) = if x <= pts[0].0 {
                    (0, 0, 0.0)
                } else if x >= pts[pts.len() - 1].0 {
                    (pts.len() - 1, pts.len() - 1, 0.0)
                } else {
                    (lo, hi, ((x - pts[lo].0) / (pts[hi].0 - pts[lo].0).max(1e-6)).clamp(0.0, 1.0))
                };
                let weights: Vec<f32> = (0..pts.len()).map(|i| if i == lo && i == hi { 1.0 } else if i == lo { 1.0 - w } else if i == hi { w } else { 0.0 }).collect();
                eval_weighted(pts.iter_mut().map(|p| &mut p.1), &weights, *sync, phase, dt, weight, cx, pose);
            }
            Inst::Blend2D { x, y, pts, sync, phase } => {
                if pts.is_empty() {
                    return;
                }
                let at = Vec2::new(cx.param(x), cx.param(y));
                // Inverse-distance weights; on a point, only that point.
                let d: Vec<f32> = pts.iter().map(|p| (p.0 - at).length()).collect();
                let weights: Vec<f32> = match d.iter().position(|&d| d < 1e-4) {
                    Some(i) => (0..pts.len()).map(|j| if j == i { 1.0 } else { 0.0 }).collect(),
                    None => {
                        let inv: Vec<f32> = d.iter().map(|d| 1.0 / (d * d)).collect();
                        let sum: f32 = inv.iter().sum();
                        inv.iter().map(|v| v / sum).collect()
                    }
                };
                eval_weighted(pts.iter_mut().map(|p| &mut p.1), &weights, *sync, phase, dt, weight, cx, pose);
            }
            Inst::Add { param, base, add, reference } => {
                base.eval(dt, weight, cx, pose);
                let w = cx.param(param).clamp(0.0, 1.0);
                let mut extra = vec![None; n];
                // An added clip does not move the character.
                let root = cx.root.take();
                add.eval(dt, weight * w, cx, &mut extra);
                cx.root = root;
                if reference.len() != n {
                    // The added clip's first frame.
                    *reference = vec![None; n];
                    if let Inst::Clip { clip, map, .. } = &**add {
                        for (t, &k) in clip.tracks.iter().zip(map.iter()) {
                            reference[k] = t.sample(0.0);
                        }
                    }
                }
                if w <= 0.0 {
                    return;
                }
                for i in 0..n {
                    let (Some(v), Some(r)) = (extra[i], reference[i]) else { continue };
                    let prop = cx.keys.keys[i].1;
                    let b = pose[i];
                    pose[i] = Some(match prop {
                        TrackProp::Rotation => {
                            let delta = Quat::new(r.x, r.y, r.z, r.w).conjugate() * Quat::new(v.x, v.y, v.z, v.w);
                            let delta = Quat::IDENTITY.slerp(delta, w);
                            let base = b.map(|b| Quat::new(b.x, b.y, b.z, b.w)).unwrap_or(Quat::IDENTITY);
                            let q = (base * delta).normalize();
                            Vec4::new(q.x, q.y, q.z, q.w)
                        }
                        TrackProp::Scale => {
                            let base = b.unwrap_or(Vec4::new(1.0, 1.0, 1.0, 0.0));
                            let f = |v: f32, r: f32| 1.0 + (v / if r.abs() < 1e-6 { 1.0 } else { r } - 1.0) * w;
                            Vec4::new(base.x * f(v.x, r.x), base.y * f(v.y, r.y), base.z * f(v.z, r.z), 0.0)
                        }
                        TrackProp::Visible => b.unwrap_or(v),
                        _ => b.unwrap_or(Vec4::ZERO) + (v - r) * w,
                    });
                }
            }
            Inst::TimeScale { param, input } => {
                let s = cx.param(param).max(0.0);
                input.eval(dt * s, weight, cx, pose);
            }
            Inst::Layer { param, base, layer, bones, mask, mask_gen, top } => {
                base.eval(dt, weight, cx, pose);
                let w = cx.param(param).clamp(0.0, 1.0);
                top.clear();
                top.resize(n, None);
                // The base moves the character, a layer only poses bones.
                let root = cx.root.take();
                layer.eval(dt, weight * w, cx, top);
                cx.root = root;
                if mask.len() != n || *mask_gen != cx.bones_gen {
                    mask.clear();
                    mask.extend(cx.keys.keys.iter().map(|k| in_mask(&k.0, bones, cx.bones)));
                    *mask_gen = cx.bones_gen;
                }
                if w <= 0.0 {
                    return;
                }
                for i in 0..n {
                    let (true, Some(t)) = (mask[i], top[i]) else { continue };
                    pose[i] = Some(match pose[i] {
                        Some(p) => mix(cx.keys.keys[i].1, p, t, w),
                        None => t,
                    });
                }
            }
            Inst::Sm(sm) => sm.eval(dt, weight, cx, pose),
        }
    }

    /// Find a state machine with state `name` (this one first) and ask it to go there.
    fn travel(&mut self, name: &str) -> bool {
        match self {
            Inst::Sm(sm) => {
                if let Some(i) = sm.names.iter().position(|n| n == name) {
                    sm.travel = Some(i);
                    return true;
                }
                let cur = sm.cur;
                sm.states[cur].travel(name) || sm.states.iter_mut().any(|s| s.travel(name))
            }
            Inst::Blend2 { a, b, .. } => a.travel(name) || b.travel(name),
            Inst::Blend1D { pts, .. } => pts.iter_mut().any(|p| p.1.travel(name)),
            Inst::Blend2D { pts, .. } => pts.iter_mut().any(|p| p.1.travel(name)),
            Inst::Add { base, .. } => base.travel(name),
            Inst::TimeScale { input, .. } => input.travel(name),
            Inst::Layer { base, layer, .. } => base.travel(name) || layer.travel(name),
            Inst::Clip { .. } => false,
        }
    }
}

/// Evaluate weighted inputs into `pose` (weights add up to 1). With `sync`,
/// clips advance together by a shared phase.
#[allow(clippy::too_many_arguments)]
fn eval_weighted<'a>(items: impl Iterator<Item = &'a mut Inst>, weights: &[f32], sync: bool, phase: &mut f32, dt: f32, weight: f32, cx: &mut Ctx, pose: &mut PoseValues) {
    let items: Vec<&mut Inst> = items.collect();
    let n = pose.len();
    let len: f32 = if sync { items.iter().zip(weights).map(|(i, w)| i.length() * w).sum::<f32>() } else { 0.0 };
    let dphase = if sync && len > 1e-4 { dt / len } else { 0.0 };
    let mut total = 0.0;
    for (item, &w) in items.into_iter().zip(weights) {
        // Keep every input's clock running so syncing and fades stay smooth.
        let step = if sync && item.length() > 0.0 { dphase * item.length() } else { dt };
        if w <= 0.0 {
            let mut scratch = vec![None; n];
            item.eval(step, 0.0, cx, &mut scratch);
            continue;
        }
        let mut part = vec![None; n];
        item.eval(step, weight * w, cx, &mut part);
        total += w;
        mix_into(cx.keys, pose, &part, w / total);
    }
    *phase = (*phase + dphase).fract();
}

impl SmInst {
    fn eval(&mut self, dt: f32, weight: f32, cx: &mut Ctx, pose: &mut PoseValues) {
        // Pick a transition: travel first, then conditions / ends.
        let take = match self.travel.take() {
            Some(to) if to != self.cur => {
                let fade = self.transitions.iter().find(|t| t.to == to && t.from.is_none_or(|f| f == self.cur)).map(|t| t.fade).unwrap_or(0.0);
                Some((to, fade))
            }
            _ => {
                let finished = self.states[self.cur].finished();
                self.transitions
                    .iter()
                    .filter(|t| t.to != self.cur && t.from.is_none_or(|f| f == self.cur))
                    .filter(|t| t.condition.is_some() || t.at_end)
                    .find(|t| t.condition.as_ref().is_none_or(|c| cx.param(c) > 0.5) && (!t.at_end || finished))
                    .map(|t| (t.to, t.fade))
            }
        };
        if let Some((to, fade)) = take {
            self.prev = (fade > 0.0).then_some((self.cur, 0.0, fade));
            self.cur = to;
            self.states[to].reset();
            self.changed = true;
        }
        let n = pose.len();
        match &mut self.prev {
            Some((p, elapsed, total)) => {
                *elapsed += dt;
                let w = (*elapsed / *total).clamp(0.0, 1.0);
                let p = *p;
                self.states[p].eval(dt, weight * (1.0 - w), cx, pose);
                let mut next = vec![None; n];
                self.states[self.cur].eval(dt, weight * w, cx, &mut next);
                mix_into(cx.keys, pose, &next, w);
                if w >= 1.0 {
                    self.prev = None;
                }
            }
            None => self.states[self.cur].eval(dt, weight, cx, pose),
        }
    }
}

/// One running copy of an [`AnimGraph`].
pub struct GraphState {
    root: Inst,
    pub keys: KeyTable,
    params: Vec<(String, f32)>,
    /// Bone names and parents of the animated model (for Layer masks).
    bones: Vec<(String, Option<usize>)>,
    bones_gen: u32,
    root_bone: Option<String>,
}

impl GraphState {
    /// Bind `graph` to its clips. Errors name missing clips.
    pub fn new(graph: &AnimGraph, clips: &[Arc<Clip>]) -> Result<GraphState, String> {
        let mut keys = KeyTable::default();
        let root = Inst::build(&graph.root, clips, &mut keys)?;
        Ok(GraphState { root, keys, params: Vec::new(), bones: Vec::new(), bones_gen: 0, root_bone: None })
    }

    /// The skeleton the tree animates (bone names and parent indices), so
    /// a Layer on "Spine" also covers the bones below it.
    pub fn set_skeleton(&mut self, bones: &[(String, Option<usize>)]) {
        if self.bones != bones {
            self.bones = bones.to_vec();
            self.bones_gen = self.bones_gen.wrapping_add(1);
        }
    }

    /// Root motion: `bone`'s horizontal movement and turn leave the pose
    /// and come out as `GraphOutput::root_motion` (None: off).
    pub fn set_root_bone(&mut self, bone: Option<&str>) {
        if self.root_bone.as_deref() != bone {
            self.root_bone = bone.map(str::to_string);
        }
    }

    pub fn set_param(&mut self, name: &str, v: f32) {
        match self.params.iter_mut().find(|p| p.0 == name) {
            Some(p) => p.1 = v,
            None => self.params.push((name.to_string(), v)),
        }
    }

    pub fn param(&self, name: &str) -> f32 {
        self.params.iter().find(|p| p.0 == name).map(|p| p.1).unwrap_or(0.0)
    }

    /// Go to state `name` (in the top state machine, else in a nested one).
    pub fn travel(&mut self, name: &str) -> bool {
        self.root.travel(name)
    }

    /// Current state of the top state machine.
    pub fn state(&self) -> Option<&str> {
        match &self.root {
            Inst::Sm(sm) => sm.names.get(sm.cur).map(String::as_str),
            _ => None,
        }
    }

    /// Current state of the state machine at `path` (state indices leading
    /// into nested state machines; empty = the top one).
    pub fn current(&self, path: &[usize]) -> Option<usize> {
        let mut inst = &self.root;
        for &i in path {
            let Inst::Sm(sm) = inst else { return None };
            inst = sm.states.get(i)?;
        }
        match inst {
            Inst::Sm(sm) => Some(sm.cur),
            _ => None,
        }
    }

    /// Advance by `dt`; `pose` gets one value per key.
    pub fn update(&mut self, dt: f32, pose: &mut PoseValues) -> GraphOutput {
        pose.clear();
        pose.resize(self.keys.keys.len(), None);
        let mut out = GraphOutput::default();
        let mut cx = Ctx { keys: &self.keys, params: &self.params, out: &mut out, bones: &self.bones, bones_gen: self.bones_gen, root: self.root_bone.as_deref() };
        self.root.eval(dt, 1.0, &mut cx, pose);
        if let Inst::Sm(sm) = &mut self.root {
            if std::mem::take(&mut sm.changed) {
                out.state_changed = sm.names.get(sm.cur).cloned();
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::{ClipEvent, Interp, Track};

    /// A clip moving "x" along X from `a` to `b` over `len` seconds.
    fn slide(name: &str, a: f32, b: f32, len: f32, looping: bool) -> Arc<Clip> {
        Arc::new(Clip {
            name: name.into(),
            length: len,
            looping,
            tracks: vec![Track { target: "x".into(), prop: TrackProp::Position, interp: Interp::Linear, times: vec![0.0, len], values: vec![Vec4::new(a, 0.0, 0.0, 0.0), Vec4::new(b, 0.0, 0.0, 0.0)] }],
            events: vec![ClipEvent { time: len * 0.5, target: ".".into(), method: format!("{name}_mid") }],
            source: None,
        })
    }

    fn x(state: &mut GraphState, dt: f32) -> (f32, GraphOutput) {
        let mut pose = Vec::new();
        let out = state.update(dt, &mut pose);
        (pose[0].map(|v| v.x).unwrap_or(f32::NAN), out)
    }

    fn clip(name: &str) -> BlendNode {
        BlendNode::Clip { name: name.into(), speed: 1.0 }
    }

    #[test]
    fn root_motion_comes_out_by_weight() {
        // "x" is the root bone: walk carries it 2 m/s, run 6 m/s (along X).
        let clips = vec![slide("walk", 0.0, 2.0, 1.0, true), slide("run", 0.0, 6.0, 1.0, true), slide("lean", 1.0, 3.0, 1.0, false)];
        let g = AnimGraph { animations: vec![], root: BlendNode::Blend2 { param: "w".into(), a: Box::new(clip("walk")), b: Box::new(clip("run")) } };
        let mut s = GraphState::new(&g, &clips).unwrap();
        let (_, out) = x(&mut s, 0.1);
        assert!(out.root_motion.is_zero(), "off until a root bone is set");
        s.set_root_bone(Some("x"));
        s.set_param("w", 0.25);
        let (pose_x, out) = x(&mut s, 0.1);
        assert_eq!(pose_x, 0.0, "the root stays in place");
        assert!((out.root_motion.offset.x - (0.75 * 0.2 + 0.25 * 0.6)).abs() < 1e-4, "{:?}", out.root_motion);
        // Looping past the end keeps moving forward.
        for _ in 0..8 {
            x(&mut s, 0.1);
        }
        let (_, out) = x(&mut s, 0.2);
        assert!((out.root_motion.offset.x - 0.6).abs() < 1e-3, "{:?}", out.root_motion);
        // An added clip poses, but does not move the character.
        let g = AnimGraph { animations: vec![], root: BlendNode::Add { param: "a".into(), base: Box::new(clip("walk")), add: Box::new(clip("lean")) } };
        let mut s = GraphState::new(&g, &clips).unwrap();
        s.set_root_bone(Some("x"));
        s.set_param("a", 1.0);
        let (_, out) = x(&mut s, 0.1);
        assert!((out.root_motion.offset.x - 0.2).abs() < 1e-4, "{:?}", out.root_motion);
    }

    #[test]
    fn blend_spaces_mix_by_parameter() {
        let clips = vec![slide("idle", 0.0, 0.0, 1.0, true), slide("walk", 10.0, 10.0, 1.0, true), slide("run", 20.0, 20.0, 2.0, true)];
        let g = AnimGraph { animations: vec![], root: BlendNode::Blend1D { param: "speed".into(), points: vec![(3.0, clip("walk")), (0.0, clip("idle")), (8.0, clip("run"))], sync: true } };
        let mut s = GraphState::new(&g, &clips).unwrap();
        assert!((x(&mut s, 0.1).0 - 0.0).abs() < 1e-4);
        s.set_param("speed", 1.5);
        assert!((x(&mut s, 0.1).0 - 5.0).abs() < 1e-3);
        s.set_param("speed", 5.5);
        assert!((x(&mut s, 0.1).0 - 15.0).abs() < 1e-3);
        s.set_param("speed", 99.0);
        assert!((x(&mut s, 0.1).0 - 20.0).abs() < 1e-3);
        // Blend2 and 2D.
        let g = AnimGraph { animations: vec![], root: BlendNode::Blend2 { param: "w".into(), a: Box::new(clip("idle")), b: Box::new(clip("walk")) } };
        let mut s = GraphState::new(&g, &clips).unwrap();
        s.set_param("w", 0.25);
        assert!((x(&mut s, 0.1).0 - 2.5).abs() < 1e-3);
        let g = AnimGraph {
            animations: vec![],
            root: BlendNode::Blend2D { x: "mx".into(), y: "my".into(), points: vec![(Vec2::new(0.0, 0.0), clip("idle")), (Vec2::new(1.0, 0.0), clip("walk")), (Vec2::new(0.0, 1.0), clip("run"))], sync: false },
        };
        let mut s = GraphState::new(&g, &clips).unwrap();
        s.set_param("mx", 1.0);
        assert!((x(&mut s, 0.1).0 - 10.0).abs() < 1e-3, "on a point: that point");
        s.set_param("mx", 0.5);
        let v = x(&mut s, 0.1).0;
        assert!(v > 3.0 && v < 10.0, "between idle and walk, a bit of run: {v}");
        // Missing clips are named.
        let bad = AnimGraph { animations: vec![], root: clip("swim") };
        assert!(GraphState::new(&bad, &clips).err().unwrap().contains("idle, walk, run"));
    }

    #[test]
    fn sync_keeps_clips_in_step() {
        // Walk 1 s and run 2 s: halfway through the blend both are at half time.
        let clips = vec![slide("walk", 0.0, 10.0, 1.0, true), slide("run", 0.0, 10.0, 2.0, true)];
        let g = AnimGraph { animations: vec![], root: BlendNode::Blend1D { param: "s".into(), points: vec![(0.0, clip("walk")), (1.0, clip("run"))], sync: true } };
        let mut s = GraphState::new(&g, &clips).unwrap();
        s.set_param("s", 0.5);
        // Shared length 1.5 s: after 0.75 s both clips are at 50 %.
        let v = x(&mut s, 0.75).0;
        assert!((v - 5.0).abs() < 1e-3, "{v}");
    }

    #[test]
    fn state_machines_switch_fade_and_report() {
        let clips = vec![slide("idle", 0.0, 0.0, 1.0, true), slide("jump", 10.0, 10.0, 0.5, false), slide("land", 20.0, 20.0, 0.5, false)];
        let sm = StateMachine {
            states: vec![("idle".into(), clip("idle")), ("jump".into(), clip("jump")), ("land".into(), clip("land"))],
            start: 0,
            transitions: vec![
                Transition { from: Some(0), to: 1, fade: 0.2, condition: Some("jumping".into()), at_end: false },
                Transition { from: Some(1), to: 2, fade: 0.0, condition: None, at_end: true },
                Transition { from: None, to: 0, fade: 0.0, condition: Some("reset".into()), at_end: false },
                Transition { from: Some(2), to: 0, fade: 0.0, condition: None, at_end: true },
            ],
            positions: Vec::new(),
        };
        let g = AnimGraph { animations: vec![], root: BlendNode::StateMachine(Box::new(sm)) };
        let mut s = GraphState::new(&g, &clips).unwrap();
        assert_eq!(s.state(), Some("idle"));
        assert_eq!((s.current(&[]), s.current(&[0])), (Some(0), None));
        assert_eq!(x(&mut s, 0.1).0, 0.0);
        s.set_param("jumping", 1.0);
        let (v, out) = x(&mut s, 0.1);
        assert_eq!(out.state_changed.as_deref(), Some("jump"));
        assert!((v - 5.0).abs() < 1e-3, "fading: {v}");
        s.set_param("jumping", 0.0);
        let (v, out) = x(&mut s, 0.1);
        assert!((v - 10.0).abs() < 1e-3, "fade done: {v}");
        assert!(out.events.is_empty());
        let (_, out) = x(&mut s, 0.1);
        assert_eq!(out.events, vec![(".".to_string(), "jump_mid".to_string())], "jump passed its middle (0.25 s)");
        // jump ends (0.5 s) → land (at_end) → idle.
        x(&mut s, 0.25);
        assert_eq!(s.state(), Some("jump"));
        let (v, out) = x(&mut s, 0.1);
        assert_eq!((s.state(), out.state_changed.as_deref(), v), (Some("land"), Some("land"), 20.0));
        x(&mut s, 0.6);
        x(&mut s, 0.01);
        assert_eq!(s.state(), Some("idle"));
        // travel goes straight there; "*" transitions work from anywhere.
        assert!(s.travel("land"));
        x(&mut s, 0.01);
        assert_eq!(s.state(), Some("land"));
        s.set_param("reset", 1.0);
        x(&mut s, 0.01);
        assert_eq!(s.state(), Some("idle"));
        assert!(!s.travel("fly"));
        let mut names = Vec::new();
        g.root.params(&mut names);
        assert_eq!(names, vec!["jumping".to_string(), "reset".to_string()]);
    }

    #[test]
    fn additive_and_time_scale() {
        // Base holds x = 5; "lean" goes 1 → 3 (first frame 1): adds up to +2.
        let clips = vec![slide("base", 5.0, 5.0, 1.0, true), slide("lean", 1.0, 3.0, 1.0, false)];
        let g = AnimGraph { animations: vec![], root: BlendNode::Add { param: "amount".into(), base: Box::new(clip("base")), add: Box::new(clip("lean")) } };
        let mut s = GraphState::new(&g, &clips).unwrap();
        s.set_param("amount", 0.5);
        let v = x(&mut s, 1.0).0;
        assert!((v - 6.0).abs() < 1e-3, "5 + 0.5 × (3 − 1): {v}");
        let g = AnimGraph { animations: vec![], root: BlendNode::Add { param: "a".into(), base: Box::new(clip("base")), add: Box::new(BlendNode::Blend2 { param: "w".into(), a: Box::new(clip("lean")), b: Box::new(clip("lean")) }) } };
        assert!(GraphState::new(&g, &clips).is_err());
        let g = AnimGraph { animations: vec![], root: BlendNode::TimeScale { param: "rate".into(), input: Box::new(clip("lean")) } };
        let mut s = GraphState::new(&g, &clips).unwrap();
        s.set_param("rate", 2.0);
        let v = x(&mut s, 0.25).0;
        assert!((v - 2.0).abs() < 1e-3, "twice as fast: half way at 0.25 s: {v}");
    }

    /// A pose: every bone of a small body at `v` (Position, x only).
    fn body(name: &str, v: f32) -> Arc<Clip> {
        let tracks = ["Hips", "hero:Spine", "Arm", "Leg"]
            .iter()
            .map(|t| Track { target: (*t).into(), prop: TrackProp::Position, interp: Interp::Linear, times: vec![0.0], values: vec![Vec4::new(v, 0.0, 0.0, 0.0)] })
            .collect();
        Arc::new(Clip { name: name.into(), length: 1.0, looping: true, tracks, events: Vec::new(), source: None })
    }

    #[test]
    fn layers_cover_the_listed_bones_and_the_ones_below() {
        let clips = vec![body("run", 1.0), body("aim", 9.0)];
        let g = AnimGraph { animations: vec![], root: BlendNode::Layer { param: "aim".into(), base: Box::new(clip("run")), layer: Box::new(clip("aim")), bones: vec!["Spine".into()] } };
        let mut s = GraphState::new(&g, &clips).unwrap();
        let mut names = Vec::new();
        g.root.params(&mut names);
        assert_eq!(names, ["aim"]);
        let mut used = Vec::new();
        g.root.clip_names(&mut used);
        assert_eq!(used, ["run", "aim"]);
        let pose = |s: &mut GraphState| {
            let mut p = Vec::new();
            s.update(0.1, &mut p);
            let at = |t: &str| p[s.keys.keys.iter().position(|k| k.0 == t).unwrap()].unwrap().x;
            [at("Hips"), at("hero:Spine"), at("Arm"), at("Leg")]
        };
        // Off: the base everywhere.
        assert_eq!(pose(&mut s), [1.0, 1.0, 1.0, 1.0]);
        // On, skeleton not known: only the listed bone ("hero:Spine" names it too).
        s.set_param("aim", 1.0);
        assert_eq!(pose(&mut s), [1.0, 9.0, 1.0, 1.0]);
        // With the skeleton: the arm is below the spine, the leg is not.
        let bones = [("Hips".to_string(), None), ("Spine".to_string(), Some(0)), ("Arm".to_string(), Some(1)), ("Leg".to_string(), Some(0))];
        s.set_skeleton(&bones);
        assert_eq!(pose(&mut s), [1.0, 9.0, 9.0, 1.0]);
        // Half way.
        s.set_param("aim", 0.5);
        assert_eq!(pose(&mut s), [1.0, 5.0, 5.0, 1.0]);
    }
}
