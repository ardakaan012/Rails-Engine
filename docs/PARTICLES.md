# Particles

A **CPUParticles3D** node sends out particles: sparks, smoke, dust, fire,
magic, rain. Each particle is a small square that always faces the camera.
It flies, falls, slows down, shrinks and changes color while it lives.

Add one with Add Child Node > CPUParticles3D (3D). It plays in the 3D view
right away, so you can see your changes as you make them.

## How it works

- At most **Amount** particles are alive at once. One **cycle** lasts
  **Lifetime** seconds and sends out each of them once, so a running node
  keeps about Amount particles alive.
- **Explosiveness** 0 sends them out one after another over the cycle. At 1
  they all go out at once at the start (a burst).
- **One Shot**: one cycle, then the node stops by itself. Its `emitting`
  turns off and it emits `finished()` once the last particle is gone.
- **Randomness** 0 means every particle lives the whole Lifetime. 1 means
  some live much shorter, which looks less regular.
- **Local Coords** on: the particles move with the node, so they stay
  around it. Off (the default): they stay where they were sent out, so a
  moving node leaves a trail.

## Inspector

| Section | Property | |
|---|---|---|
| Emission | Restart, Preview | Start the particles over. Preview turns playing in the editor on or off (only for the editor; nothing is saved). |
| | Emitting | Sends out particles. |
| | Amount | 1 to 4096. |
| | Lifetime | Seconds. |
| | One Shot, Explosiveness, Randomness, Local Coords | See above. |
| Shape | Emission Shape | Where particles start: **Point**, anywhere in a **Sphere** (Radius) or a **Box** (Size), or on a flat **Ring** (Radius, in the node's XZ plane: fountains, portals). The selected node shows the shape and an arrow along Direction. |
| Motion | Direction | Which way they fly, in the node's space (it turns with the node). |
| | Spread | Degrees away from Direction; 180 sends them all around. |
| | Speed Min / Max | Start speed in m/s (each particle gets one in between). |
| | Gravity | m/s² in the world. (0, -9.8, 0) falls; (0, 1, 0) rises like smoke. |
| | Damping | Speed lost per second (air resistance). |
| Look | Soft | Round dots with a soft rim (on by default). Off: squares. |
| | Size / Size End | Width in meters at birth and at death (Size End 0: shrinks away). |
| | Opacity / Opacity End | How solid at birth and at death (1 solid, 0 invisible). Opacity End 0 fades particles out: smoke, dust. |
| | Color / Color End | Color at birth and at death. |

Particles **glow**: light and shadow do not change their color, and they
cast no shadows. See-through (Opacity below 1) and the soft rim are drawn
with a fine dot pattern (screen-door), on both renderers, so up close they
look dotted. Smooth blending on the GPU comes with the visual-quality work;
scenes and settings stay the same.

## Recipes

| Effect | Settings |
|---|---|
| Sparks from a hit | One Shot, Explosiveness 1, Amount 30, Lifetime 0.5, Spread 60, Speed 3–6, Size 0.05 → 0, Color yellow → orange |
| Campfire | Amount 60, Lifetime 1, Shape Sphere 0.2, Direction (0, 1, 0), Spread 15, Speed 0.5–1, Gravity (0, 1.5, 0), Size 0.25 → 0, Opacity 1 → 0.3, Color yellow → dark red |
| Smoke trail | Local Coords off, Amount 80, Lifetime 2, Speed 0.2–0.5, Gravity (0, 0.6, 0), Damping 0.3, Size 0.2 → 0.6, Opacity 0.8 → 0, Color grey → dark grey |
| Rain | Shape Box (20, 0, 20) placed high up, Direction (0, -1, 0), Spread 0, Speed 12–14, Amount 800, Lifetime 1.5, Size 0.03 |
| Fountain | Shape Ring 0.3, Direction (0, 1, 0), Spread 10, Speed 5–6, Amount 200, Lifetime 1.6, Color light blue |

## Scripts

```
func ready():
    $Sparks.connect("finished", self, "_on_sparks_done")

func hit(at: Vec3):
    $Sparks.position = at
    $Sparks.restart()            # one-shot: send them out again

func _on_sparks_done():
    print("sparks are out")

func update(delta):
    $Thruster.emitting = Input.is_action_pressed("move_forward")
    if Input.is_action_just_pressed("jump"):
        $Dust.emit_burst(20)     # 20 more at once, emitting or not
```

| | |
|---|---|
| `emitting` | Read or set. Setting it to `true` starts a new cycle. |
| `restart()` | Clear the particles and start again. Also turns `emitting` on. |
| `emit_burst(count)` | Send out `count` particles at once (as many as there is room for under Amount). |
| `finished()` | Signal: a one-shot run ended (its last particle is gone). |
| `amount`, `lifetime`, `one_shot`, `explosiveness`, `randomness`, `direction`, `spread`, `speed_min`, `speed_max`, `gravity`, `damping`, `size`, `size_end`, `opacity`, `opacity_end`, `soft`, `color`, `color_end`, `local_coords` | The Inspector's properties, read and set. `initial_velocity_min` / `_max` (Godot's names) work too. |

Rust plugins change the node's `EmitterParams` through `ctx.tree` (its kind
is `NodeKind::Particles3D { params }`) and ask for a restart or a burst with
`ctx.bus.requests.push(Request::ParticlesRestart(node))` /
`Request::ParticlesBurst(node, 20)`.

## Scene files

```
(name: "sparks", kind: Particles3D(amount: 30, lifetime: 0.5, one_shot: true, explosiveness: 1, spread: 60, speed_min: 3, speed_max: 6, size: 0.05, size_end: 0, color: (1, 0.9, 0.3), color_end: (1, 0.4, 0.1))),
(name: "fire", kind: Particles3D(amount: 60, shape: Sphere(radius: 0.2), gravity: (0, 1.5, 0), opacity_end: 0.3)),
```

Only the values that differ from a new node are written. The node names
`GPUParticles3D` and `CPUParticles3D` are read as `Particles3D` too.
`shape:` is `Point`, `Sphere(radius: r)`, `Box(half: (x, y, z))` or
`Ring(radius: r)`.

## Cost

Particles are simulated on the CPU in a fixed pool per node, sized from
Amount when the scene loads (or when Amount changes), so a running game
allocates no memory for them. Both renderers draw them. On the software
renderer every particle is two small triangles, so keep Amount moderate on
weak PCs: a few hundred is cheap, thousands cost time. On the GPU each
particle is one small draw; thousands are fine, tens of thousands are not.

## Over life

The Inspector's **Over Life** section changes particles while they live:

- **Size Curve**: four points at the start, a third, two thirds and the end
  of a particle's life; drag them up or down. The size is *Size → Size End*
  times the curve (flat at 1 = no change). A curve like 0.2 → 1.5 → 1 → 0
  makes sparks pop and shrink away.
- **Color Gradient**: tick it and pick four colors (with opacity) at the
  same four moments; they replace *Color / Color End* and *Opacity /
  Opacity End*. Fire: white-yellow, orange, dark red, transparent.

```
(name: "Fire", kind: CPUParticles3D(size_curve: (0.4, 1.2, 1, 0.3), use_gradient: true,
    gradient: [(1, 1, 0.7, 1), (1, 0.6, 0.1, 1), (0.6, 0.1, 0.05, 0.7), (0.2, 0.2, 0.2, 0)])),
```

Both work for CPUParticles2D too.
