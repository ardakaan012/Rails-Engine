//! Golden tests for the parser, type checker and VM, a test for each engine
//! API function, hot reload, and a small benchmark.

use super::*;
use crate::{NodeScript, ScriptCtx, ScriptHost};
use rail_input::{ActionState, InputMap, Key, RawInput};
use rail_math::{Quat, Vec3};
use rail_render::{MeshHandle, Shading};
use rail_scene::{NodeId, NodeKind, SceneTree, Transform};

fn err_of(src: &str) -> ScriptError {
    match compile_source(src) {
        Ok(_) => panic!("expected an error for:\n{src}"),
        Err(e) => e,
    }
}

fn mesh() -> NodeKind {
    NodeKind::MeshInstance { mesh: MeshHandle(0), tint: Vec3::ONE, shading: Shading::Flat, material: None }
}

/// A tree with Main / Cube (mesh) / Cube/Child and a Wall mesh at x = 3.
fn world() -> (SceneTree, NodeId, NodeId, NodeId) {
    let mut t = SceneTree::new(64);
    let root = t.root();
    let main = t.add(root, "Main", NodeKind::Node3D, Transform::default()).unwrap();
    let cube = t.add(main, "Cube", mesh(), Transform::default()).unwrap();
    t.add(cube, "Child", NodeKind::Node3D, Transform::default()).unwrap();
    let wall = t.add(main, "Wall", mesh(), Transform::from_pos(Vec3::new(3.0, 0.0, 0.0))).unwrap();
    t.update_transforms();
    (t, main, cube, wall)
}

/// Run `src` on the Cube for `frames` frames of 0.1 s; returns host + tree.
fn run(src: &str, frames: usize) -> (ScriptHost, SceneTree, NodeId) {
    let (mut tree, _, cube, _) = world();
    let mut host = ScriptHost::new();
    host.attach_source(cube, "test.rail", src, Vec::new()).unwrap();
    for _ in 0..frames {
        host.update(&mut tree, 0.1, None);
    }
    (host, tree, cube)
}

fn log_of(src: &str, frames: usize) -> Vec<String> {
    let (host, ..) = run(src, frames);
    assert!(host.errors.is_empty(), "{:#?}", host.errors);
    host.log.iter().map(|l| l.trim_start_matches("[Cube] ").to_string()).collect()
}

// ------------------------------------------------------------ parser + checker

#[test]
fn golden_type_errors() {
    let cases: &[(&str, (u32, u32), &str)] = &[
        ("@export var speed := 1.0\nfunc update(delta):\n    rotation.y += sped * delta\n", (3, 19), "did you mean 'speed'?"),
        ("func ready():\n    var a: int = \"x\"\n", (2, 18), "declared as int"),
        ("func ready():\n    print(\"a\" + 1)\n", (2, 15), "str(...)"),
        ("func ready():\n    var v := Vec3(1, 2, 3)\n    print(v.w)\n", (3, 12), "Vec3 has no property 'w'"),
        ("func ready():\n    Input.is_action_presed(\"x\")\n", (2, 10), "did you mean 'is_action_pressed'?"),
        ("func f(a, b):\n    pass\nfunc ready():\n    f(1)\n", (4, 6), "takes 2 arguments"),
        ("const A := 1\nfunc ready():\n    A = 2\n", (3, 5), "constant"),
        ("func ready() -> int:\n    return \"x\"\n", (2, 12), "returns int"),
        ("func update():\n    pass\n", (1, 1), "func update(delta):"),
        ("@export var x\n", (1, 1), "needs a type"),
        ("func ready():\n    break\n", (2, 5), "inside a loop"),
        ("var x: Vecc3\n", (1, 8), "did you mean 'Vec3'?"),
        ("func ready():\n    var a := 1\n    var a := 2\n", (3, 5), "already declared"),
        ("func ready():\n    prnt(1)\n", (2, 5), "did you mean 'print'?"),
        ("signal hit\nfunc ready():\n    print(hit.x)\n", (3, 14), "is a signal"),
    ];
    for (src, (line, col), needle) in cases {
        let e = err_of(src);
        let text = format!("{e}");
        assert_eq!((e.pos.line, e.pos.col), (*line, *col), "position for:\n{src}\n-> {text}");
        assert!(text.contains(needle), "message for:\n{src}\n-> {text}\n(expected '{needle}')");
    }
}

#[test]
fn errors_render_with_a_caret_and_never_panic() {
    let src = "@export var speed := 1.0\nfunc update(delta):\n    rotation.y += sped * delta\n";
    let r = err_of(src).render("scripts/cube.rail", src);
    assert!(r.starts_with("scripts/cube.rail:3:19: unknown name 'sped' — did you mean 'speed'?"), "{r}");
    assert!(r.ends_with("\n                      ^"), "{r:?}");
    // Garbage in, error out (no panic).
    for junk in ["func", "func (", "@", "$", "var = 3", "func f():\n  if :\n", "match", ")))", "func f():\n    match x:\n", "\"", "func f(): return return"] {
        assert!(compile_source(junk).is_err(), "{junk}");
    }
}

#[test]
fn constants_are_folded() {
    let p = compile_source("const K := 2 * 3 + 1\nvar v := Vec3(1, 2, 3) * 2\nfunc f():\n    return K * 10\n").unwrap();
    assert!(matches!(p.vars[0].default, Val::Int(7)));
    assert!(matches!(p.vars[1].default, Val::Vec3(v) if v == Vec3::new(2.0, 4.0, 6.0)));
    let f = &p.funcs[p.func("f").unwrap()];
    assert!(matches!(f.code[0], compile::Op::Const(k) if matches!(p.consts[k as usize], Val::Int(70))), "{:?}", f.code);
}

#[test]
fn script_info_for_the_editor() {
    let info = inspect("extends Node3D\nsignal hit(damage: int)\n@export var speed: float = 90\n@export_range(0, 10, 0.5) var jump := 4.0\n@export var tint := Color(1, 0.5, 0)\nvar hidden := 1\nfunc ready():\n    pass\n").unwrap();
    assert_eq!(info.extends.as_deref(), Some("Node3D"));
    assert_eq!(info.exports.len(), 3);
    assert_eq!(info.exports[0].name, "speed");
    assert_eq!(info.exports[0].ty, Ty::Float);
    assert_eq!(info.exports[0].default, rail_assets::Value::Num(90.0));
    assert_eq!(info.exports[1].range, Some((0.0, 10.0, 0.5)));
    assert_eq!(info.exports[2].ty, Ty::Color);
    assert_eq!(info.signals[0].0, "hit");
    assert_eq!(info.functions, ["ready"]);
    assert!(is_v2("func ready():\n    pass") && !is_v2("fn process(dt) { }") && is_v2("# empty"));
}

// ------------------------------------------------------------ VM

#[test]
fn control_flow_and_values() {
    let log = log_of(
        r#"
var total := 0
func ready():
    for i in range(5):
        if i == 3:
            continue
        total += i
    print(total)
    var n := 0
    while true:
        n += 1
        if n >= 4:
            break
    print(n)
    for i in range(10, 0, -3):
        print(i)
    var words := ["a", "b"]
    words.append("c")
    for w in words:
        print(w)
    var d := {"hp": 3}
    d["hp"] += 2
    d.name = "x"
    print(d["hp"], " ", d.name, " ", d.has("hp"), " ", len(d))
    match total:
        1, 2:
            print("small")
        7:
            print("seven")
        _:
            print("other")
    print(fib(10), " ", 7 / 2, " ", 7.0 / 2, " ", 7 % 3, " ", -2.5)
    print("%s is %s" % ["hp", 5])
    var v := Vec3(1, 2, 3) + Vec3(1, 1, 1) * 2
    v.y = 10
    print(v, " ", v.length() > 10, " ", clamp(15, 0, 10), " ", lerp(0.0, 10.0, 0.25))
    print(not false and (1 < 2 or bad()))

func bad():
    print("never")
    return true

func fib(n: int) -> int:
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)
"#,
        1,
    );
    assert_eq!(
        log,
        ["7", "4", "10", "7", "4", "1", "a", "b", "c", "5 x true 2", "seven", "55 3 3.5 1 -2.5", "hp is 5", "(3.0, 10.0, 5.0) true 10 2.5", "true"]
    );
}

#[test]
fn runtime_errors_stop_the_call_not_the_game() {
    let (host, ..) = run("func update(delta):\n    var a := []\n    print(a[3])\n", 2);
    assert_eq!(host.errors.len(), 2, "one error per frame");
    assert!(host.errors[0].starts_with("test.rail:3:12: index 3 is out of range (size 0)"), "{}", host.errors[0]);
    assert!(host.errors[0].contains("\n    "), "rendered with the source line");
}

#[test]
fn endless_loops_hit_the_budget() {
    let (host, ..) = run("func ready():\n    while true:\n        pass\n", 1);
    assert!(host.errors[0].contains("ran too long"), "{:?}", host.errors);
    let (host, ..) = run("func f():\n    f()\nfunc ready():\n    f()\n", 1);
    assert!(host.errors[0].contains("nested calls"), "{:?}", host.errors);
}

#[test]
fn await_wait_and_signals() {
    let log = log_of(
        r#"
signal done(value: int)
func ready():
    print("start")
    await wait(0.25)
    print("after wait")
    emit("done", 42)

func update(delta):
    pass
"#,
        5,
    );
    assert_eq!(log, ["start", "after wait"]);

    // A second script gets the first one's signal through a connection.
    let (mut tree, _, cube, wall) = world();
    let mut host = ScriptHost::new();
    host.attach_source(cube, "a.rail", "signal ping(n: int)\nvar sent := false\nfunc update(delta):\n    if not sent and Time.now() > 0.15:\n        sent = true\n        ping.emit(7)\n", Vec::new()).unwrap();
    host.attach_source(wall, "b.rail", "func ready():\n    get_node(\"../Cube\").connect(\"ping\", self, \"on_ping\")\nfunc on_ping(n):\n    print(\"got \", n)\n", Vec::new()).unwrap();
    for _ in 0..4 {
        host.update(&mut tree, 0.1, None);
    }
    assert!(host.errors.is_empty(), "{:?}", host.errors);
    assert_eq!(host.log, ["[Wall] got 7"]);
}

#[test]
fn await_a_signal_of_this_node() {
    let log = log_of("signal go\nvar t := 0.0\nfunc ready():\n    await go\n    print(\"went\")\nfunc update(delta):\n    t += delta\n    if t > 0.2 and t < 0.35:\n        go.emit()\n", 6);
    assert_eq!(log, ["went"]);
}

// ------------------------------------------------------------ engine API

#[test]
fn node_properties() {
    let (_, tree, cube) = run(
        "extends Node3D\nfunc ready():\n    position = Vec3(1, 2, 3)\n    position.x += 1\n    rotation_degrees.y = 90\n    scale = Vec3(2, 2, 2)\n    visible = false\n    color = Color(1, 0, 0)\n    print(name, global_position)\n",
        1,
    );
    let t = tree.local(cube).unwrap();
    assert_eq!(t.pos, Vec3::new(2.0, 2.0, 3.0));
    assert!((api::to_euler(t.rot).y.to_degrees() - 90.0).abs() < 1e-3);
    assert_eq!(t.scale, Vec3::splat(2.0));
    assert!(!tree.get(cube).unwrap().visible);
    assert!(matches!(tree.get(cube).unwrap().kind, NodeKind::MeshInstance { tint, .. } if tint == Vec3::new(1.0, 0.0, 0.0)));
}

#[test]
fn node_tree_groups_and_requests() {
    let (host, tree, cube) = run(
        r#"
func ready():
    print($Child.name, " ", get_node("../Wall").name, " ", get_parent().name, " ", get_children().size())
    add_to_group("red")
    print(is_in_group("red"), " ", get_tree_group("red").size())
    remove_from_group("red")
    print(is_in_group("red"))
    $Child.visible = false
    spawn_scene("res://coin.rscn")
    play_sound("res://hit.wav")
    play_animation("jump")
    change_scene("res://level2.rscn")
    $Child.queue_free()
"#,
        1,
    );
    assert!(host.errors.is_empty(), "{:?}", host.errors);
    assert_eq!(host.log, ["[Cube] Child Wall Main 1", "[Cube] true 1", "[Cube] false"]);
    let child = tree.children(cube).next().unwrap();
    assert!(!tree.get(child).unwrap().visible);
    let r = &host.bus.requests;
    assert!(matches!(&r[0], api::Request::Spawn { path, .. } if path == "res://coin.rscn"));
    assert!(matches!(&r[1], api::Request::Sound(p) if p == "res://hit.wav"));
    assert!(matches!(&r[2], api::Request::Animation(_, a) if a == "jump"));
    assert!(matches!(&r[3], api::Request::ChangeScene(p) if p == "res://level2.rscn"));
    assert_eq!(r[4], api::Request::Free(child));
    let (host, ..) = run("func ready():\n    get_node(\"Nope\")\n", 1);
    assert!(host.errors[0].contains("no node at 'Nope'"), "{:?}", host.errors);
}

#[test]
fn move_and_collide_and_raycast() {
    // The wall's box starts at x = 2.5; the cube's ends at 0.5 + x.
    let (host, tree, cube) = run(
        "func ready():\n    print(move_and_collide(Vec3(1, 0, 0)))\n    print(move_and_collide(Vec3(5, 0, 0)))\n    var hit = raycast(Vec3(3, 5, 0), Vec3(3, -5, 0))\n    print(hit.node.name)\n    print(raycast(Vec3(0, 5, 0), Vec3(0, 6, 0)).size())\n    print(raycast(Vec3(3, 5, 0), Vec3(3, -5, 0), 1).size(), \" \", raycast(Vec3(3, 5, 0), Vec3(3, -5, 0), 2).size())\n",
        1,
    );
    assert!(host.errors.is_empty(), "{:?}", host.errors);
    assert_eq!(host.log[0], "[Cube] false");
    assert_eq!(host.log[1], "[Cube] true");
    let x = tree.local(cube).unwrap().pos.x;
    // Within a millimetre of touching (moves allow that much overlap, so
    // resting on floors and sliding along walls stay smooth).
    assert!((1.95..=2.0015).contains(&x), "stopped at the wall, x = {x}");
    // With a mask only bodies are hit: the wall is a loose mesh.
    assert_eq!(&host.log[2..], ["[Cube] Wall", "[Cube] 0", "[Cube] 0 0"]);
}

#[test]
fn physics_bodies_slide_land_and_filter_layers() {
    use rail_scene::{Body, Shape};
    let shape = |half: Vec3| NodeKind::CollisionShape { shape: Shape::Box { half }, flat: false, disabled: false };
    let mut t = SceneTree::new(64);
    let root = t.root();
    let hero = t.add(root, "Hero", NodeKind::KinematicBody { body: Body::DEFAULT }, Transform::from_pos(Vec3::new(0.0, 2.0, 0.0))).unwrap();
    t.add(hero, "Shape", shape(Vec3::splat(0.5)), Transform::default()).unwrap();
    let floor = t.add(root, "Floor", NodeKind::StaticBody { body: Body::DEFAULT }, Transform::from_pos(Vec3::new(0.0, -0.5, 0.0))).unwrap();
    t.add(floor, "Shape", shape(Vec3::new(20.0, 0.5, 20.0)), Transform::default()).unwrap();
    // A wall on layer 2: the hero's mask (layer 1) ignores it.
    let ghost = t.add(root, "Ghost", NodeKind::StaticBody { body: Body { layer: 2, ..Body::DEFAULT } }, Transform::from_pos(Vec3::new(2.0, 1.0, 0.0))).unwrap();
    t.add(ghost, "Shape", shape(Vec3::new(0.25, 2.0, 2.0)), Transform::default()).unwrap();
    // An area never blocks.
    t.add(root, "Zone", NodeKind::Area { half: Vec3::splat(1.0), mask: u32::MAX }, Transform::from_pos(Vec3::new(3.0, 1.0, 0.0))).unwrap();
    // A wall on layer 1 does.
    let wall = t.add(root, "Wall", NodeKind::StaticBody { body: Body::DEFAULT }, Transform::from_pos(Vec3::new(5.0, 1.0, 0.0))).unwrap();
    t.add(wall, "Shape", shape(Vec3::new(0.25, 2.0, 2.0)), Transform::default()).unwrap();
    t.update_transforms();
    let mut host = ScriptHost::new();
    let src = "var vel := Vec3(4, 0, 0)\nfunc update(delta):\n    vel.y -= 9.8 * delta\n    vel = move_and_slide(vel)\n    if is_on_floor():\n        print(\"floor\")\n";
    host.attach_source(hero, "hero.rail", src, Vec::new()).unwrap();
    for _ in 0..60 {
        host.update(&mut t, 1.0 / 30.0, None);
    }
    assert!(host.errors.is_empty(), "{:?}", host.errors);
    let p = t.local(hero).unwrap().pos;
    assert!((p.y - 0.5).abs() < 0.02, "standing on the floor: {p:?}");
    assert!((p.x - 4.25).abs() < 0.02, "through the ghost and the zone, stopped by the wall: {p:?}");
    assert!(host.log.iter().any(|l| l.ends_with("floor")));
}

#[test]
fn shapes_switch_off_and_bodies_change_layers() {
    use rail_scene::{Body, Shape};
    let mut t = SceneTree::new(16);
    let root = t.root();
    let wall = t.add(root, "Wall", NodeKind::StaticBody { body: Body::DEFAULT }, Transform::from_pos(Vec3::new(3.0, 0.0, 0.0))).unwrap();
    t.add(wall, "Shape", NodeKind::CollisionShape { shape: Shape::Box { half: Vec3::splat(1.0) }, flat: false, disabled: false }, Transform::default()).unwrap();
    let eye = t.add(root, "Eye", NodeKind::Node3D, Transform::default()).unwrap();
    t.update_transforms();
    let mut host = ScriptHost::new();
    let src = "func ready():\n    var w = get_node(\"../Wall\")\n    print(raycast(Vec3(0, 0, 0), Vec3(9, 0, 0), 1).size())\n    w.collision_layer = 4\n    print(w.collision_layer, \" \", w.collision_mask, \" \", raycast(Vec3(0, 0, 0), Vec3(9, 0, 0), 1).size(), \" \", raycast(Vec3(0, 0, 0), Vec3(9, 0, 0), 4).size())\n    w.get_node(\"Shape\").disabled = true\n    print(w.get_node(\"Shape\").disabled, \" \", raycast(Vec3(0, 0, 0), Vec3(9, 0, 0)).size())\n";
    host.attach_source(eye, "eye.rail", src, Vec::new()).unwrap();
    host.update(&mut t, 1.0 / 60.0, None);
    assert!(host.errors.is_empty(), "{:?}", host.errors);
    assert_eq!(host.log, ["[Eye] 3", "[Eye] 4 1 0 3", "[Eye] true 0"]);
}

/// A capsule character (radius 0.3, height 1.8) at `x`, standing height `y`.
fn character(t: &mut SceneTree, x: f32, y: f32) -> NodeId {
    use rail_scene::{Body, Shape};
    let root = t.root();
    let hero = t.add(root, "Hero", NodeKind::KinematicBody { body: Body::DEFAULT }, Transform::from_pos(Vec3::new(x, y, 0.0))).unwrap();
    t.add(hero, "Shape", NodeKind::CollisionShape { shape: Shape::Capsule { radius: 0.3, height: 1.8 }, flat: false, disabled: false }, Transform::default()).unwrap();
    hero
}

fn static_box(t: &mut SceneTree, name: &str, pos: Vec3, rot: Quat, half: Vec3) -> NodeId {
    use rail_scene::{Body, Shape};
    let root = t.root();
    let b = t.add(root, name, NodeKind::StaticBody { body: Body::DEFAULT }, Transform { pos, rot, ..Transform::default() }).unwrap();
    t.add(b, "Shape", NodeKind::CollisionShape { shape: Shape::Box { half }, flat: false, disabled: false }, Transform::default()).unwrap();
    b
}

const WALKER: &str = "var vel := Vec3(0, 0, 0)\nvar walk := 0.0\nfunc update(delta):\n    vel.x = walk\n    vel.y -= 9.8 * delta\n    vel = move_and_slide(vel)\n    if is_on_wall():\n        print(\"wall\")\n    if is_on_ceiling():\n        print(\"ceiling\")\n    if is_on_floor():\n        print(\"floor\")\n";

#[test]
fn characters_climb_steps_and_stop_at_walls() {
    let mut t = SceneTree::new(64);
    static_box(&mut t, "Ground", Vec3::new(0.0, -0.5, 0.0), Quat::IDENTITY, Vec3::new(20.0, 0.5, 20.0));
    // A 0.25 m step from x = 2, then a 1 m wall at x = 6.
    static_box(&mut t, "Step", Vec3::new(4.0, 0.125, 0.0), Quat::IDENTITY, Vec3::new(2.0, 0.125, 2.0));
    static_box(&mut t, "Wall", Vec3::new(6.5, 0.75, 0.0), Quat::IDENTITY, Vec3::new(0.5, 0.75, 2.0));
    let hero = character(&mut t, 0.0, 0.9);
    t.update_transforms();
    let mut host = ScriptHost::new();
    host.attach_source(hero, "walk.rail", &WALKER.replace("var walk := 0.0", "var walk := 3.0"), Vec::new()).unwrap();
    for _ in 0..180 {
        host.update(&mut t, 1.0 / 60.0, None);
    }
    assert!(host.errors.is_empty(), "{:?}", host.errors);
    let p = t.local(hero).unwrap().pos;
    assert!((p.y - 1.15).abs() < 0.03, "up on the step: {p:?}");
    assert!((p.x - 5.7).abs() < 0.03, "stopped by the wall: {p:?}");
    assert!(host.log.iter().any(|l| l.ends_with("wall")) && host.log.last().is_some_and(|l| l.ends_with("floor")), "{:?}", &host.log[host.log.len().saturating_sub(4)..]);
    assert!(!host.log.iter().any(|l| l.ends_with("ceiling")));
}

#[test]
fn characters_stand_on_slopes_and_walk_up_them() {
    let mut t = SceneTree::new(64);
    // 30° slope rising toward +x, its top surface through the origin.
    let rot = Quat::from_axis_angle(Vec3::Z, 30f32.to_radians());
    let n = rot.rotate(Vec3::Y);
    static_box(&mut t, "Slope", -n * 0.5, rot, Vec3::new(20.0, 0.5, 20.0));
    // A 60° slope is a wall.
    let steep = Quat::from_axis_angle(Vec3::Z, 60f32.to_radians());
    let ns = steep.rotate(Vec3::Y);
    static_box(&mut t, "Steep", Vec3::new(0.0, 0.0, 30.0) - ns * 0.5, steep, Vec3::new(20.0, 0.5, 2.0));
    let still = character(&mut t, 0.0, 1.2);
    let climber = character(&mut t, -2.0, 0.0);
    t.set_local(climber, Transform::from_pos(Vec3::new(-2.0, 0.0, 5.0)));
    let slider = character(&mut t, 0.0, 1.2);
    t.set_local(slider, Transform::from_pos(Vec3::new(0.0, 1.2, 30.0)));
    t.update_transforms();
    let mut host = ScriptHost::new();
    host.attach_source(still, "still.rail", WALKER, Vec::new()).unwrap();
    host.attach_source(climber, "climb.rail", &WALKER.replace("var walk := 0.0", "var walk := 2.0"), Vec::new()).unwrap();
    host.attach_source(slider, "slide.rail", WALKER, Vec::new()).unwrap();
    for _ in 0..30 {
        host.update(&mut t, 1.0 / 60.0, None);
    }
    let x0 = t.local(still).unwrap().pos.x;
    let c0 = t.local(climber).unwrap().pos;
    for _ in 0..120 {
        host.update(&mut t, 1.0 / 60.0, None);
    }
    assert!(host.errors.is_empty(), "{:?}", host.errors);
    let x1 = t.local(still).unwrap().pos.x;
    assert!((x1 - x0).abs() < 0.02, "standing on a 30° slope does not slide: {x0} -> {x1}");
    let c1 = t.local(climber).unwrap().pos;
    let climbed = c1 - c0;
    assert!(climbed.x > 3.0 && (climbed.y - climbed.x * 30f32.to_radians().tan()).abs() < 0.15, "walked up at full speed: {climbed:?}");
    let s = t.local(slider).unwrap().pos;
    assert!(s.y < 0.0, "a 60° slope is too steep to stand on: {s:?}");
}

#[test]
fn characters_walk_on_mesh_colliders_and_rays_see_them() {
    use rail_scene::{collide, Body};
    use std::sync::Arc;
    let mut t = SceneTree::new(64);
    let root = t.root();
    let ground = t.add(root, "Ground", NodeKind::StaticBody { body: Body::DEFAULT }, Transform::default()).unwrap();
    let (a, b, c, d) = (Vec3::new(-10.0, 0.0, -10.0), Vec3::new(10.0, 0.0, -10.0), Vec3::new(10.0, 0.0, 10.0), Vec3::new(-10.0, 0.0, 10.0));
    // Counter-clockwise seen from above: facing up.
    let mesh = Arc::new(collide::TriMesh::new(vec![[a, c, b], [a, d, c]]));
    let hero = character(&mut t, 0.0, 2.0);
    t.update_transforms();
    let mut host = ScriptHost::new();
    host.bus.meshes = vec![(ground, mesh)];
    let src = format!("{WALKER}\nfunc ray():\n    var hit = raycast(Vec3(1, 5, 0), Vec3(1, -5, 0))\n    print(hit[\"node\"] == get_parent().get_node(\"Ground\"), \" \", hit[\"normal\"], \" \", hit[\"position\"])\n    print(raycast(Vec3(1, 5, 0), Vec3(1, -5, 0), 1)[\"node\"] == get_parent().get_node(\"Ground\"), \" \", raycast(Vec3(1, 5, 0), Vec3(1, -5, 0), 2).size())\n");
    host.attach_source(hero, "walk.rail", &src.replace("var walk := 0.0", "var walk := 1.0"), Vec::new()).unwrap();
    for _ in 0..90 {
        host.update(&mut t, 1.0 / 60.0, None);
    }
    assert!(host.errors.is_empty(), "{:?}", host.errors);
    let p = t.local(hero).unwrap().pos;
    assert!((p.y - 0.9).abs() < 0.02 && p.x > 0.5, "landed and walking on the triangles: {p:?}");
    assert!(host.log.last().is_some_and(|l| l.ends_with("floor")));
    host.bus.calls.push((hero, "ray".into(), Vec::new()));
    host.update(&mut t, 1.0 / 60.0, None);
    assert!(host.log.iter().any(|l| l.ends_with("true (0.0, 1.0, 0.0) (1.0, 0.0, 0.0)")), "{:?}", &host.log[host.log.len().saturating_sub(3)..]);
    // A mask: the ground body is on layer 1, not 2.
    assert!(host.log.last().is_some_and(|l| l.ends_with("true 0")), "{:?}", host.log.last());
}

#[test]
fn input_actions_and_input_events() {
    let (mut tree, _, cube, _) = world();
    let mut map = InputMap::empty();
    let jump = map.register("jump");
    map.bind(jump, Key::Space);
    let mut raw = RawInput::default();
    let mut st = ActionState::default();
    let mut host = ScriptHost::new();
    host.attach_source(
        cube,
        "i.rail",
        "func update(delta):\n    if Input.is_action_just_pressed(\"jump\"):\n        print(\"jump!\")\n    if Input.is_action_pressed(\"jump\"):\n        position.y += 1\n    if Input.is_action_just_released(\"jump\"):\n        print(\"landed\")\nfunc input(event):\n    print(event.action, \" \", event.pressed)\n",
        Vec::new(),
    )
    .unwrap();
    for down in [false, true, true, false] {
        raw.set(Key::Space, down);
        st.update(&map, &raw);
        host.update(&mut tree, 0.1, Some((&map, &st)));
    }
    assert!(host.errors.is_empty(), "{:?}", host.errors);
    assert_eq!(host.log, ["[Cube] jump true", "[Cube] jump!", "[Cube] jump false", "[Cube] landed"]);
    assert_eq!(tree.local(cube).unwrap().pos.y, 2.0);
}

#[test]
fn lifecycle_exports_and_hot_reload() {
    let (mut tree, _, cube, _) = world();
    let mut host = ScriptHost::new();
    let v1 = "extends Node3D\n@export var speed: float = 90.0\nvar frames := 0\nfunc ready():\n    print(\"ready \", speed)\nfunc update(delta):\n    frames += 1\n    rotation_degrees.y += speed * delta\nfunc physics_update(delta):\n    pass\nfunc exit():\n    print(\"bye \", frames)\n";
    host.attach_source(cube, "spin.rail", v1, vec![("speed".into(), rail_assets::Value::Num(10.0))]).unwrap();
    for _ in 0..3 {
        host.update(&mut tree, 0.1, None);
    }
    let yaw = |tree: &SceneTree| api::to_euler(tree.local(cube).unwrap().rot).y.to_degrees();
    assert!((yaw(&tree) - 3.0).abs() < 1e-3, "speed from the scene (10) is used: {}", yaw(&tree));
    // Edit while running: the exported value and other variables are kept.
    let v2 = v1.replace("speed * delta", "speed * delta * 2");
    assert_eq!(host.reload_program("spin.rail", &v2), Ok(1));
    host.update(&mut tree, 0.1, None);
    assert!((yaw(&tree) - 5.0).abs() < 1e-3, "{}", yaw(&tree));
    assert_eq!(host.v2_node(cube).unwrap().var("frames").map(|v| v.to_text()), Some("4".into()));
    // A broken edit is reported and the old code keeps running.
    let e = host.reload_program("spin.rail", "func update(delta)\n    pass\n").unwrap_err();
    assert!(e.starts_with("spin.rail:1:19:"), "{e}");
    host.update(&mut tree, 0.1, None);
    assert!((yaw(&tree) - 7.0).abs() < 1e-3);
    host.shutdown(&mut tree);
    assert_eq!(host.log, ["[Cube] ready 10.0", "[Cube] bye 5"]);
    assert!(host.errors.is_empty(), "{:?}", host.errors);
}

#[test]
fn export_values_from_the_scene_are_checked() {
    let (mut tree, _, cube, _) = world();
    let mut host = ScriptHost::new();
    host.attach_source(cube, "e.rail", "@export var speed: float = 1.0\nfunc ready():\n    print(speed)\n", vec![("sped".into(), rail_assets::Value::Num(3.0)), ("speed".into(), rail_assets::Value::Str("x".into()))]).unwrap();
    host.update(&mut tree, 0.1, None);
    assert_eq!(host.log.len(), 3, "{:?}", host.log);
    assert!(host.log[0].contains("no exported variable with that name"));
    assert!(host.log[1].contains("does not fit its type float"));
    assert_eq!(host.log[2], "[Cube] 1.0");
}

#[test]
fn old_brace_scripts_still_run() {
    let (_, tree, cube) = run("fn process(dt) { set_pos(pos() + vec3(1, 0, 0) * dt) }", 10);
    assert!((tree.local(cube).unwrap().pos.x - 1.0).abs() < 1e-4);
}

// ------------------------------------------------------------ examples + speed

fn example(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/scripts").join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn shipped_examples_compile_and_run() {
    for name in ["rotating_cube.rail", "wasd_mover.rail", "chaser.rail", "coin.rail", "counter.rail"] {
        let src = example(name);
        compile_source(&src).unwrap_or_else(|e| panic!("{}", e.render(name, &src)));
        let (host, ..) = run(&src, 5);
        assert!(host.errors.is_empty(), "{name}: {:?}", host.errors);
    }
}

#[test]
fn benchmark_simple_script_does_not_allocate_per_frame() {
    let (mut tree, _, cube, _) = world();
    let mut host = ScriptHost::new();
    let src = "extends Node3D\n@export var speed: float = 90.0\nfunc update(delta):\n    rotation_degrees.y += speed * delta\n    if position.y > 100:\n        position.y = 0\n    for i in range(4):\n        scale.x = 1.0 + i * 0.0\n";
    host.attach_source(cube, "bench.rail", src, Vec::new()).unwrap();
    host.update(&mut tree, 0.016, None);
    let cap = host.v2_node(cube).unwrap().instance.as_ref().unwrap().fiber_capacity();
    let frames = 20_000;
    let t0 = std::time::Instant::now();
    for _ in 0..frames {
        host.update(&mut tree, 0.016, None);
    }
    let per_frame = t0.elapsed().as_secs_f64() / frames as f64;
    assert!(host.errors.is_empty(), "{:?}", host.errors);
    assert_eq!(host.v2_node(cube).unwrap().instance.as_ref().unwrap().fiber_capacity(), cap, "the VM stack did not grow");
    // Generous limit: debug builds on slow CI machines.
    assert!(per_frame < 200e-6, "{:.1} µs per frame", per_frame * 1e6);
    println!("rail script: {:.2} µs per frame", per_frame * 1e6);
}

#[test]
fn ctx_can_be_built_by_tools() {
    // ScriptCtx is public: tools can drive a NodeScript directly.
    let (mut tree, _, cube, _) = world();
    let p = std::rc::Rc::new(compile_source("func ready():\n    print(\"hi\")\n").unwrap());
    let mut node = crate::V2Node::new(p, Vec::new(), "t.rail".into(), "".into());
    let (mut emitted, mut log, mut bus) = (Vec::new(), Vec::new(), api::Bus::default());
    let mut ctx = ScriptCtx { tree: &mut tree, node: cube, time: 0.0, input: None, emitted: &mut emitted, log: &mut log, bus: &mut bus, world: None, spawner: None };
    node.ready(&mut ctx).unwrap();
    assert_eq!(log, ["[Cube] hi"]);
    let _ = Quat::IDENTITY;
}

#[test]
fn mouse_look_example_in_the_docs_compiles() {
    let src = r#"var yaw := 0.0
var pitch := 0.0

func ready():
    Input.set_mouse_mode("captured")

func update(delta):
    var m = Input.get_mouse_motion()
    yaw -= m.x * 0.005
    pitch = clamp(pitch - m.y * 0.005, -1.4, 1.4)
    rotation.y = yaw
    $Camera3D.rotation.x = pitch
    var dir = Input.get_vector("move_left", "move_right", "move_forward", "move_back")
    position += basis_dir(dir) * 5.0 * delta

func basis_dir(d):
    return Vec3(d.x * cos(yaw) + d.y * sin(yaw), 0, d.y * cos(yaw) - d.x * sin(yaw))
"#;
    compile_source(src).unwrap_or_else(|e| panic!("{e:?}"));
    // The action name of an Input call must be text; the mode too.
    assert!(compile_source("func ready():\n    Input.get_axis(\"a\", 3)\n").is_err());
    assert!(compile_source("func ready():\n    Input.set_mouse_mode(1)\n").is_err());
    assert!(compile_source("func ready():\n    var v = Input.get_mouse_motion()\n    print(v.x)\n").is_ok());
}
