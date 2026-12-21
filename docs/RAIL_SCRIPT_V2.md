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
`physics_update(delta)` every frame after `update`, `paused_update(delta)` instead of both while the game is paused, `input(event)` for each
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

## Talking to other scripts

A node value (`$Enemy`, `get_node("../UI")`, a body from `raycast`, a node
from `get_tree_group`) gives you its script's functions and variables:

```
# player.rail
func shoot():
    var hit = raycast(global_position, global_position + Vec3(0, 0, -50))
    if hit and hit.node.has_method("take_damage"):
        var left = hit.node.take_damage(10)     # runs at once, returns a value
        $"../UI".score += 10                     # another script's variable
```

```
# enemy.rail
var health := 30
func take_damage(amount: int) -> int:
    health -= amount
    if health <= 0:
        queue_free()
    return health
```

- The call runs at once and returns the function's value (`null` if it
  awaits).
- Names: a function of the node's script comes before a built-in method of
  the same name. For variables, the node's built-in properties (`position`,
  `text`, `value`, `frame`, ...) come before script variables.
- `node.has_method("f")`, `node.call("f", args...)`, `node.get("v")`,
  `node.set("v", value)` do the same by name.
- `self.f()` calls this script's own function.
- A script can be called back while it is running the call that led
  there (A calls B, B calls a function or reads a variable of A): it works
  on A's own variables, so A sees what B changed when the call returns.
  A function called back this way cannot use `await`.
- Calls may nest 32 deep.
- A misspelled name is reported when the line runs, with a suggestion
  (`'Enemy' (Node3D) has no function 'take_damge' — did you mean 'take_damage'?`).

## Making scenes from scripts

`spawn_scene(path)` adds the scene next to this node, and
`spawn_scene(path, parent)` under `parent`. The new scene is there at once:
you get its root node back, can place it and call its script before its
`ready()` runs (later in the same frame).

```
func fire():
    var b = spawn_scene("res://bullet.rscn")
    b.global_position = $Muzzle.global_position
    b.setup(Vec3(0, 0, -20))   # a function of bullet.rail
```

Its collision bodies, animations and particles start at the end of the frame.

## Pausing, slow motion, the window and quitting

| Call | Does |
|---|---|
| `Game.set_paused(true / false)`, `Game.is_paused()` | Stop the world: physics, animations, particles and scripts' `update` / `physics_update` (and their `await wait`) stand still. Scripts that have `func paused_update(delta)` get it every frame instead; `input(event)` and UI signals (a Button's `pressed`) keep coming, so a pause menu works. |
| `Game.set_time_scale(x)`, `Game.get_time_scale()` | Game time runs `x` times as fast (0.5: slow motion, 0: frozen). `delta`, physics, animations and particles follow it; the UI does not. |
| `Game.get_fps()` | Frames per second (smoothed). |
| `Game.quit()` | Close the game (in the editor's Game tab: stop playing). |
| `Display.set_fullscreen(on)`, `Display.is_fullscreen()` | Borderless fullscreen on the current monitor, or a window again. |
| `Display.set_window_size(w, h)`, `Display.get_window_size()` | The window's size in pixels (not while fullscreen). |
| `Display.set_vsync(on)`, `Display.is_vsync()` | VSync when the GPU draws straight to the window. |

In the editor's Game tab the `Display.*` calls do nothing (the game runs
inside the editor); they work in Play in a window and in exported games.

```
# pause_menu.rail on a Control node (hidden at first)
func input(event):
    if event.action == "pause" and event.pressed:
        Game.set_paused(not Game.is_paused())
        visible = Game.is_paused()
func _on_quit_pressed():
    Game.quit()
```

## Gamepads

The first connected gamepad (Xbox, PlayStation, Switch Pro and most
others) works in Play in a window, in exported games and in the editor's
Game tab. Its buttons are keys for the **Input Map** (Project Settings):
`PadA`, `PadB`, `PadX`, `PadY`, `PadLB`, `PadRB`, `PadLT`, `PadRT`,
`PadBack`, `PadStart`, `PadL3`, `PadR3`, `PadUp` / `PadDown` / `PadLeft` /
`PadRight` (the d-pad), and `PadStickUp` / `PadStickDown` / `PadStickLeft` /
`PadStickRight` (the left stick pushed past half way). So an action like
"jump" can be Space *and* PadA. For analog movement read the sticks:

```
var v = Input.get_joy_vector()          # left stick
if v.length() == 0:
    v = Input.get_vector("move_left", "move_right", "move_forward", "move_back")
```

## Timers, tweens and directions

**Timer** node: counts down **Wait Time** seconds, then says `timeout()`
(and starts again, unless **One Shot**); **Autostart** starts it when the
scene starts. Scripts: `start()` / `start(seconds)`, `stop()`,
`is_stopped()`, `time_left`, `wait_time`, `one_shot`.

```
func ready():
    $SpawnTimer.connect("timeout", self, "_spawn")
func _spawn():
    spawn_scene("res://coin.rscn")
```

`tween_property(node, "property", to, seconds, ease = "linear")` slides a
property (a number, Vec2, Vec3 or Color: `position`, `scale`, `color`,
`opacity`, `value`, `light_energy`, a script variable, ...) to `to` over
`seconds`; ease is `"linear"`, `"in"`, `"out"` or `"in_out"`. It returns
the time, so `await wait(tween_property(...))` waits for it; the node says
`tween_finished(property)` at the end. A new tween of the same property
replaces the old one. Tweens follow `Game.set_time_scale` and stop while
the game is paused.

```
func open_door():
    await wait(tween_property($Door, "position", Vec3(0, 3, 0), 0.6, "in_out"))
    print("open")
```

Directions and angles:

| | |
|---|---|
| `get_forward()`, `get_right()`, `get_up()` | The node's -Z, +X and +Y axes in the world (unit Vec3): where it faces. `position += get_forward() * speed * delta` walks forward. |
| `global_rotation` | The node's rotation in the world (radians; read only). |
| `v.rotated(axis, angle)` (Vec3), `v.rotated(angle)` (Vec2) | The vector turned. |
| `v.direction_to(w)`, `v.length_squared()`, `v.angle()` (Vec2) | |
| `move_toward(from, to, delta)` | A number or vector moved toward `to` by at most `delta`. |
| `lerp_angle(from, to, t)` | Between two angles (radians), the short way round. |
| `smoothstep(a, b, x)`, `wrapf(x, lo, hi)` | Smooth 0..1 between a and b; x wrapped into lo..hi. |

Esc: a game ends when its window is closed or a script calls
`Game.quit()`. Esc is the game's own (the Input Map action `pause`), for
a pause menu: `if Input.is_action_just_pressed("pause"): ...`. Project
Settings > Esc ("Esc ends the game", `esc_quits: true` in project.rail)
makes Esc end the game at once, as before.

Languages (see TRANSLATION.md):

| | |
|---|---|
| `tr("KEY")` | The key's text in the chosen language. |
| `Game.set_locale("tr")`, `Game.get_locale()`, `Game.get_locales()` | Change / read the language. Labels and Buttons whose text is a key change with it. |

Paths (Path3D and a PathFollow3D under it):

| | |
|---|---|
| `$Path/Follow.progress` | Meters along the path. `progress += speed * delta` rides it. |
| `progress_ratio` | The same from 0 (start) to 1 (end); can be set. |
| `loop`, `rotate` | Wrap past the end; turn along the path (-Z forward). |
| `$Path.get_path_length()`, `get_point_count()`, `get_point(i)` | |
| `$Path.add_point(v)`, `set_point(i, v)`, `clear_points()`, `closed` | Change the path (points in the Path3D's own space). |
| `$Path.sample_path(meters)` | The spot that far along (Path3D space). |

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
| `Input.get_joy_axis("left_x")` (or `left_y`, `right_x`, `right_y`, `trigger_left`, `trigger_right`; or 0..5) | The first gamepad's stick (-1..1, y down = +) or trigger (0..1); small moves near the middle read 0. |
| `Input.get_joy_vector()`, `Input.get_joy_vector("right")` | A stick as a Vec2 (at most length 1). |
| `Input.is_joy_connected()` | A gamepad is plugged in. |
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
| `spawn_scene("res://enemy.rscn", parent = null) -> Node` | Add a scene next to this node (or under `parent`) and return its root. See [Making scenes from scripts](#making-scenes-from-scripts). |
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

A Camera3D has `fov` (degrees), `near`, `far` and `current`; set
`current = true` or call `make_current()` to see the game through it (the
other cameras stop being current), e.g. to switch between a first- and a
third-person view.

In a game window the cursor is hidden and locked while captured. In the
editor's Game tab it is hidden and kept in the window while the game has
the focus; click outside the game to get it back.

## The older syntax

Scripts written in the older brace syntax (`fn process(dt) { ... }`) still
run; they are recognized automatically.
