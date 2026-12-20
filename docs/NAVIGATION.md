# Navigation

Characters find their way around walls, up stairs and ramps with two nodes:

- **NavigationRegion3D** marks where agents can walk. It works out the
  walkable floor inside its box from the scene's static bodies.
- **NavigationAgent3D** goes under a character. A script gives it a target
  and moves the character toward the next corner it reports.

## NavigationRegion3D

Add one (Add Child Node > NavigationRegion3D) and set its **Size** so the
box covers the floor characters walk on, from a little below the ground to
above the highest place they can reach. Select it: the 3D view shows the
walkable floor's outline in green, as the game will see it. The Inspector
says how many cells are walkable.

| Property | |
|---|---|
| Size | The box, centered on the node. Turning or scaling the node does not change it. |
| Cell Size | Grid cell in meters (0.25 by default). Smaller cells give paths that hug corners more closely, and baking takes longer. A region is at most 512 × 512 cells; for bigger boxes the cells grow. |
| Agent Radius | How far agents keep from walls, drops and the box's edge. |
| Agent Height | Room an agent needs above the floor. Lower passages are left out. |
| Max Step | Highest step an agent walks up (stairs, curbs). Floors that differ by more are not joined. |
| Max Slope | Steepest floor, in degrees. |

What counts:

- **Static bodies only.** StaticBody3D shapes (boxes, spheres, capsules) and
  Mesh shapes (the triangles of the meshes under the body) count. Rigid and
  kinematic bodies do not block paths, since they move. A plain
  MeshInstance3D without a body does not count either.
- **One floor per spot.** The region looks straight down and uses the top
  surface. The top of a bridge or a table is the floor there, and the
  ground under it is not.
- The floor is worked out when the scene loads. When `spawn_scene()` adds
  static bodies, it is worked out again. Bodies that move later are not
  seen.

## NavigationAgent3D

Put it under the character (usually a KinematicBody3D). It steers its
parent:

```
extends KinematicBody

@export var speed: float = 3.5
var vel := Vec3(0, 0, 0)

func ready():
    $NavigationAgent3D.connect("navigation_finished", self, "_on_arrived")

func go_to(where: Vec3):
    $NavigationAgent3D.target_position = where

func _on_arrived():
    print("here")

func update(delta: float):
    var v := Vec3(0, 0, 0)
    if not $NavigationAgent3D.is_navigation_finished():
        var d = $NavigationAgent3D.get_next_path_position() - global_position
        d.y = 0
        if d.length() > 0.01:
            v = d.normalized() * speed
            rotation.y = atan2(-d.x, -d.z)   # face where it walks (the model looks along -Z)
    vel.x = v.x
    vel.z = v.z
    vel.y -= 9.8 * delta
    vel = move_and_slide(vel)
```

| | |
|---|---|
| `target_position` | Where to go (Vec3). Setting it finds a new path at the next question. To follow something that moves, set it again now and then (a few times a second). |
| `get_next_path_position() -> Vec3` | The corner to head for now. It moves on to the next corner once the character is within Path Desired Distance. |
| `is_navigation_finished() -> bool` | True once the character is within Target Desired Distance of the target, or of the nearest point it can reach. Also true before a target is set. |
| `is_target_reachable() -> bool` | False when the path cannot get all the way there; it then ends as close as the floor allows. |
| `distance_to_target() -> float` | Meters left along the path. |
| `get_current_path() -> Array` | The path's corners (Vec3), for drawing or debugging. |
| `navigation_finished()` | Signal, emitted once when the target is reached. |
| `path_desired_distance`, `target_desired_distance` | The Inspector's two settings (meters). |

When the character is pushed far off its path (more than 3 m from the next
corner), the agent finds a new path by itself. With no NavigationRegion3D
in the scene, the agent points straight at the target.

## Paths without an agent

```
var corners = Navigation.get_path(global_position, Vec3(10, 0, -4))
for c in corners:
    print(c)
var spot = Navigation.get_closest_point(Vec3(3, 5, 2))   # the nearest walkable point
```

`Navigation.get_path(from, to)` gives the corners of a straightened path
along the floor, from `from` to `to`. With several regions, the one under
`from` is used. If `to` cannot be reached, the path ends as near to it as
possible; it is empty when `from` is far from any walkable floor.

## Scene files

```
(name: "Nav", kind: NavigationRegion3D(size: (60, 8, 60), cell_size: 0.25, agent_radius: 0.4, agent_height: 1.8, max_step: 0.35, max_slope: 45), pos: (0, 3, 0)),
(name: "Agent", parent: "Bot", kind: NavigationAgent3D(path_desired_distance: 0.5, target_desired_distance: 0.5)),
```

## Cost

Baking looks once down every cell and checks the room above it, so a
240 × 240 grid (a 60 m square at 0.25 m) takes a moment when the scene
loads. Finding a path is an A* search over the grid, followed by
straightening. That is cheap for a few agents finding a path a few times a
second. Agents reuse their memory for searches, so after their first paths
a running game does not allocate for them. Only the Array that
`Navigation.get_path` returns is new each time.
