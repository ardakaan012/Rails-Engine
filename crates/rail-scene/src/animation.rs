//! Animation files (`.ranim`): one clip of keyframed tracks and events.
//!
//! ```text
//! Animation(
//!     length: 2.0,
//!     loop: true,
//!     tracks: [
//!         Track(target: "Door", prop: Position, keys: [(0, (0, 0, 0)), (1, (0, 2, 0))]),
//!         Track(target: "Door", prop: RotationDegrees, keys: [(0, (0, 0, 0)), (1, (0, 90, 0))]),
//!         Track(target: "Lamp", prop: Visible, keys: [(0, true), (0.5, false)]),
//!         Track(target: "Hero:Hips", prop: Rotation, interp: Step, keys: [(0, (0, 0, 0, 1))]),
//!     ],
//!     events: [(time: 1.0, target: ".", method: "on_opened")],
//! )
//! ```
//!
//! Targets are node paths from the Animator's parent ("." = the
//! parent itself); `Node:bone` is a bone of a skinned MeshInstance3D.
//! `RotationDegrees` keys (YXZ Euler angles) are stored as rotations.

use rail_assets::Value;
use rail_math::{Quat, Vec3, Vec4};
use rail_math::Vec2;
use rail_render::{AnimGraph, BlendNode, Clip, ClipEvent, Interp, StateMachine, Track, TrackProp, Transition};

/// Rotation from Euler angles in degrees (YXZ, as the Inspector shows them).
pub fn quat_from_degrees(d: Vec3) -> Quat {
    let r = d * (std::f32::consts::PI / 180.0);
    (Quat::from_axis_angle(Vec3::Y, r.y) * Quat::from_axis_angle(Vec3::X, r.x) * Quat::from_axis_angle(Vec3::Z, r.z)).normalize()
}

fn key_value(v: &Value, prop: TrackProp, degrees: bool) -> Result<Vec4, String> {
    let n = |x: &Value| x.as_f32().ok_or("key values must be numbers");
    match prop {
        TrackProp::Visible => match v {
            Value::Bool(b) => Ok(Vec4::new(if *b { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0)),
            other => Ok(Vec4::new(n(other)?, 0.0, 0.0, 0.0)),
        },
        TrackProp::Intensity => Ok(Vec4::new(n(v)?, 0.0, 0.0, 0.0)),
        TrackProp::Rotation if degrees => {
            let d = v.floats::<3>().ok_or("RotationDegrees keys are (x, y, z) in degrees")?;
            let q = quat_from_degrees(Vec3::new(d[0], d[1], d[2]));
            Ok(Vec4::new(q.x, q.y, q.z, q.w))
        }
        TrackProp::Rotation => {
            let q = v.floats::<4>().ok_or("Rotation keys are quaternions (x, y, z, w); use RotationDegrees for angles")?;
            let q = Quat::new(q[0], q[1], q[2], q[3]).normalize();
            Ok(Vec4::new(q.x, q.y, q.z, q.w))
        }
        TrackProp::Position | TrackProp::Scale | TrackProp::Color => {
            // (x, y) is fine for 2D nodes.
            let it = v.items();
            if !(2..=3).contains(&it.len()) {
                return Err(format!("{} keys are (x, y, z)", prop.name()));
            }
            let f: Result<Vec<f32>, _> = it.iter().map(n).collect();
            let f = f?;
            let z = f.get(2).copied().unwrap_or(if prop == TrackProp::Scale { 1.0 } else { 0.0 });
            Ok(Vec4::new(f[0], f[1], z, 0.0))
        }
    }
}

/// Read an animation file. `name` becomes the clip's name.
pub fn parse_clip(src: &str, name: &str) -> Result<Clip, String> {
    let v = rail_assets::parse_ron(src).map_err(|e| e.to_string())?;
    if v.name() != Some("Animation") {
        return Err("an animation file must contain Animation(..)".into());
    }
    let mut clip = Clip { name: name.to_string(), looping: v.get("loop").and_then(|x| x.as_bool()).unwrap_or(false), ..Default::default() };
    for (i, t) in v.get("tracks").map(|t| t.items()).unwrap_or(&[]).iter().enumerate() {
        let ctx = |e: String| format!("track {}: {e}", i + 1);
        let target = t.get("target").and_then(|x| x.as_str()).ok_or_else(|| ctx("needs a target".into()))?.to_string();
        let pname = t.get("prop").and_then(|x| x.as_ident()).ok_or_else(|| ctx("needs a prop".into()))?;
        let degrees = pname == "RotationDegrees";
        let prop = if degrees { TrackProp::Rotation } else { TrackProp::from_name(pname).ok_or_else(|| ctx(format!("unknown prop '{pname}' (Position, Rotation, RotationDegrees, Scale, Visible, Color, Intensity)")))? };
        let interp = match t.get("interp").and_then(|x| x.as_ident()) {
            None | Some("Linear") => Interp::Linear,
            Some("Step") => Interp::Step,
            Some(o) => return Err(ctx(format!("unknown interp '{o}' (Linear or Step)"))),
        };
        let mut times = Vec::new();
        let mut values = Vec::new();
        for k in t.get("keys").map(|k| k.items()).unwrap_or(&[]) {
            let kv = k.items();
            let (Some(time), Some(val)) = (kv.first().and_then(|x| x.as_f32()), kv.get(1)) else {
                return Err(ctx("keys are (time, value)".into()));
            };
            if times.last().is_some_and(|&l| time < l) || !time.is_finite() || time < 0.0 {
                return Err(ctx("key times must go up from 0".into()));
            }
            times.push(time);
            values.push(key_value(val, prop, degrees).map_err(|e| ctx(e.to_string()))?);
        }
        clip.tracks.push(Track { target, prop, interp, times, values });
    }
    for e in v.get("events").map(|t| t.items()).unwrap_or(&[]) {
        let time = e.get("time").and_then(|x| x.as_f32()).filter(|t| t.is_finite() && *t >= 0.0).ok_or("events need a time")?;
        let method = e.get("method").and_then(|x| x.as_str()).filter(|m| !m.is_empty()).ok_or("events need a method")?.to_string();
        let target = e.get("target").and_then(|x| x.as_str()).unwrap_or(".").to_string();
        clip.events.push(ClipEvent { time, target, method });
    }
    clip.events.sort_by(|a, b| a.time.total_cmp(&b.time));
    let last = clip.tracks.iter().filter_map(|t| t.times.last().copied()).chain(clip.events.iter().map(|e| e.time)).fold(0.0, f32::max);
    clip.length = v.get("length").and_then(|x| x.as_f32()).filter(|l| l.is_finite() && *l > 0.0).unwrap_or(last.max(0.001));
    Ok(clip)
}

/// Text form of a clip (rotations as quaternions).
pub fn clip_to_ron(clip: &Clip) -> String {
    let tracks = clip
        .tracks
        .iter()
        .map(|t| {
            let keys = t
                .times
                .iter()
                .zip(&t.values)
                .map(|(&time, v)| {
                    let val = match t.prop {
                        TrackProp::Visible => Value::Bool(v.x > 0.5),
                        TrackProp::Intensity => Value::num(v.x),
                        TrackProp::Rotation => Value::tup(&[v.x, v.y, v.z, v.w]),
                        _ => Value::tup(&[v.x, v.y, v.z]),
                    };
                    Value::Tuple(None, vec![Value::num(time), val])
                })
                .collect();
            let mut f = vec![("target", Value::str(&t.target)), ("prop", Value::ident(t.prop.name()))];
            if t.interp == Interp::Step {
                f.push(("interp", Value::ident("Step")));
            }
            f.push(("keys", Value::List(keys)));
            Value::st("Track", f)
        })
        .collect();
    let events = clip
        .events
        .iter()
        .map(|e| Value::Struct(None, vec![("time".into(), Value::num(e.time)), ("target".into(), Value::str(&e.target)), ("method".into(), Value::str(&e.method))]))
        .collect();
    rail_assets::to_ron(&Value::st("Animation", vec![("length", Value::num(clip.length)), ("loop", Value::Bool(clip.looping)), ("tracks", Value::List(tracks)), ("events", Value::List(events))]))
}

/// A new, empty animation file.
pub fn empty_clip_ron(length: f32) -> String {
    clip_to_ron(&Clip { length, ..Default::default() })
}

// ------------------------------------------------------------------ trees

/// Read an animation tree file (`.rtree`):
///
/// ```text
/// AnimationTree(
///     animations: ["models/hero.glb", "animations/wave.ranim"],
///     root: StateMachine(
///         start: "move",
///         states: {
///             "move": Blend1D(param: "speed", sync: true, points: [(0, Clip("idle")), (3, Clip("walk")), (8, Clip("run"))]),
///             "jump": Clip("jump"),
///             "wave": Add(param: "wave_amount", base: Clip("idle"), add: Clip("wave")),
///         },
///         transitions: [
///             (from: "move", to: "jump", fade: 0.1, condition: "jumping"),
///             (from: "jump", to: "move", fade: 0.2, at_end: true),
///             (from: "*", to: "wave", condition: "waving"),
///         ],
///     ),
/// )
/// ```
pub fn parse_graph(src: &str) -> Result<AnimGraph, String> {
    let v = rail_assets::parse_ron(src).map_err(|e| e.to_string())?;
    if v.name() != Some("AnimationTree") {
        return Err("an animation tree file must contain AnimationTree(..)".into());
    }
    let animations = v.get("animations").map(|a| a.items().iter().filter_map(|p| p.as_str()).map(str::to_string).collect()).unwrap_or_default();
    let root = parse_node(v.get("root").ok_or("AnimationTree needs a root")?, 0)?;
    Ok(AnimGraph { animations, root })
}

fn parse_node(v: &Value, depth: usize) -> Result<BlendNode, String> {
    if depth > 32 {
        return Err("the tree is nested too deep".into());
    }
    let kind = v.name().ok_or("tree nodes are Clip(..), Blend2(..), Blend1D(..), Blend2D(..), Add(..), TimeScale(..) or StateMachine(..)")?;
    let param = |k: &str| -> Result<String, String> { v.get(k).and_then(|p| p.as_str()).filter(|p| !p.is_empty()).map(str::to_string).ok_or_else(|| format!("{kind} needs {k}: \"name\"")) };
    let child = |k: &str| -> Result<Box<BlendNode>, String> { Ok(Box::new(parse_node(v.get(k).ok_or_else(|| format!("{kind} needs {k}"))?, depth + 1)?)) };
    let sync = v.get("sync").and_then(|x| x.as_bool()).unwrap_or(true);
    Ok(match kind {
        "Clip" => {
            let name = match v.items().first().and_then(|x| x.as_str()) {
                Some(n) => n.to_string(),
                None => param("name")?,
            };
            BlendNode::Clip { name, speed: v.get("speed").and_then(|x| x.as_f32()).unwrap_or(1.0) }
        }
        "Blend2" => BlendNode::Blend2 { param: param("param")?, a: child("a")?, b: child("b")? },
        "Blend1D" => {
            let mut points = Vec::new();
            for p in v.get("points").map(|p| p.items()).unwrap_or(&[]) {
                let it = p.items();
                let at = it.first().and_then(|x| x.as_f32()).ok_or("Blend1D points are (position, node)")?;
                points.push((at, parse_node(it.get(1).ok_or("Blend1D points are (position, node)")?, depth + 1)?));
            }
            if points.is_empty() {
                return Err("Blend1D needs points".into());
            }
            BlendNode::Blend1D { param: param("param")?, points, sync }
        }
        "Blend2D" => {
            let mut points = Vec::new();
            for p in v.get("points").map(|p| p.items()).unwrap_or(&[]) {
                let it = p.items();
                let at = it.first().and_then(|x| x.floats::<2>()).ok_or("Blend2D points are ((x, y), node)")?;
                points.push((Vec2::new(at[0], at[1]), parse_node(it.get(1).ok_or("Blend2D points are ((x, y), node)")?, depth + 1)?));
            }
            if points.is_empty() {
                return Err("Blend2D needs points".into());
            }
            BlendNode::Blend2D { x: param("x")?, y: param("y")?, points, sync }
        }
        "Add" => {
            let add = child("add")?;
            if !matches!(*add, BlendNode::Clip { .. }) {
                return Err("Add: add must be a Clip".into());
            }
            BlendNode::Add { param: param("param")?, base: child("base")?, add }
        }
        "TimeScale" => BlendNode::TimeScale { param: param("param")?, input: child("input")? },
        "Layer" => {
            let bones: Vec<String> = v.get("bones").map(|b| b.items()).unwrap_or(&[]).iter().filter_map(|b| b.as_str()).map(str::to_string).collect();
            if bones.is_empty() {
                return Err("Layer needs bones: [\"Spine\", ..] (the layer covers them and the bones below)".into());
            }
            BlendNode::Layer { param: param("param")?, base: child("base")?, layer: child("layer")?, bones }
        }
        "StateMachine" => {
            let mut states: Vec<(String, BlendNode)> = Vec::new();
            for (name, node) in v.get("states").map(|s| s.fields()).unwrap_or(&[]) {
                if states.iter().any(|s| s.0 == *name) {
                    return Err(format!("state '{name}' is there twice"));
                }
                states.push((name.clone(), parse_node(node, depth + 1).map_err(|e| format!("state '{name}': {e}"))?));
            }
            if states.is_empty() {
                return Err("StateMachine needs states: {\"name\": node, ..}".into());
            }
            let find = |n: &str| states.iter().position(|s| s.0 == n).ok_or_else(|| format!("no state '{n}'"));
            let start = match v.get("start").and_then(|x| x.as_str()) {
                Some(n) => find(n)?,
                None => 0,
            };
            let mut transitions = Vec::new();
            for t in v.get("transitions").map(|t| t.items()).unwrap_or(&[]) {
                let from = match t.get("from").and_then(|x| x.as_str()) {
                    None | Some("*") => None,
                    Some(n) => Some(find(n)?),
                };
                let to = find(t.get("to").and_then(|x| x.as_str()).ok_or("transitions need to: \"state\"")?)?;
                let condition = t.get("condition").and_then(|x| x.as_str()).filter(|c| !c.is_empty()).map(str::to_string);
                let at_end = t.get("at_end").and_then(|x| x.as_bool()).unwrap_or(false);
                let fade = t.get("fade").and_then(|x| x.as_f32()).unwrap_or(0.0).max(0.0);
                transitions.push(Transition { from, to, fade, condition, at_end });
            }
            // Editor layout: {"state": (x, y)}.
            let mut positions = Vec::new();
            if let Some(p) = v.get("positions") {
                positions = states.iter().map(|(n, _)| p.get(n).and_then(|x| x.floats::<2>()).map(|a| Vec2::new(a[0], a[1])).unwrap_or(Vec2::new(f32::NAN, f32::NAN))).collect();
            }
            BlendNode::StateMachine(Box::new(StateMachine { states, start, transitions, positions }))
        }
        other => return Err(format!("unknown tree node '{other}'")),
    })
}

fn node_to_value(n: &BlendNode) -> Value {
    let s = |x: &str| Value::str(x);
    match n {
        BlendNode::Clip { name, speed } => {
            if *speed == 1.0 {
                Value::Tuple(Some("Clip".into()), vec![s(name)])
            } else {
                Value::st("Clip", vec![("name", s(name)), ("speed", Value::num(*speed))])
            }
        }
        BlendNode::Blend2 { param, a, b } => Value::st("Blend2", vec![("param", s(param)), ("a", node_to_value(a)), ("b", node_to_value(b))]),
        BlendNode::Blend1D { param, points, sync } => Value::st(
            "Blend1D",
            vec![("param", s(param)), ("sync", Value::Bool(*sync)), ("points", Value::List(points.iter().map(|(x, n)| Value::Tuple(None, vec![Value::num(*x), node_to_value(n)])).collect()))],
        ),
        BlendNode::Blend2D { x, y, points, sync } => Value::st(
            "Blend2D",
            vec![("x", s(x)), ("y", s(y)), ("sync", Value::Bool(*sync)), ("points", Value::List(points.iter().map(|(p, n)| Value::Tuple(None, vec![Value::tup(&[p.x, p.y]), node_to_value(n)])).collect()))],
        ),
        BlendNode::Add { param, base, add } => Value::st("Add", vec![("param", s(param)), ("base", node_to_value(base)), ("add", node_to_value(add))]),
        BlendNode::TimeScale { param, input } => Value::st("TimeScale", vec![("param", s(param)), ("input", node_to_value(input))]),
        BlendNode::Layer { param, base, layer, bones } => Value::st(
            "Layer",
            vec![("param", s(param)), ("bones", Value::List(bones.iter().map(|b| s(b)).collect())), ("base", node_to_value(base)), ("layer", node_to_value(layer))],
        ),
        BlendNode::StateMachine(sm) => {
            let name = |i: usize| sm.states.get(i).map(|x| x.0.as_str()).unwrap_or("");
            let transitions = sm
                .transitions
                .iter()
                .map(|t| {
                    let mut f = vec![("from".to_string(), s(t.from.map(name).unwrap_or("*"))), ("to".to_string(), s(name(t.to)))];
                    if t.fade > 0.0 {
                        f.push(("fade".into(), Value::num(t.fade)));
                    }
                    if let Some(c) = &t.condition {
                        f.push(("condition".into(), s(c)));
                    }
                    if t.at_end {
                        f.push(("at_end".into(), Value::Bool(true)));
                    }
                    Value::Struct(None, f)
                })
                .collect();
            let mut f = vec![("start", s(name(sm.start))), ("states", Value::Map(sm.states.iter().map(|(n, x)| (n.clone(), node_to_value(x))).collect())), ("transitions", Value::List(transitions))];
            let placed: Vec<(String, Value)> = sm.states.iter().zip(&sm.positions).filter(|(_, p)| p.x.is_finite() && p.y.is_finite()).map(|((n, _), p)| (n.clone(), Value::tup(&[p.x.round(), p.y.round()]))).collect();
            if !placed.is_empty() {
                f.push(("positions", Value::Map(placed)));
            }
            Value::st("StateMachine", f)
        }
    }
}

/// Text form of an animation tree.
pub fn graph_to_ron(g: &AnimGraph) -> String {
    rail_assets::to_ron(&Value::st("AnimationTree", vec![("animations", Value::List(g.animations.iter().map(|a| Value::str(a)).collect())), ("root", node_to_value(&g.root))]))
}

/// A new animation tree: one state machine with an "idle" state.
pub fn empty_graph_ron() -> String {
    graph_to_ron(&AnimGraph {
        animations: Vec::new(),
        root: BlendNode::StateMachine(Box::new(StateMachine { states: vec![("idle".into(), BlendNode::Clip { name: "idle".into(), speed: 1.0 })], start: 0, transitions: Vec::new(), positions: Vec::new() })),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animation_files_round_trip() {
        let src = r#"Animation(length: 2, loop: true, tracks: [
            Track(target: "Door", prop: Position, keys: [(0, (0, 0, 0)), (1, (0, 2))]),
            Track(target: "Door", prop: RotationDegrees, keys: [(0, (0, 0, 0)), (1, (0, 90, 0))]),
            Track(target: "Lamp", prop: Visible, keys: [(0, true), (0.5, false)]),
            Track(target: "Hero:Hips", prop: Rotation, interp: Step, keys: [(0, (0, 0, 0, 1))]),
            Track(target: "Sun", prop: Intensity, keys: [(0, 1), (2, 0.2)]),
        ], events: [(time: 1.5, method: "late"), (time: 1.0, target: "Door", method: "on_opened")])"#;
        let c = parse_clip(src, "open").unwrap();
        assert_eq!((c.name.as_str(), c.length, c.looping, c.tracks.len()), ("open", 2.0, true, 5));
        assert_eq!(c.tracks[0].values[1], Vec4::new(0.0, 2.0, 0.0, 0.0), "2D key gets z = 0");
        let q = c.tracks[1].sample(1.0).unwrap();
        let want = Quat::from_axis_angle(Vec3::Y, std::f32::consts::FRAC_PI_2);
        assert!(Quat::new(q.x, q.y, q.z, q.w).dot(want).abs() > 0.9999);
        assert_eq!(c.tracks[2].sample(0.7).unwrap().x, 0.0);
        assert_eq!(c.tracks[2].sample(0.3).unwrap().x, 1.0);
        assert_eq!(c.events[0].method, "on_opened", "events sorted by time");
        assert_eq!(c.events[1].target, ".");
        assert_eq!(c.events_between(0.5, 1.0).count(), 1);
        let again = parse_clip(&clip_to_ron(&c), "open").unwrap();
        assert_eq!(again.tracks.len(), 5);
        for (a, b) in again.tracks.iter().zip(&c.tracks) {
            assert_eq!((a.prop, a.interp, &a.times, &a.target), (b.prop, b.interp, &b.times, &b.target));
            for (x, y) in a.values.iter().zip(&b.values) {
                let d = *x - *y;
                assert!(d.x.abs() + d.y.abs() + d.z.abs() + d.w.abs() < 1e-5);
            }
        }
        assert_eq!(again.events, c.events);
        // Length defaults to the last key.
        let short = parse_clip(r#"Animation(tracks: [Track(target: ".", prop: Scale, keys: [(0.25, (1, 1, 1))])])"#, "s").unwrap();
        assert_eq!((short.length, short.looping), (0.25, false));
        assert!(parse_clip("Animation(tracks: [Track(target: \"a\", prop: Wobble, keys: [])])", "x").is_err());
        assert!(parse_clip("Animation(tracks: [Track(target: \"a\", prop: Position, keys: [(1, (0,0,0)), (0, (0,0,0))])])", "x").is_err());
        assert!(parse_clip("Animation(tracks: [Track(target: \"a\", prop: Rotation, keys: [(0, (0, 90, 0))])])", "x").is_err());
        assert!(parse_clip(&empty_clip_ron(1.0), "e").unwrap().tracks.is_empty());
    }

    #[test]
    fn tree_files_round_trip() {
        let src = r#"AnimationTree(
            animations: ["hero.glb", "wave.ranim"],
            root: StateMachine(
                start: "move",
                states: {
                    "move": Blend1D(param: "speed", points: [(0, Clip("idle")), (3, Clip(name: "walk", speed: 1.2)), (8, Clip("run"))]),
                    "jump": TimeScale(param: "rate", input: Clip("jump")),
                    "aim": Blend2D(x: "ax", y: "ay", sync: false, points: [((0, 0), Clip("idle")), ((1, 0), Blend2(param: "w", a: Clip("walk"), b: Clip("run")))]),
                    "wave": Add(param: "amount", base: Clip("idle"), add: Clip("wave")),
                },
                transitions: [
                    (from: "move", to: "jump", fade: 0.1, condition: "jumping"),
                    (from: "jump", to: "move", fade: 0.2, at_end: true),
                    (from: "*", to: "wave", condition: "waving"),
                ],
                positions: {"move": (0, 0), "jump": (200, 0), "aim": (0, 120), "wave": (200, 120)},
            ),
        )"#;
        let g = parse_graph(src).unwrap();
        assert_eq!(g.animations, vec!["hero.glb".to_string(), "wave.ranim".to_string()]);
        let BlendNode::StateMachine(sm) = &g.root else { panic!() };
        assert_eq!(sm.states.iter().map(|s| s.0.as_str()).collect::<Vec<_>>(), ["move", "jump", "aim", "wave"]);
        assert_eq!(sm.transitions[2].from, None);
        assert!(sm.transitions[1].at_end);
        let mut clips = Vec::new();
        g.root.clip_names(&mut clips);
        assert_eq!(clips, ["idle", "walk", "run", "jump", "wave"]);
        let again = parse_graph(&graph_to_ron(&g)).unwrap();
        assert_eq!(again, g);
        assert!(parse_graph(&empty_graph_ron()).is_ok());
        for bad in [
            r#"AnimationTree(root: StateMachine(states: {"a": Clip("x")}, transitions: [(to: "b")]))"#,
            r#"AnimationTree(root: Add(param: "p", base: Clip("a"), add: Blend2(param: "w", a: Clip("a"), b: Clip("b"))))"#,
            r#"AnimationTree(root: Blend1D(param: "s", points: []))"#,
            r#"AnimationTree(root: Wobble())"#,
            r#"AnimationTree()"#,
        ] {
            assert!(parse_graph(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn layer_nodes_are_read_and_written() {
        let src = r#"AnimationTree(animations: ["a.ranim"], root: Layer(param: "aim", bones: ["Spine", "Neck"], base: Clip("run"), layer: Clip("shoot")))"#;
        let g = parse_graph(src).unwrap();
        let rail_render::BlendNode::Layer { param, bones, .. } = &g.root else { panic!("{:?}", g.root) };
        assert_eq!((param.as_str(), bones.as_slice()), ("aim", ["Spine".to_string(), "Neck".to_string()].as_slice()));
        assert_eq!(parse_graph(&graph_to_ron(&g)).unwrap(), g);
        assert!(parse_graph(r#"AnimationTree(animations: [], root: Layer(param: "aim", bones: [], base: Clip("a"), layer: Clip("b")))"#).unwrap_err().contains("bones"));
    }
}
