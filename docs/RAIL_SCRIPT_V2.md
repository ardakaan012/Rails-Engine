# Rail Script (v2)

Rail Script is the language for node scripts (`.rail` files). It reads like
GDScript: blocks are made by indentation, a script belongs to one node and
can use that node's properties directly.

```
extends Node3D

signal coin_collected(value: int)

@export var speed: float = 90.0          # shows in the Inspector
@export_range(0, 10, 0.5) var jump := 4.0
@export var tint: Color = Color(1, 0.6, 0.1)

var turns := 0

func ready():
    print("Hello from ", name)

func update(delta: float):
    rotation_degrees.y += speed * delta
    if Input.is_action_pressed("move_left"):
        position.x -= 2.0 * delta
```

## Lines and blocks

- One statement per line. A block starts after a line ending in `:` and is
  indented (spaces or tabs, the same in the whole block).
- `#` starts a comment.
- Inside `( )`, `[ ]` and `{ }` a statement may continue on the next lines.

## Declarations (top of the script)

| | |
|---|---|
| `extends Node3D` | Optional. Documents the node type the script is for. |
| `signal name(arg: Type, ...)` | A signal this node can emit. |
| `const NAME := value` | A constant (folded at compile time). |
| `var name: Type = value` / `var name := value` | A variable kept between frames. |
| `@export var ...` | Like `var`, and the Inspector shows it. Values changed in the Inspector are saved in the scene. |
| `@export_range(min, max, step) var ...` | An exported number with a slider. |
| `func name(arg: Type, ...) -> Type:` | A function. |

Types: `int`, `float`, `bool`, `String`, `Vec2`, `Vec3`, `Color`,
`Transform`, `Array`, `Dictionary`, `Node`, `NodePath`, `void`. Types are
optional: `var x := 5` infers `int`; values without a known type are checked
when the script runs.

## Lifecycle functions

`ready()` once before the first frame, `update(delta)` every frame,
`physics_update(delta)` every frame after `update`, `input(event)` for each
input action that was pressed or released (`event.action`, `event.pressed`),
`exit()` when the node leaves the game.

## Statements

`var`, assignment (`=`, `+=`, `-=`, `*=`, `/=`), `if / elif / else`,
`while`, `for i in range(10)` / `for x in array`, `match value:` with
patterns `1, 2:` / `"name":` / `_:`, `return`, `break`, `continue`, `pass`,
`await wait(seconds)`, `await signal_name` (a signal of this node).

## Expressions

Numbers (`1`, `2.5`, `1e3`), strings (`"..."`, `'...'`), `true`,
`false`, `null`, arrays `[1, 2]`, dictionaries `{"hp": 3}`,
`and or not`, `== != < <= > >=`, `+ - * / %`, `a[i]`, `a.b`, calls,
`$Child` / `$"Path/To/Node"` (a child node), `self`.

`Vec2`, `Vec3` and `Color` support `+ - *` and `/` with numbers and with each
other, `.x .y .z` (`.r .g .b .a`), `.length()`, `.normalized()`,
`.dot(v)`, `.cross(v)`, `.lerp(v, t)`, `.distance_to(v)`.

## Engine API

Node properties: `position`, `rotation` (radians), `rotation_degrees`,
`scale`, `global_position`, `visible`, `name`, `color` (meshes, sprites,
lights).

| Call | Does |
|---|---|
| `print(a, b, ...)` | Write a line to the Output panel. |
| `get_node("path")`, `$Path` | Find a node by path (relative to this node, `..` = parent). |
| `get_parent()`, `get_children()` | Tree navigation. |
| `add_to_group("g")`, `is_in_group("g")`, `get_tree_group("g")` | Groups. |
| `emit("signal", args...)`, `connect("signal", node, "method")` | Signals. |
| `Input.is_action_pressed("jump")`, `Input.is_action_just_pressed(..)` | Input actions. |
| `Input.get_axis("left", "right") -> float` | -1, 0 or 1 from two actions. |
| `Input.get_vector("left", "right", "forward", "back") -> Vec2` | Four actions as a direction (x, y), at most length 1 (diagonals are not faster). |
| `Input.get_mouse_motion() -> Vec2` | How far the mouse moved this frame (640 across the game view, whatever its size). |
| `Input.get_mouse_position() -> Vec2` | The cursor in pixels of the game view. |
| `Input.get_mouse_wheel() -> float` | Wheel notches this frame (+ = away from you). |
| `Input.set_mouse_mode("captured" / "visible")`, `Input.is_mouse_captured()` | Hide and lock the cursor for mouse look, or give it back. |
| `move_and_collide(motion: Vec3) -> bool` | Move with this body's own collision shapes, stopping at static and kinematic bodies on its mask (their real shapes, Mesh shapes' triangles, and the boxes of meshes outside bodies); areas never block, rigid bodies get pushed. True when it hit something. |
| `move_and_slide(velocity) -> velocity` | Move for this frame and slide along walls and floors; returns the velocity left (Vec2 in 2D). Floors are surfaces up to 45° steep: standing on a slope does not slide, walking keeps its speed up and down it. In 3D, steps up to 0.35 m are climbed. See [PHYSICS.md](PHYSICS.md). |
| `is_on_floor() -> bool` | The last `move_and_slide` touched a floor (up is +Y in 3D, -Y in 2D). |
| `is_on_wall() -> bool` | The last `move_and_slide` touched a wall (steeper than 45°). |
| `is_on_ceiling() -> bool` | The last `move_and_slide` touched a ceiling. |
| `get_root_motion() -> Vec3`, `get_root_rotation() -> float` | Root motion of the last frame: world movement and turn (radians). See [ANIMATION.md](ANIMATION.md#root-motion). |
| `apply_impulse(impulse)` | Push a RigidBody3D / RigidBody2D (mass × velocity change; pixels in 2D). |
| `set_linear_velocity(velocity)` | Set a rigid body's velocity (m/s, or pixels/s in 2D). |
| `target_position`, `get_next_path_position()`, `is_navigation_finished()`, `is_target_reachable()`, `distance_to_target()` | On a NavigationAgent3D: lead its character to a target over the walkable floor; it emits `navigation_finished()` on arrival. `Navigation.get_path(from, to)` and `Navigation.get_closest_point(p)` work without an agent. See [NAVIGATION.md](NAVIGATION.md). |
| `frame`, `hframes`, `vframes`, `flip_h`, `flip_v`, `opacity` | On a Sprite2D: the sprite-sheet frame shown (`frame += 1` loops), the sheet's columns and rows, mirroring, and how solid it is (also the alpha of `color`). See [2D.md](2D.md). |
| `play(name)`, `stop()`, `pause()`, `is_playing()`, `animation`, `speed_scale` | On an AnimatedSprite2D: its named animations (signals `animation_finished`, `animation_looped`). See [2D.md](2D.md). |
| `restart()`, `emit_burst(count)`, `emitting` | On a CPUParticles3D: start its particles over, send out `count` at once, turn it on or off. It emits `finished()` when a one-shot run ends. See [PARTICLES.md](PARTICLES.md). |

Areas (Area3D, Area2D) emit `body_entered(body)` and `body_exited(body)`
when a body on a layer they watch starts or stops touching them:

```
func ready():
    get_node("Goal").connect("body_entered", self, "_on_goal")
func _on_goal(body):
    print(body.name + " reached the goal")
```

A character:

```
var vel := Vec3(0, 0, 0)
func update(delta):
    vel.y -= 9.8 * delta
    if is_on_floor() and Input.is_action_just_pressed("jump"):
        vel.y = 5
    vel = move_and_slide(vel)
```
| `raycast(from: Vec3, to: Vec3) -> Dictionary` | `{}`, or `{"node", "position", "normal"}` of the first thing hit: a body (by its real shapes or Mesh shape triangles), an area, or a mesh outside bodies (its box). `normal` is the surface's direction. |
| `spawn_scene("res://enemy.rscn")` | Add a scene as a child of this node's parent (at the end of the frame). |
| `queue_free()` | Remove this node at the end of the frame. |
| `change_scene("res://level2.rscn")` | Switch scenes. |
| `play_sound("res://hit.wav")`, `play_animation("name")` | Requests to the game (shown in Output when the game has no sound or animation player). |
| `wait(seconds)` | For `await`. |
| `sin cos tan atan2 sqrt abs min max clamp lerp floor ceil round sign pow randf randi randf_range deg_to_rad rad_to_deg len str int float range` | Math and helpers. |
| `Time.now()` | Seconds since the game started. |
| `Save.write("user://save.ron", data) -> bool` | Save a value (numbers, text, lists, dictionaries, Vec2/Vec3, Color) as a text file in the player's save folder. See [SAVING.md](SAVING.md). |
| `Save.read("user://save.ron", default)` | The saved value, or `default` if there is no such file (or it is broken; then also a warning). Also reads `res://` files. |
| `Save.exists(path)`, `Save.remove(path)`, `Save.list("user://slots")` | Is it there; delete it; the names in a folder (folders end with `/`). |

## Errors

Errors give the file, line and column, show the line with a `^` under the
problem, and suggest a fix where possible:

```
scripts/cube.rail:7:5: unknown name 'sped' — did you mean 'speed'?
    rotation_degrees.y += sped * delta
                          ^
```

A script that runs too long in one call (for example an endless `while`) is
stopped with an error instead of freezing the editor or the game.

## Mouse look (first person)

```
var yaw := 0.0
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
```

In a game window the cursor is hidden and locked while captured. In the
editor's Game tab it is hidden and kept in the window while the game has
the focus; click outside the game to get it back.

## The older syntax

Scripts written in the older brace syntax (`fn process(dt) { ... }`) still
run; they are recognized automatically.
