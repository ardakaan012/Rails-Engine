# Physics

Rail scenes have bodies made of collision shapes, as in Godot:

| Node | What it is |
|---|---|
| StaticBody3D / StaticBody2D | Never moves: ground, walls, levels. |
| RigidBody3D / RigidBody2D | Moved by physics: falls, bounces, rolls, tips over, stacks. |
| KinematicBody3D / KinematicBody2D | Moved by its script (`move_and_slide`, `move_and_collide`): characters, platforms. Pushes rigid bodies. |
| Area3D / Area2D | Touches nothing; tells its script when bodies come in and go out (`body_entered`, `body_exited`). |
| CollisionShape3D / CollisionShape2D | The shape of the body above it: Box, Sphere, Capsule or Mesh. A body may have several. |

## Shapes

- **Box**, **Sphere**, **Capsule** (along the node's Y axis; the height
  includes the round ends) are used as they are, turned and scaled with
  their node.
- **Mesh**: the triangles of the MeshInstance3D nodes under the body,
  for static bodies (levels, terrain). Triangles are solid from their
  front side only. On a body that moves, a Mesh shape counts as the box
  around its meshes.
- 2D shapes are the same in the x/y plane (a 2D capsule stands upright).

## Layers and masks

Each body is on `layer` and watches `mask` (bit sets, 1 by default). Two
bodies touch when one's mask has a bit of the other's layer. Moves with
`move_and_slide` / `move_and_collide` stop only at bodies on the mover's
mask; areas report bodies on their mask.

From scripts, `collision_layer` and `collision_mask` read and set a body's
bits, and a CollisionShape's `disabled` switches it off (nothing collides
with it, rays pass through: a fallen character). The physics simulation of
rigid and static bodies takes these at the next scene load; kinematic moves
and raycasts see them at once.

## Rigid bodies

Friction, bounce, mass and gravity scale come from the body's settings.
Bodies that come to rest fall asleep (no cost) and wake when touched or
pushed.

## Joints

Put a joint under a body (body A); **Node B** is the other body (a path,
like get_node), or empty for the world.

| Joint | Holds |
|---|---|
| PinJoint3D / 2D | A and B keep their distance and swing around each other (a rod). |
| DistanceJoint3D / 2D | A and B stay Min..Max apart (a rope: Min 0). |
| **HingeJoint3D** | A turns only around the joint's **Z axis**, at the joint's position (a door, a lever, a wheel). **Min / Max**: the angle in degrees (both 0: free). |
| **SliderJoint3D** | A moves only along the joint's **X axis** and does not turn (a drawer, a lift, a piston). **Min / Max**: how far, in meters (both 0: no limit). |

A door: a RigidBody3D with a box shape, and under it a HingeJoint3D at
its edge, rotated so its Z points up. In 2D, hinges and sliders hold like
pins (2D bodies do not turn).
The physics runs at a fixed 60 steps per second, whatever the frame rate.

## Characters

```
var vel := Vec3(0, 0, 0)
func update(delta):
    vel.x = Input.get_axis("left", "right") * 4
    vel.y -= 9.8 * delta
    if is_on_floor() and Input.is_action_just_pressed("jump"):
        vel.y = 5
    vel = move_and_slide(vel)
```

- The character moves with its own collision shapes (a capsule is usual).
- Surfaces up to 45° steep are floors: standing still on a slope does
  not slide, walking up and down keeps the speed.
- In 3D, steps up to 0.35 m high are climbed.
- `is_on_floor()`, `is_on_wall()`, `is_on_ceiling()` tell what the last
  move touched.
- `raycast(from, to)` returns the body hit, the point and the surface
  normal (a ray going through a shape's back is not stopped by Mesh
  triangles).
- `raycast(from, to, mask)` hits only bodies on a layer in `mask`;
  areas, disabled shapes and meshes outside bodies let it through (bullets
  that should not stop at trigger zones or grass). Without a mask
  everything with a box is hit, as before.

## Seeing the shapes

**Debug > Visible Collision Shapes** draws the shapes of the running game
(Game tab or window) as lines: bodies blue, areas green, Mesh shapes'
triangles dark blue. It applies the next time you press Play. A game
started by hand shows them with `rail-run ... --collisions`.

## Ragdolls (Ragdoll3D)

Put a **Ragdoll3D** under an animated model's MeshInstance3D (the one with
the Animator). In a script:

```
$Model/Ragdoll3D.start_simulation()          # falls limp
$Model/Ragdoll3D.apply_impulse(Vec3(0, 2, -30))  # a hit (shared over the bones)
$Model/Ragdoll3D.stop_simulation()           # back to the animation
if $Model/Ragdoll3D.is_simulating(): ...
```

When it starts, every bone gets a body where the bone is in that frame's
pose: a capsule from the bone to its children (hips: across the legs, a
pelvis), a ball for end bones (hands, feet, head). They are joined at the
joints with ball joints that let each bone swing up to 60° from how it
sat against its parent. The bones then follow the bodies; the animation
keeps running underneath but does not show, and root motion stops moving
the character.

- **Mass**: kilograms for the whole body (shared by bone size).
- **Thickness**: scales the capsules (1: a third of a bone's length,
  4–14 cm; make it bigger for a heavy-set model).
- The ragdoll's bodies do not collide with each other, only with the
  world. The character's own body above the model (its KinematicBody)
  stops colliding while the ragdoll runs and collides again after
  `stop_simulation()`.
- Knees and elbows are hinges. Rail finds them itself: the middle bone of
  a straight three-bone chain (upper leg → lower leg → foot, upper arm →
  lower arm → hand). A knee bends backward (away from where the toes
  point), an elbow forward, up to about 150°, and never the wrong way.
  Other joints swing up to 60° and twist up to 45°.
- When the whole ragdoll has been almost still for a second, it sleeps
  (stops moving) until something hits it.

In the file: `kind: Ragdoll3D(mass: 70, thickness: 1)`.
