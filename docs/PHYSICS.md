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

## Rigid bodies

Friction, bounce, mass and gravity scale come from the body's settings.
Bodies that come to rest fall asleep (no cost) and wake when touched or
pushed. Joints (DistanceJoint) keep two bodies within a distance range.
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

## Seeing the shapes

**Debug > Visible Collision Shapes** draws the shapes of the running game
(Game tab or window) as lines: bodies blue, areas green, Mesh shapes'
triangles dark blue. It applies the next time you press Play. A game
started by hand shows them with `rail-run ... --collisions`.
