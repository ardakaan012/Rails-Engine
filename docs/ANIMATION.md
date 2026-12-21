# Animation

An **Animator** node plays animations on the nodes around it. It is Rail's
version of Godot's AnimationPlayer. Add one under the node you want to
animate (or next to the nodes). In the Inspector, add animation files to it:

- `.ranim` files: animations you make in the timeline (or write by hand)
- `.glb` / `.gltf` models: every animation inside the model

Use **+** to make a new empty animation in `animations/`. Set **Autoplay** to
start one when the scene starts. **Speed** scales time.

## Track paths

Paths start at the Animator's **parent**. `.` is the parent itself, `Door` is
its child, `Door/Hinge` is a grandchild, and `../Lamp` is a sibling of the
parent.

`Hero:Hips` is the bone `Hips` of `Hero`, a MeshInstance3D that shows a
skinned glTF model. The first time an animation moves one of its bones, the
node gets its own copy of the mesh and the bones bend it every frame. Other
nodes that show the same model are not affected.

## `.ranim` files

```
Animation(
    length: 2.0,
    loop: true,
    tracks: [
        Track(target: "Door", prop: Position, keys: [(0, (0, 0, 0)), (1, (0, 2, 0))]),
        Track(target: "Door", prop: RotationDegrees, keys: [(0, (0, 0, 0)), (1, (0, 90, 0))]),
        Track(target: "Lamp", prop: Visible, keys: [(0, true), (0.5, false)]),
        Track(target: "Lamp", prop: Color, keys: [(0, (1, 1, 1)), (1, (1, 0.2, 0.1))]),
        Track(target: "Sun", prop: Intensity, keys: [(0, 1), (2, 0.2)]),
        Track(target: "Hero:Hips", prop: Rotation, interp: Step, keys: [(0, (0, 0, 0, 1))]),
    ],
    events: [(time: 1.0, target: ".", method: "on_door_open")],
)
```

| prop | value | what it changes |
|---|---|---|
| `Position` | (x, y, z) or (x, y) | local position |
| `Rotation` | quaternion (x, y, z, w) | local rotation |
| `RotationDegrees` | (x, y, z) degrees, as the Inspector shows them | local rotation (stored as `Rotation`) |
| `Scale` | (x, y, z) | local scale |
| `Visible` | true / false | visibility (always stepped) |
| `Color` | (r, g, b) | MeshInstance3D tint, Sprite2D color, light color |
| `Intensity` | number | light intensity |

`interp` is `Linear` (the default; rotations take the shortest way) or
`Step`. Before the first key a track holds its first value, and after the
last key it holds its last value. `length` defaults to the last key.

**Events** call a function in the script of the target node (`.` = the
parent) when the animation passes their time.

## Scripts

```
func ready():
    $Animator.connect("animation_finished", self, "_on_done")

func update(delta):
    if Input.is_action_just_pressed("jump"):
        $Animator.play("jump", 0.15)    # cross-fade over 0.15 s
        $Animator.queue("idle")         # then idle

func _on_done(name):
    print("finished " + name)
```

| function | |
|---|---|
| `play(name)` / `play(name, fade)` | play; with `fade`, cross-fade from the current animation |
| `queue(name)` | play after the current animation ends |
| `stop()` | stop; nodes stay where they are |
| `is_playing()` | true while playing |
| `current_animation()` | name of the animation, "" when stopped |
| `play_animation(name)` | on any node: plays on its Animator child |

These work on the Animator itself or on its parent. The Animator emits
`animation_finished(name)` when an animation that does not loop ends.

### Bones from scripts

A MeshInstance3D that shows a skinned model can turn and scale its bones
on top of whatever the animation does, every frame until changed:

```
$Model.set_bone_rotation("chest", Vec3(pitch * 0.5, deg_to_rad(-25), 0))
$Model.set_bone_scale("head", 0.0001)   # hide the head (a first-person view)
$Model.set_bone_rotation("chest", Vec3(0, 0, 0))   # back to the animation alone
$Model.set_bone_scale("head", 1)
```

The rotation is in radians, x / y / z like a node's `rotation` (y, then x,
then z), in the space of the bone's parent; it is added after the
animation and before SkeletonIK3D, so hands still reach their targets.
The bones below come along. `set_bone_scale` takes a number or a Vec3.

## AnimationTree

An **AnimationTree** node runs a tree file (`.rtree`) on the nodes around it.
Its track paths start at its parent, like an Animator's. Make one with **+**
next to Tree in the Inspector. The Inspector lists the tree's states and
parameters and warns about animations its files do not have.

```
AnimationTree(
    animations: ["models/hero.glb", "animations/wave.ranim"],
    root: StateMachine(
        start: "move",
        states: {
            "move": Blend1D(param: "speed", sync: true, points: [(0, Clip("idle")), (3, Clip("walk")), (8, Clip("run"))]),
            "jump": Clip("jump"),
            "strafe": Blend2D(x: "move_x", y: "move_y", points: [((0, 1), Clip("walk")), ((-1, 0), Clip("left")), ((1, 0), Clip("right"))]),
            "wave": Add(param: "wave_amount", base: Clip("idle"), add: Clip("wave")),
        },
        transitions: [
            (from: "move", to: "jump", fade: 0.1, condition: "jumping"),
            (from: "jump", to: "move", fade: 0.2, at_end: true),
            (from: "*", to: "wave", condition: "waving"),
        ],
    ),
)
```

`animations` lists the files the clips come from (`.ranim`, `.glb`, `.gltf`).

| node | what it does |
|---|---|
| `Clip("name")` / `Clip(name: "walk", speed: 1.2)` | one animation |
| `Blend2(param, a, b)` | mixes `a` and `b`: param 0 = a, 1 = b |
| `Blend1D(param, points, sync)` | points on a line; mixes the two around the parameter |
| `Blend2D(x, y, points, sync)` | points on a plane; nearer points weigh more |
| `Add(param, base, add)` | adds the motion of clip `add` (relative to its first frame) on top of `base`, times param (0..1) |
| `TimeScale(param, input)` | plays `input` at param × speed |
| `Layer(param, bones, base, layer)` | `layer` over `base` on `bones` and every bone below them, times param (0..1) |
| `StateMachine(start, states, transitions)` | named states; may be nested |

`sync` (on by default) keeps the clips of a blend space in step, so walk and
run feet land together.

`Layer` plays two things at once on one body: legs run while the upper body
aims or waves.

```
root: Layer(param: "aim", bones: ["Spine"], base: Clip("Run"), layer: Clip("Aim"))
```

`bones` are names in the model's skeleton; the layer covers them and every
bone below them (Spine → chest, neck, head, arms...), the base keeps the
rest. `set_param("aim", 1)` turns it fully on, 0 off, 0.5 half. The tree
must be under the MeshInstance3D of the skinned model (as an Animator is),
so it knows which bones are below which.

A transition is taken when its `condition` parameter is on (true, or a
number > 0.5), and/or (`at_end: true`) when the current state's animation
has ended. `from: "*"` means from any state. `fade` is the cross-fade time.
A transition with neither a condition nor `at_end` is only taken by
`travel`.

### Scripts

```
func update(delta):
    $AnimationTree.set_param("speed", velocity.length())
    $AnimationTree.set_param("jumping", Input.is_action_pressed("jump"))
    if Input.is_action_just_pressed("wave"):
        $AnimationTree.travel("wave")
```

| function | |
|---|---|
| `set_param(name, value)` | set a parameter (number or true/false) |
| `travel(state)` | go to a state (with the fade of a matching transition) |
| `get_state()` | current state of the top state machine |

They also work on the tree's parent. The tree emits `state_changed(name)`
when its top state machine changes state. Events in its clips call script
functions when the clip counts for at least half of the result.

## Root motion

Some animations really carry the character: in a walk the hips move
forward, in a fall they sweep sideways. With **Root Motion** (Inspector of
an Animator or AnimationTree) set to that bone, usually the hips:

- the bone's forward, sideways and turning movement leaves the animation
  (the bone stays where the clip starts; its up and down movement stays,
  so bobbing, crouching and falling still show);
- the engine moves the character by it: the nearest KinematicBody3D above
  the model, sliding along walls and climbing slopes and steps like
  `move_and_slide` (it does not change `is_on_floor()`), else the model
  node itself. Gravity stays the script's job;
- blends and fades mix the movement by their weights (half walk, half run
  is half of each). Additive inputs and Layer tops do not move the character.

Turn **Move Character** off to only measure it, and move the character in
a script:

```
var vel := Vec3(0, 0, 0)
func update(delta: float):
    var m = get_root_motion()          # world movement of the last frame
    vel.x = m.x / delta
    vel.z = m.z / delta
    vel.y -= 9.8 * delta
    vel = move_and_slide(vel)
    rotation.y += get_root_rotation()  # turn of the last frame (radians)
```

`get_root_motion()` and `get_root_rotation()` work on the character, the
Animator / AnimationTree and its model. Animations made "in place" (the
hips never leave the spot) have no root motion: leave the setting off and
move the character with a script.

## Animations from other models (retargeting)

An Animator or AnimationTree can play the animations of another model's
file: add `models/mixamo_dance.glb` to the Animations list of the
soldier's Animator and `play("Dance")`. When the clip's skeleton is not the
model's own, it is fitted to it when it starts (once per clip and model):

- bones are matched by name; a prefix before `:` or `|` ("mixamorig:"),
  upper/lower case and `_ . -` spaces do not count ("mixamorig:Left_Arm"
  plays on "LeftArm");
- each bone turns the same way in the world from its own rest pose, so
  skeletons whose bones point along other axes still move alike;
- the hips (the highest bone with position keys) move by the clip, scaled
  by how tall the two skeletons' hips stand; the other bones keep the
  model's own lengths (their position and scale keys are left out);
- bones the model does not have are skipped; model bones the clip does not
  move stay at rest.

When names do not match (a "Bip01 L UpperArm" model playing Mixamo
clips), write a **bone map**: a text file next to the model, with the
model's name and `.bonemap` (`models/soldier.glb` → `models/soldier.bonemap`).
One line per bone, the clip's bone name, `=`, the model's bone name:

```
# Mixamo clips on this model
mixamorig:Hips = Bip01 Pelvis
mixamorig:Spine = Bip01 Spine
mixamorig:LeftArm = Bip01 L UpperArm
mixamorig:LeftForeArm = Bip01 L Forearm
mixamorig:LeftHand = Bip01 L Hand
```

The map is checked first (the loose matching above applies to its names
too: `LeftArm = ...` covers "mixamorig:LeftArm"); bones it does not list
are matched by name as before. A model bone name that does not exist
stops the scene from loading with a message naming it. The game picks up
changes to the file while it runs.

Both skeletons should stand in the same rest pose (both in a T-pose, or
both in an A-pose) for the best fit. Root motion works as usual: set it to
the model's own hips bone name.

## Timeline

Select an Animator and open the **Animation** tab at the bottom (or press
**Open Timeline** in the Inspector).

- Pick the animation at the top left, or press **+** for a new one.
- Add a track: choose a node (paths start at the Animator's parent) and a
  property, then **+ Track**. It gets a key with the node's current value at
  the playhead.
- **Double-click** a track row to add a key there. **Click** a key to select
  it (Shift adds to the selection), **drag** to move, **Delete** removes.
  The fields below the timeline edit the selected key's time and value
  (rotations in degrees).
- **Linear / Step** next to a track sets how it moves between keys.
- **Curves** shows the values of the highlighted track as curves. Drag a key
  up or down to change its value.
- Events: type a function name, then **+ Event** (or double-click the Events
  row). Select an event to change its time, function or target.
- Snap puts keys on a time grid. The mouse wheel zooms and scrolls.
- **Play** previews the animation in the 3D view. The ruler moves the
  playhead.

The scene shows the animation at the playhead. That is only a preview:
saving the scene keeps the nodes' real values. Editing a node ends the
preview. The timeline has its own undo. **Save** writes the `.ranim` file,
and the Animator plays the new version. Bones of skinned models move in the
running game; the timeline preview shows nodes only.

## Graph editor

Select an AnimationTree and open the **Animation** tab (or press **Open
Graph** in the Inspector). The tree's state machine is drawn as a graph:

- Boxes are states. The green bar marks the start state, and during Play the
  current state has a green border. Drag a box to move it; positions are
  saved in the `.rtree` file. Drag the background to pan.
- Arrows are transitions, labelled with their condition, "at end" and fade.
  Orange arrows come from **Any state**.
- **Double-click** the background to add a state. Double-click a state that
  is a state machine to open it; the path at the top left goes back.
- **Connect…** (or **Transition to…**) in the side panel adds a transition.
  **Delete** removes the selected state or transition.
- Side panel:
  - a state: its name, start state, and what it plays (a clip with a speed,
    or a Blend1D / Blend2D / Blend2 / Add / TimeScale / Layer of clips, or a nested
    state machine)
  - a transition: fade, condition parameter, at end
  - nothing: the tree's animation files and its clips
- **Play** runs the tree on the scene with the **Preview parameters** at the
  bottom of the side panel (numbers, or the check box for on/off).
  **Go here** jumps to a state. **Stop** shows the scene as it is again.

The editor has its own undo. **Save** writes the `.rtree` file. Blend nodes
nested deeper than one level can still be edited in the file.
