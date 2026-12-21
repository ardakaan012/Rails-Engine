# Rail

Rail is a 2D and 3D game engine written in safe Rust, with an editor modelled on Godot.

I started it as a small software rasterizer for a top-down extraction shooter. Over time it grew into a general-purpose engine. It has a node-based scene system, a scripting language, physics, animation, audio, in-game UI and an exporter. The extraction shooter is still in the repository as the first sample game.

Two things set it apart from most hobby engines:

- **It runs on weak computers.** The default renderer draws everything on the CPU, so a game made with Rail still works on a laptop with no usable graphics card. If the computer has a real GPU, Rail switches to a wgpu renderer with shadows, SSAO, bloom and other modern effects.
- **All of Rail's own code is safe Rust.** Every crate in this repository has `#![forbid(unsafe_code)]`. Third-party crates such as wgpu and egui are used only at the edges: the window, the GPU and the editor UI.

> **Status:** Rail is a personal project and is still changing a lot. Most of it is tested automatically, but some recent features have not been tried by hand on real hardware yet (see [Known limitations](#known-limitations)). Expect rough edges, and file formats may change.

---

## Contents

- [What you get](#what-you-get)
- [Getting started](#getting-started)
- [Your first game in the editor](#your-first-game-in-the-editor)
- [Rail Script](#rail-script)
- [Writing parts of a game in Rust](#writing-parts-of-a-game-in-rust)
- [Running and exporting games](#running-and-exporting-games)
- [Samples](#samples)
- [How the repository is laid out](#how-the-repository-is-laid-out)
- [File formats](#file-formats)
- [Design rules](#design-rules)
- [Building, testing and linting](#building-testing-and-linting)
- [Known limitations](#known-limitations)
- [Documentation](#documentation)
- [License](#license)

---

## What you get

### The editor

The editor (`rail-editor`) is a desktop program built with egui. If you have used Godot, the layout will feel familiar: a scene tree on the left, the viewport in the middle, the Inspector on the right, and a FileSystem dock and output panels at the bottom.

- **Project Manager**: create a 2D or 3D project from a template, open recent projects, or import an existing one.
- **3D and 2D viewports**: orbit, pan and zoom, select with a click or with a box, and move, rotate and scale with gizmos (snapping is available). Selecting a camera shows a live preview of its view.
- **Inspector**: every property has a tooltip and a reset button. Number fields can be dragged, or you can type values with units and simple math (`2 m`, `90°`, `2*3`). It has a full color picker, lets you edit several nodes at once, and has a Node tab for signals and groups. Script variables marked `@export` show up here too.
- **Script editor**: syntax colors, auto-indent, completions while you type, errors underlined as you type, find and replace, multiple cursors (Alt+Click, Ctrl+Alt+↑/↓), and help when you hover over engine names.
- **Script debugger**: breakpoints, continue, step over, step into, step out, a call stack and a variables view. It works for the game in the Game tab, in its own window, and even in an exported game (`--debug 127.0.0.1:6007`).
- **Animation**: a timeline for keyframing any node property, and a graph editor for blend trees and state machines.
- **Material editor**: a live preview, color pickers, sliders and texture slots.
- **Audio tab**: the bus layout, with volume, mute, solo and effects for each bus.
- **Play inside the editor**: F5 runs the game in the editor's Game tab (or in its own window if you prefer) and F8 stops it. The game itself is a separate program (`rail-run`), so a crash in the game never takes the editor down with it.
- **Quality-of-life tools**: a command palette (Ctrl+Shift+P), quick open (Ctrl+P), search across all scripts, an undo history you can click through, autosave with crash recovery, a profiler tab, and drag and drop of files from your file manager.

### The engine

| Area | What Rail has |
|---|---|
| **Scenes** | A tree of nodes with transforms, visibility, signals and groups. Scenes are stored as readable text (`.rscn`). Any scene can be instanced inside another one, and instances can override properties of their children. A branch of the tree can be saved as its own scene. `Path3D` and `PathFollow3D` move things along smooth curves you edit in the viewport, and `MultiMeshInstance3D` scatters many copies of a mesh (grass, rocks) and thins them out with distance. |
| **Rendering** | Two renderers draw from the same frame description. The **software renderer** is multithreaded and runs on any CPU. The **GPU renderer** (wgpu: Vulkan, DirectX 12, Metal or OpenGL) does per-pixel lighting, shadows from the sun and from omni and spot lights, a sky, normal maps, projected decals, GGX metals, SSAO, bloom, ACES tone mapping and FXAA. By default the engine picks the GPU when one is available and falls back to software otherwise. Meshes that repeat are drawn with GPU instancing automatically. |
| **Atmosphere and look** | Height fog with volumetric light shafts on the GPU, color grading (LUT tables, saturation, contrast, shadow/midtone/highlight tints, vignette, film grain), sky reflections on metals, and foliage materials that are double-sided, cast cut-out leaf shadows and sway in the wind. |
| **Lights** | `DirectionalLight3D`, `OmniLight3D` and `SpotLight3D`. Up to 16 omni and spot lights can light a frame. Their shadows are drawn on the GPU, and also by the software renderer when **Project Settings → Light shadows** is on. For static scenery you can bake lightmaps (`LightmapGI`) on the CPU, with shadows from every light and bounced light. Moving objects then pick up the baked ambient light from light probes. |
| **3D models** | glTF 2.0 (`.glb` / `.gltf`) and OBJ + MTL. glTF brings in materials, textures, tangents, skeletons and animations. Drag a model into the viewport and it becomes a `MeshInstance3D`. Import settings fix a model's size and up axis. |
| **Materials** | PBR materials (`.rmat`): albedo, metal/roughness, occlusion, emission and normal textures, opacity, UV scale, double-sided and wind. The GPU does full GGX lighting with normal maps and sky reflections; the software renderer approximates it. |
| **3D sprites and text** | `Sprite3D` (images and sprite sheets, optional billboarding) and `Label3D` for text floating in the world. |
| **Animation** | An `Animator` node (like Godot's AnimationPlayer) that can animate any property of any node, plus skeletal animation from glTF. You also get an AnimationTree-style blend graph with a state machine, root motion, `BoneAttachment3D`, two-bone IK (`SkeletonIK3D`, also previewed in the editor) and retargeting of animations between skeletons, with an optional `.bonemap` file when bone names differ. Scripts can also turn and scale single bones by hand. |
| **Physics** | 3D and 2D bodies as in Godot: Static, Rigid, Kinematic and Area bodies, with box, sphere, capsule and triangle-mesh shapes. There are layers and masks, friction and bounce, `move_and_slide` with slope and step handling, raycasts, sleeping bodies and a fixed 60 Hz step. The 3D solver is contact-based, with real rotating shapes, and has pin, distance, hinge and slider joints. `Ragdoll3D` turns an animated character into a ragdoll with one call and back again. |
| **2D** | `Sprite2D` (with sprite sheets), `AnimatedSprite2D`, `Camera2D` (zoom, smoothing, limits), a `TileMap2D` you paint in the editor whose solid cells become collision, and `CPUParticles2D`. |
| **Particles** | `CPUParticles3D` and `CPUParticles2D`: emission shapes, spread, gravity, damping, size and color curves over a particle's life, one-shot bursts, and control from scripts. |
| **Navigation** | `NavigationRegion3D` bakes the walkable floor from the level's static geometry. `NavigationAgent3D` follows A* paths, and scripts can ask for a path directly. |
| **Audio** | WAV and Ogg Vorbis, both decoded by Rail itself with no external decoder libraries. `AudioSource`, `AudioSource2D` and `AudioSource3D` nodes, a bus mixer with low-pass, high-pass and reverb effects, and output through cpal. Per-file import settings (gain, normalize, trim, mono), and `play_at(position)` for one-off sounds in the world such as impacts. |
| **In-game UI** | Control nodes: Panel, Label, Button, ProgressBar, TextureRect, text fields, sliders, check boxes and item lists, plus Box, Grid, Margin, Center and Scroll containers. Layout uses anchors and offsets on a 1280×720 design screen that scales to any window. Fonts can be imported from TTF or OTF. |
| **Scripting** | **Rail Script**, a small indentation-based language similar to GDScript, plus Rust plugins for code that needs to be fast. |
| **Translation** | Put CSV files (`key,en,tr,...`) in a `translations` folder and the game can switch languages at runtime. |
| **Saving** | `Save.write("user://save.ron", data)` and `Save.read(...)`. Saves go to the normal per-user data folder on each operating system. |
| **Input** | An input map of named actions bound to keys, mouse buttons and gamepads, edited in Project Settings. Mouse capture and raw mouse motion are available for first-person cameras. |
| **Export** | Builds a Windows or Linux game, either as a single self-contained executable or as a folder plus a .zip, with the game's name and icon. |

---

## Getting started

### What you need

- **Rust**, version 1.82 or newer. Install it from <https://rustup.rs>.
- **Windows 10/11** or **Linux**. macOS may work but nobody has tried it.
- **Internet access for the first build**, so Cargo can download dependencies (egui, wgpu, cpal and a few others).
- **On Linux**, the usual windowing and audio libraries. On Arch or CachyOS, for example:

  ```sh
  sudo pacman -S --needed base-devel libxkbcommon wayland libx11 libxcursor libxrandr libxi mesa alsa-lib
  ```

  On Debian or Ubuntu the equivalents are `build-essential libxkbcommon-dev libwayland-dev libx11-dev libxcursor-dev libxrandr-dev libxi-dev libasound2-dev`.

### Build and open the editor

```sh
git clone https://github.com/ardakaan012/Rail-.git
cd Rail-
cargo build --workspace     # builds the editor and the game runner (rail-run)
cargo run -p rail-editor    # opens the Project Manager
```

Build the whole workspace before you press Play, because Play starts the `rail-run` program next to the editor. On Windows you can run `check-editor.bat` instead. It builds everything, runs the editor's tests and clippy, writes the results to `check-log.txt`, and then opens the editor.

---

## Your first game in the editor

### A spinning cube (3D)

1. In the **Project Manager**, click **New Project**, give it a name, keep **3D** selected, and click **Create and Edit**.
2. In the Scene panel, click **Add Child Node**, choose **MeshInstance3D → Cube**, and click **Create**. Add a **Camera3D** and a **DirectionalLight3D** the same way.
3. Select the cube and press **W** to get the move tool, then drag an arrow in the viewport. In the Inspector, open **Material** and pick a color.
4. In the Inspector, click **Script → Attach Script…**, choose the **Rotate** template, and click **Create and Attach**.
5. Press **Play** (F5). The game runs in the **Game** tab. Click inside it to give it the keyboard and mouse, and click anywhere else to get back to the editor. Press **Stop** (F8) to end it.
6. Press **Ctrl+S** to save.

### A sprite you can move (2D)

Follow the same steps with the **2D** template, but add a **Sprite2D** instead of a cube. Give it an image by dropping a PNG onto its **Texture** field, then attach the **Move with keys (2D)** script. Press Play and move the sprite with W, A, S and D or the arrow keys.

### Viewport controls

| Action | 3D | 2D |
|---|---|---|
| Select | Left click | Left click |
| Box select | Drag on empty space | Drag on empty space |
| Orbit | Right drag | – |
| Pan | Middle drag, or Shift + right drag | Right or middle drag |
| Zoom | Mouse wheel | Mouse wheel |
| Focus on the selection | F, or double-click | Double-click empty space to fit everything |
| Tools | Q select, W move, E rotate, R scale | Drag to move |

Other shortcuts: Ctrl+Z / Ctrl+Y undo and redo, Ctrl+D duplicate, Delete, F2 rename, Ctrl+S save, Ctrl+N new scene, Ctrl+O open scene, F1 help.

---

## Rail Script

Rail Script is the language for node scripts (`.rail` files). Blocks are made by indentation, and a script can use the properties of the node it is attached to directly, the same way GDScript does:

```gdscript
extends Node3D

signal coin_collected(value: int)

@export var speed: float = 90.0              # editable in the Inspector
@export_range(0, 10, 0.5) var jump := 4.0

var turns := 0

func ready():
    print("Hello from ", name)

func update(delta: float):
    rotation_degrees.y += speed * delta
    if Input.is_action_pressed("move_left"):
        position.x -= 2.0 * delta
```

A character controller with physics looks like this:

```gdscript
var vel := Vec3(0, 0, 0)

func update(delta):
    vel.x = Input.get_axis("left", "right") * 4
    vel.y -= 9.8 * delta
    if is_on_floor() and Input.is_action_just_pressed("jump"):
        vel.y = 5
    vel = move_and_slide(vel)
```

Some details about the language:

- **Types**: `int`, `float`, `bool`, `String`, `Vec2`, `Vec3`, `Color`, `Transform`, `Array`, `Dictionary`, `Node`, `NodePath`. Types are optional and can be inferred with `:=`.
- **Lifecycle functions**: `ready()`, `update(delta)`, `physics_update(delta)`, `input(event)` and `exit()`.
- **Nodes and signals**: `$Child`, `get_node("path")`, signals, `connect(...)`, groups, and calling functions in other nodes' scripts.
- **Timing and motion**: timers for delayed and repeating work, and tweens for animating a property smoothly from code.
- **Game control**: `spawn_scene(...)` to add scene instances at runtime, `Game.set_paused / set_time_scale / quit`, and `Display.set_fullscreen / set_window_size / set_vsync`. Esc does not close a game unless the project asks for it, so you can use it for a pause menu.
- **Safety**: scripts run in a sandboxed VM with an instruction budget. An endless loop or a runtime error shows up in the Output panel with the line number. It never freezes or crashes the game.

The full reference is in [docs/RAIL_SCRIPT_V2.md](docs/RAIL_SCRIPT_V2.md). Scripts written in the older Rust-like syntax still load (see [docs/RAIL_SCRIPT.md](docs/RAIL_SCRIPT.md)).

---

## Writing parts of a game in Rust

For heavy work (a big simulation, complicated math, or a crate from crates.io), a project can contain its own Rust code. In the editor, **Project → Add Rust Code (native/)** creates a small Cargo project inside your project folder. You write *plugins*, which run on a node just like a script does:

```rust
use rail_math::{Quat, Vec3};
use rail_runtime::{NodeScript, ScriptCtx};

#[derive(Default)]
struct Spin { speed: f32 }

impl NodeScript for Spin {
    fn ready(&mut self, _ctx: &mut ScriptCtx) -> Result<(), String> {
        self.speed = 1.5;
        Ok(())
    }

    fn process(&mut self, ctx: &mut ScriptCtx, dt: f32) -> Result<(), String> {
        let mut t = ctx.tree.local(ctx.node).ok_or("the node is gone")?;
        t.rot = (Quat::from_axis_angle(Vec3::Y, self.speed * dt) * t.rot).normalize();
        ctx.tree.set_local(ctx.node, t);
        Ok(())
    }
}

fn main() {
    rail_run::run(|host| {
        host.register("Spin", || Box::new(Spin::default()));
    });
}
```

Once it is registered, `Spin` appears under **Script → Rust plugin** in the Inspector. Rust games can also register functions and signals for Rail Script to call. Plugins can read the world-space pose of every bone of a skinned model, and split a body part off as its own falling rigid body (used, for example, for dismemberment). See [docs/RUST.md](docs/RUST.md).

---

## Running and exporting games

### Running without the editor

`rail-run` plays a scene or a whole project in a window:

```sh
cargo run --release -p rail-run -- --project path/to/project.rail
cargo run --release -p rail-run -- --scene path/to/main.rscn --window 1280x720
```

Useful flags:

| Flag | What it does |
|---|---|
| `--renderer auto\|software\|gpu` | Choose the renderer. The default is the project's setting, which is `auto` unless you changed it. |
| `--vsync on\|off` | Turn VSync on or off for GPU drawing. It is on by default. |
| `--stats` | Show a stats line with frame time and renderer. You can also toggle it with F3 while the game runs. |
| `--collisions` | Draw collision shapes as wireframes. |
| `--window WxH` | Set the window size. |

When the game starts, it prints which renderer it chose (`Renderer: GPU, <adapter>` or `Renderer: software`).

### Exporting

In the editor, open **Project → Export…**. Each target (Windows, Linux) has a preset that is saved in the project as `export_presets.rail`. Each preset can use one of two layouts:

- **Single file**: one executable with the game's files packed inside it. On its first start it unpacks them into a cache folder.
- **Folder**: the executable next to a copy of the game's files, plus a `.zip` of that folder.

The game's name becomes the window title, and a PNG from the project becomes the window and taskbar icon. Release builds on Windows open without a console window. To export for the other operating system, you need a `rail-run` built for that system. Details are in [docs/EDITOR.md](docs/EDITOR.md#export).

---

## Samples

| Sample | How to run it | What it shows |
|---|---|---|
| **Extraction** (`games/extraction`) | `cargo run --release -p extraction` | The original game Rail was built for: a tactical top-down extraction shooter with a blend to first person, AI enemies, loot, weapons and a damage system. The level is a scene file (`assets/raid.rscn`). It also has a headless autopilot (`--headless --frames 3600`) that prints a deterministic result line, which is used as a regression check. |
| **Samples** (`samples/`) | `cargo run --release -p samples -- --scene <name>` | Small scenes: `platformer` (a 2D tile platformer), `walk` (a 3D level built from a scene file, an OBJ, glTF models and two scripts), `orbits` (the scene tree, signals and prefabs), `test` (camera and physics), `cube` and `cubes` (renderer stress tests). |

---

## How the repository is laid out

```
crates/                 the engine (it must not know about any particular game)
  rail-math             vectors, matrices, quaternions, RNG
  rail-core             fixed timestep, pools, events, job system, profiler, quality tiers
  rail-input            keys, mouse, input map / actions
  rail-render           renderer-neutral types: meshes, materials, draw lists, 2D, animation
  rail-raster           renderer #1: the CPU software rasterizer
  rail-render-wgpu      renderer #2: the GPU renderer (wgpu)
  rail-physics          3D physics
  rail-physics2d        2D physics
  rail-fx               particles, decals, debris
  rail-scene            node tree, scene files, resources, 2D, navigation, particles
  rail-assets           importers: PNG, glTF/GLB, OBJ, WAV, zip; file watching for hot reload
  rail-audio            WAV / Ogg Vorbis decoding, mixer, buses, effects
  rail-audio-device     sound output (cpal)
  rail-ui               in-game UI: canvas, fonts, Control nodes
  rail-script           Rail Script (lexer, parser, compiler, VM, debugger) and the plugin API
  rail-runtime          runs a scene: scripts, physics, animation, audio, hot reload
  rail-platform         window and input (winit)
  rail-app              frame loop, engine, command-line options
  rail-run              the game runner (what the editor's Play button and exported games use)
  rail-editor           the editor (egui)
  rail-editor-model     the editor's logic, separated from the UI so it can be unit-tested
  rail-legacy-editor    the first editor, drawn with the engine's own UI (kept for reference)
  rail-cli              the `rail` command-line tool (new, build, export, check)
  rail-camera           top-down / first-person camera blend
games/extraction        sample game #1
samples/                small sample scenes
docs/                   one guide per feature
tools/                  helper tools:
  gltool                small edits to .glb models (finger poses, weapon sights, clips)
  sfxgen                generates placeholder sound effects as WAV files
  texgen                generates tileable PBR texture sets and color-grading LUTs
  check.sh              the quality gate (Linux)
  make_ui_font.py       bakes the in-game UI font
```

More detail about how the crates depend on each other is in [ARCHITECTURE.md](ARCHITECTURE.md).

---

## File formats

Everything a project contains is plain text that you can read, diff and fix by hand. Most of it is [RON](https://github.com/ron-rs/ron).

| File | What it holds |
|---|---|
| `project.rail` | Project settings: name, main scene, window size, renderer, input map, icon, save folder |
| `*.rscn` | A scene: its resources and its tree of nodes |
| `*.rail` | A Rail Script |
| `*.rmat` | A material: albedo, roughness, metallic, emission, opacity, textures, UV scale |
| `*.ranim` | An animation made in the timeline |
| `*.rframes` | The frames of an `AnimatedSprite2D` |
| `default_bus_layout.rbus` | The audio bus layout |
| `export_presets.rail` | Export settings |
| `<image>.import` | Texture import settings (filter, repeat, max size) |

A short example scene:

```ron
resources: { "models/hero.glb": Gltf("models/hero.glb") },
nodes: [
    (name: "hero", kind: MeshInstance(mesh: "models/hero.glb")),
    (name: "music", kind: AudioSource(stream: "music/theme.ogg", autoplay: true, loop: true, bus: "Music")),
]
```

---

## Design rules

These rules have shaped the code from the start, and new code has to follow them:

1. **Safe Rust only.** Every crate has `#![forbid(unsafe_code)]`, and the workspace sets `unsafe_code = "forbid"` as well.
2. **The engine knows nothing about specific games.** Nothing in `crates/` depends on `games/` or `samples/`. A purity check (`rail-cli purity` / `tools/check.sh`) fails the build if game words like "player", "weapon" or "loot" show up in engine code.
3. **No allocations per frame.** Rendering, physics, effects, the scene tree, signals and scripts reuse their buffers. Allocation counts were checked with valgrind and do not grow with the length of a run. Loading, hot reload and the editor are allowed to allocate.
4. **Heavy dependencies stay at the edges.** The runtime crates do not use outside libraries. wgpu, egui, winit and cpal each live in their own crate, behind a feature where that makes sense.
5. **Deterministic simulation.** Physics and game logic run at a fixed 60 Hz.
6. **Readable data.** Scenes, projects, materials and animations are text files. Paths inside a project cannot point outside the project folder.

---

## Building, testing and linting

```sh
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

- **GPU tests on a machine without a GPU.** Set `RAIL_GPU_ALLOW_SOFTWARE=1`, which allows a software Vulkan driver such as lavapipe. The GPU renderer normally refuses software adapters, because Rail's own CPU renderer is faster on them.
- **Comparing the two renderers.** `cargo run --release -p rail-render-wgpu --bin rail-wgpu-check` draws the same test scene with both renderers, prints the frame time of each and how much the images differ, and writes `gpu_check_soft.png` and `gpu_check_gpu.png`.
- **The full quality gate.** `cargo run -p rail-cli -- check` (or `tools/check.sh` on Linux) builds everything, runs the tests and clippy, runs the purity scan, and runs the deterministic headless raid.

The tests cover the importers, scene save and load round trips, hot reload, both physics solvers, the Rail Script compiler and VM, animation blending, IK and retargeting, the editor model (selection, gizmos, undo and redo, play and stop, save), the exporter, and a check of the GPU 2D pass against the CPU drawing.

---

## Known limitations

- **Not everything has been tried by hand.** The newest features are covered by automated tests, but not all of them have been tested by hand on real hardware yet.
- **Windows and Linux only for now.** Web and Android export and multiplayer networking are planned but not started, there is no iOS export, and macOS is untested. The platform layer is a trait, so adding a new platform does not require touching the rest of the engine.
- **The CPU and GPU renderers do not look exactly the same.** The software renderer lights per vertex or per face, while the GPU lights per pixel, so smooth surfaces look a little different. On the CPU, roughness and metallic are approximated, see-through surfaces are dithered, and normal maps are simplified on the CPU. Decals are drawn as flat cards on the CPU, the CPU does not cut foliage shadows, and volumetric fog and LUT color grading are GPU-only.
- **The editor viewport does not run IK.** `SkeletonIK3D` only takes effect when the game is playing.
- **Window settings from scripts need a real window.** `Display.*` calls (fullscreen, window size) do nothing in the editor's Game tab.
- **Lightmaps are for static scenery.** Baking runs on the CPU and only covers meshes that do not move.
- **MultiMesh copies have no collision.** Scattered grass or rocks are visual only.
- **Ragdolls can still drift.** A ragdoll lying on the ground sometimes wakes up and slides a few centimeters.
- **The software renderer's light shadows are limited.** With Light shadows on, only the two nearest omni/spot lights cast moving shadows, and they update every second frame.
- **Some editor features are missing.** There are no floating or dockable panels and no four-view layout yet.

---

## Documentation

Each feature has its own guide in [`docs/`](docs):

| Guide | Topic |
|---|---|
| [EDITOR.md](docs/EDITOR.md) | The editor: first projects, the Inspector, materials, textures, export, shortcuts |
| [RAIL_SCRIPT_V2.md](docs/RAIL_SCRIPT_V2.md) | The Rail Script language and engine API |
| [RUST.md](docs/RUST.md) | Rust plugins and the script ↔ Rust bridge |
| [SCENES.md](docs/SCENES.md) | Scene instancing and overrides, paths, MultiMesh |
| [MODELS.md](docs/MODELS.md) | Importing 3D models, bones, IK |
| [ANIMATION.md](docs/ANIMATION.md) | Animator, timeline, blend trees, root motion, retargeting |
| [PHYSICS.md](docs/PHYSICS.md) | Bodies, shapes, layers, characters, joints, ragdolls |
| [2D.md](docs/2D.md) | Sprites, animated sprites, Camera2D, tile maps, 2D particles |
| [PARTICLES.md](docs/PARTICLES.md) | 3D particles |
| [NAVIGATION.md](docs/NAVIGATION.md) | Navigation meshes and agents |
| [LIGHTING.md](docs/LIGHTING.md) | Sun, omni and spot lights, sky, the modern look, fog, color grading, lightmaps, foliage |
| [GPU.md](docs/GPU.md) | The GPU renderer and how the renderer is chosen |
| [AUDIO.md](docs/AUDIO.md) | Sound nodes, buses, effects |
| [UI.md](docs/UI.md) | In-game UI controls and layout |
| [SAVING.md](docs/SAVING.md) | Save files and `user://` |
| [TRANSLATION.md](docs/TRANSLATION.md) | Translating a game into several languages |
| [DEBUGGER.md](docs/DEBUGGER.md) | The script debugger |
| [ARCHITECTURE.md](ARCHITECTURE.md) | How the engine is put together |

---

## License

Rail is released under the [MIT License](LICENSE). The editor uses the Inter font, and the in-game UI uses a font baked from it. Inter is licensed under the SIL Open Font License, which is included next to the font files (`OFL.txt`).
