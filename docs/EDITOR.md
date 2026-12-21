# Rail Editor

The editor is a separate program (`crates/rail-editor`, built with eframe/egui).
The game runs in its own program (`crates/rail-run`) and never needs the editor.

## Start

```
cargo build --workspace          # builds the editor AND the game runner (rail-run)
cargo run -p rail-editor       # opens the Project Manager
```

Linux needs the usual windowing libraries (on Arch/CachyOS:
`sudo pacman -S --needed base-devel libxkbcommon wayland libx11 libxcursor libxrandr libxi mesa`).
The first build downloads the egui crates, so it needs internet once.

## First project (3D)

1. Project Manager → **New Project** → name it, keep **3D**, **Create and Edit**.
2. Scene panel → **➕ Add Child Node** → *MeshInstance3D → Cube* → **Create**.
   Add a **Camera3D** and a **DirectionalLight3D** the same way.
3. Select the cube. Press **W** (Move) and drag an arrow in the viewport.
   Inspector → *Material* → pick a color.
4. Inspector → *Script* → **Attach Script…** → *Rotate* → **Create and Attach**.
5. **▶ Play** (F5) runs the game in the **Game** tab. Click the game to give
   it the keyboard and mouse; click anywhere else to use the editor again.
   **■ Stop** (F8) ends it. *Debug → Play in Game Tab* off = own window.
6. **Ctrl+S** saves. Project → *Quit to Project List* → *Recent Projects* → **Open**.

## First project (2D)

Same steps with the **2D** template: add a **Sprite2D**, give it an image
(Inspector → *Texture*, or drop a PNG on that field), drag it on the canvas,
**Attach Script… → Move with keys (2D)**, Play, and move it with W A S D or the arrows.

## Physics nodes

The full guide is docs/PHYSICS.md.

Add Child Node offers StaticBody, RigidBody and KinematicBody (3D and 2D),
CollisionShape3D / CollisionShape2D and Area2D. A new body comes with a
CollisionShape child. The shape's Inspector picks Box (Rectangle in 2D),
Sphere (Circle), Capsule or Mesh (the triangles of the body's
MeshInstance3D children) and its size. Bodies have collision Layer and Mask,
a Physics Material (friction, bounce) and, for RigidBody, Mass and Gravity
Scale. Shapes are drawn as light-blue wireframes, areas in green.
Older scenes with `CharacterBody` load as KinematicBody.

Joints (PinJoint3D, DistanceJoint3D, PinJoint2D, DistanceJoint2D) go under
a body (body A). Node B is a path from the joint to the other body, like
get_node (`../../Crate`); leave it empty to hold body A to the joint's place
in the world. A Distance joint has Min / Max (Max 0 = keep the starting
distance: a rod; Min 0 = a rope). Joints are drawn as orange lines.

## Export

Project → **Export…** (or the command palette) makes a game that runs
without the editor.

- **Presets**: one per target (Windows, Linux), saved in the project as
  `export_presets.rail`. Each has an output folder (default
  `export/windows`, `export/linux`, inside the project but never packed
  into the game), a file name, and a layout:
  - **Single file**: one program with the game's files packed inside
    (`MyGame.exe`). At its first start it unpacks them into a cache folder
    (`%LOCALAPPDATA%\rail-games` / `~/.cache/rail-games`).
  - **Folder**: the program next to a copy of the game's files, and a .zip
    of that folder. Linux games always get a .zip too (it keeps the
    program executable).
- **Game name and icon**: the window title (the project's name) and a PNG
  in the project for the window / taskbar icon (`icon` in project.rail).
  Windows games also carry it in the .exe file itself (16–256 px), so
  File Explorer, shortcuts and the desktop show it; other resources of
  the runner are kept. If the PNG cannot be read the export still runs
  and says so.
- **Runner**: the engine's game program the export starts from. Empty = a
  release build next to the editor (`cargo build --release -p rail-run`),
  else the debug build the editor uses for Play (slower, with a console
  window). For the other system, build rail-run for it (`--target …`) or
  on such a PC, and enter its path.

The export saves open scripts and the scene first. Release games open
without a console window on Windows.

## Textures

Drag PNG or JPG files from your file manager onto the editor window. They go
into the folder selected in the FileSystem. The game reads PNG only, so a
JPG is saved as a PNG copy when you drop it. A JPG already in the project
can be converted from its Import dialog.

Double-click an image in the FileSystem to open its **Import** dialog:

- **Filter**: Linear (smooth) or Nearest (sharp pixels, for pixel art).
- **Repeat**: tile the texture when a material's UV scale is above 1, or
  stretch the edge pixels.
- **Max size**: bigger images are shrunk to this when they are loaded. The
  file itself is not changed.

Press **Reimport** to save. The settings go in `<image>.import` next to the
image (hidden in the FileSystem). Default settings need no file. A running
game reloads a texture when its image or `.import` file changes.

## Materials

A material is a small text file (`.rmat`) in the project, usually in
`materials/`. Give a MeshInstance3D one in the Inspector (Material section →
Material): pick it from the list, drop a `.rmat` file from the FileSystem on
it, or press **+** to make a new one named after the node.

```
Material(
    albedo: (1, 1, 1),                 // color, multiplied with the node's Color
    albedo_texture: "textures/wood.png",
    emission: (0, 0, 0),               // glow, added after lighting
    opacity: 1,                        // below 1: see-through (dithered)
    roughness: 1,                      // below 1: a highlight from the sun
    metallic: 0,                       // 1: highlight takes the color, darker base
    normal_texture: "",                // kept for the GPU renderer
    uv_scale: (1, 1),                  // texture repeats
)
```

**Material editor:** double-click a `.rmat` file in the FileSystem, or press
the pencil next to Material in the Inspector (pressing **+** opens it too).
It has a live preview (sphere, cube or plane over a checkerboard, so you can
see opacity), color pickers for albedo and emission, sliders for opacity,
roughness and metallic, texture slots (pick a PNG or drop one from the
FileSystem) and UV scale. Every change shows at once in the 3D view on all
nodes using the material. **Save** writes the file. **Revert**, or closing
the window, goes back to what the file says.

The game and the editor viewport both show materials. Many nodes can share
one file; when the file changes the running game reloads it. Textures are PNG
files; texels under 50 % alpha are cut out. The software renderer
approximates roughness/metallic with one highlight and draws opacity as a
dither pattern (no sorting needed); the normal map is stored but only used
by the GPU renderer later.

## Animation

Add an **Animator** node, add `.ranim` or `.glb` files to it in the Inspector,
edit them in the **Animation** tab (timeline), and play them from scripts (`$Animator.play("walk", 0.2)`). See
[ANIMATION.md](ANIMATION.md).

## User interface

Menus and HUDs are UI control nodes (Label, Button, Panel, containers, ...),
drawn over the game. See [UI.md](UI.md).

## Viewport controls

| Action | 3D | 2D |
|---|---|---|
| Select | left click | left click |
| Orbit | right drag | – |
| Pan | middle drag or Shift + right drag | right or middle drag |
| Zoom | mouse wheel | mouse wheel |
| Focus selection | F or double-click | double-click empty space: fit |
| Camera preview | select a Camera3D: its view appears bottom-right | – |
| Tools | Q Select, W Move, E Rotate, R Scale | drag to move |
| Snap | 📏 Snap button; hold Ctrl to invert | same |

Other shortcuts: Ctrl+Z / Ctrl+Y undo/redo, Ctrl+D duplicate, Delete, F2 rename,
Ctrl+S save, Ctrl+Shift+S save as, Ctrl+N new scene, Ctrl+O open scene, F1 help,
Ctrl+Q quit.

## Inspector

- Every property has a tooltip, a reset arrow when it differs from the
  default, and Copy / Paste / Reset on right-click. Changed values are
  marked with an accent bar.
- Number fields: drag to change (Ctrl = fine, Shift = coarse) or click and
  type a value, with units (`2 m`, `90°`) or math (`2*3`).
- Colors: click the swatch for the picker (square, hue, alpha, hex, RGB/HSV,
  eyedropper, recent colors, project palette saved in project.rail).
- Filter box, pin button, sections remembered per node type, Ctrl+click
  several nodes to edit them together, Node tab with signals and groups.
- `@export` variables of the node's script appear under Script.

## Script editor

Tabs, syntax colors, auto-indent, bracket matching, Ctrl+F find,
Ctrl+H replace, Ctrl+G go to line, Ctrl+Space suggestions (they also appear
while typing), the error underlined as you type, and help when hovering
engine names. The language is described in docs/RAIL_SCRIPT_V2.md.

Several carets: **Alt+Click** adds one where you click (the cursor's old
place keeps one), **Ctrl+Alt+↓ / ↑** adds one on the next / previous line.
Typing, Backspace, Delete, Enter, Tab, paste and the arrow, Home and End
keys then act at every caret. A plain click or **Esc** goes back to one.
(Selections and Ctrl+Z work on the main cursor only.)

## Tools

| Shortcut | Tool |
|---|---|
| Ctrl+Shift+P | Command palette: search and run any command |
| Ctrl+P | Quick open any project file |
| Ctrl+Shift+F | Search text in every script |
| F1 | Documentation browser |
| History tab | Every change; click one to go back to it |
| Profiler tab | Frame time graph and draw calls of the running game |
| Output tab | Filter, colors, click an error to open the script at that line |

**Box selection.** In the 3D and 2D views, drag on empty space (in 3D,
anywhere off the gizmo; Shift+drag even over it) to draw a box: the nodes
inside are selected. Shift or Ctrl adds them to the selection. In the 2D
view, dragging one of several selected nodes moves them all. OmniLight3D
nodes show their range as three circles.

The editor saves a copy of an unsaved scene every minute
(`.rail_autosave/`) and offers to restore it after a crash. Files dragged
from your file manager onto the editor are copied into the project.
Project Settings has an Input Map (actions and keys) that the game uses.
Every letter A–Z, the digits 0–9, F1–F5 and F12, the arrows, Space, Shift,
Ctrl, Alt, Tab, Esc, Enter, Backspace, Delete, Home, End, both mouse buttons
and the gamepad's buttons can be bound.

## Known limits

- Lighting: the first visible DirectionalLight3D is the sun (without one, a
  default light is used); up to 16 OmniLight3D / SpotLight3D light the
  frame too (with **Shadow** on, they cast shadows on the GPU, and in the
  software renderer when Project Settings > Light shadows is on). A LightmapGI bakes the light of meshes that
  stay still (with shadows of every light and bounced light). See
  [LIGHTING.md](LIGHTING.md).
- Physics runs when you press Play (fixed 60 steps per second). 3D rigid
  bodies collide with their real shapes (boxes turn, spheres roll,
  capsules lie down, static Mesh shapes use their triangles) and respect
  layers and masks; joints: pin, distance, hinge, slider. 2D bodies use the
  2D solver (rectangles do not rotate). See [PHYSICS.md](PHYSICS.md).
- Play in the Game tab shares the CPU with the editor; Display.* calls
  (fullscreen, window size) only work in a game window.
- Not built yet: dockable/floating panels, 4-view layout.
- Export: a game for the other system needs a runner built for it (see
  Export). Explorer may show an old icon until its icon cache refreshes.
