# GPU renderer (wgpu)

`crates/rail-render-wgpu` draws the whole 3D frame on the graphics card
(Vulkan, DirectX 12, Metal or OpenGL through wgpu 31):

- Meshes and textures are uploaded once and kept in GPU memory; a mesh or
  image is uploaded again only when it changes (its version).
- Transforms, per-pixel lighting (ambient, sun, highlight, emission),
  textures with cut-out holes, see-through surfaces (the same dither as the
  software renderer), the sun's shadows (a depth map with filtered
  comparison and slope-scaled bias), distance fog, the vision mask and the
  sky (gradient with a sun disk, or a panorama image) are drawn by shaders.
- With the WorldEnvironment's modern look (docs/LIGHTING.md) the 3D pass
  renders into a half-float HDR image; then post passes add SSAO (with a
  blur), bloom (a chain of down- and up-sampled levels), the ACES curve and
  sRGB, and FXAA. Soft shadows, normal maps and GGX/Fresnel metals are
  in the main shader. The classic look runs the same passes with those
  effects off, so it looks as before.
- When the GPU shows frames in the window itself, 2D sprites (Sprite2D,
  AnimatedSprite2D, TileMap2D, CPUParticles2D) and the game UI (Control
  nodes: panels, borders, images, text) are drawn by the GPU as well, as
  quads over the 3D image at the window's resolution (`rail_render::
  Draw2DList`, `quads.wgsl`): the CPU no longer draws them into the layer
  or uploads it. Only the debug overlay (F3 stats) stays on the CPU layer.
  In the editor's Game tab (frames read back) the CPU draws them as
  before. `tests/quads.rs` checks the GPU pass against the CPU drawing.
- It draws from the same `FrameDesc` and `DrawList` as the software
  renderer, so a game looks the same on both (lighting is per pixel on the
  GPU, per vertex or per face on the CPU, so smooth objects differ a little).
- A software (CPU) GPU adapter is refused: Rail's own software renderer is
  faster there. (`RAIL_GPU_ALLOW_SOFTWARE=1` allows it, for tests.)

## Drawing straight to the window

In a game window (`rail-run`, exported games) the GPU shows its frames in
the window itself: no frame is read back to the CPU. 2D sprites, the
game's UI and the stats line are still drawn on the CPU, on a layer the GPU
puts over its 3D image:

- only the rows of that layer that changed since the last frame are sent
  to the GPU (a stats line that changes: a few rows);
- when nothing is on it (a 3D game without UI), it is not used at all.

The stats line (F3) ends with `GPU` in this mode. Its time is the frame's
work: waiting for the screen (VSync) is not counted.

**VSync** (on by default): frames wait for the screen's refresh, so there
is no tearing and the GPU makes no frames the screen cannot show. Turn it
off in Project Settings (`vsync: false` in `project.rail`), or per run with
`rail-run ... --vsync off`.

If the window cannot be drawn on by the GPU (or loses its surface), the game
says so and shows frames the slower way: read back, then shown by the CPU.
The editor's Game tab always reads frames back (it shows them inside the
editor). Screenshots (F12) read the frame back once and put the layer over it.

## Status

The GPU renderer is part of the workspace and of `rail-run` (feature `gpu`,
on by default). Which renderer a game uses:

- `renderer: "auto"` in `project.rail` (the default): the GPU if the
  computer has a usable one, else software.
- `renderer: "software"`: always the software renderer.
- `renderer: "gpu"`: the GPU; if it can't start, a warning and software.
- `rail-run ... --renderer auto|software|gpu` overrides the project.

Set it in the editor under Project > Project Settings > Renderer. The game
prints which one it uses (`Renderer: GPU, <adapter>` or `Renderer:
software`), in a game window and in the editor's Game tab alike; the Game
tab also shows it in its bottom-right corner. The editor's viewport and the
benchmarks always use the software renderer. A build
without the GPU stack: `cargo build -p rail-run --no-default-features
--features window,audio`.

Compare both renderers on your machine:

```
cargo run --release -p rail-render-wgpu --bin rail-wgpu-check
```

It draws a test scene (flat and smooth shading, a texture, see-through,
glowing and metal surfaces, sun shadows, the sky) with both renderers,
then the same scene with the modern look and a normal-mapped slab
(`gpu_check_modern_gpu.png` / `_soft.png`),
writes `gpu_check_soft.png` and `gpu_check_gpu.png`, prints the time per
frame of each and how much the images differ, and ends with OK or FAIL.

## Many copies of the same prop

Opaque meshes are drawn sorted by mesh, part and texture, so the copies of
one prop anywhere in the scene (every tree of a kind, every fence piece of
an instanced scene, the same rock under different parents) go to the GPU as
one instanced draw. See-through meshes keep the order the scene gives them,
after the opaque ones. Nothing to set up: build levels from instanced
scenes and the repeats are cheap.
