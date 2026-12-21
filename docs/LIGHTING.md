# Lights, shadows and sky

## The sun

The scene's first **DirectionalLight3D** lights everything from the
direction it points to (its -Z axis). Its color and energy set the light.

**Shadow** (Inspector, off by default): things cast shadows in its light.
Shadows reach 40 m from the camera; the shadow map's size follows the
quality tier (Low 512, Medium 1024, High 2048, Ultra 4096 texels). With the classic look, edges are softened over one texel; the modern
look's **Shadow Softness** blurs them wider on the GPU (see below). In full shadow a surface keeps only its ambient
light (and its emission).

Shadows are drawn by both renderers. On the software renderer they cost
time (the scene is drawn once more from the sun, and shadowed pixels test
the map), so the setting is off unless you turn it on. Scenes without it
render exactly as before.

```
(name: "sun", kind: Light(color: (1, 0.95, 0.85), intensity: 1.1, range: 0, shadow: true), rot: (-0.5, 0.3, 0.15, 0.8)),
```

## Omni and spot lights

**OmniLight3D** is a bulb: it lights all around it and fades out at its
**Range** (meters). **SpotLight3D** is a cone along its -Z axis (a
flashlight, a street lamp): **Angle** is half the cone's opening in
degrees, the edge is soft, and it fades out at its Range. Both have Color
and **Energy**; the editor shows the range (three circles) or the cone.

- Up to 16 omni and spot lights light a frame; with more, the 16 nearest
  to the camera are used. Each mesh is lit by those whose range reaches it.
- With **Shadow** on, an OmniLight3D or SpotLight3D casts shadows: things
  shade what is behind them (a campfire, a lamp over a table, a
  flashlight). On the GPU renderer and the editor's GPU view: 16 shadow
  maps of 1024×1024 go to the shadow-casting lights nearest the camera; a
  spot light takes one, an omni light six (one per side of a cube), so
  e.g. 2 omni and 4 spot lights at once. The software renderer draws
  them only when the project asks (Project Settings > **Light shadows**,
  `light_shadows: true` in project.rail; off by default, they cost frame
  time): the 2 nearest such lights, an omni light with a cube of 256×256
  sides, a spot with 512×512 (only the sides its cone reaches, usually
  one), each redrawn every second frame. Without it, baked light
  (LightmapGI, below) still has every light's shadows on the meshes that
  stay still, in both renderers. In the file: `Light(..., range: 6, shadow: true)`,
  `SpotLight(..., shadow: true)`.
- The sun's shadows do not darken omni and spot light.
- The software renderer lights per vertex (Shading: Vertex) or per face
  (Flat), so a light on a big flat floor shows best when the floor is
  made of several pieces or uses vertex shading; the GPU lights per pixel.
- Scripts: `light_energy`, `omni_range`, `spot_range`, `spot_angle` and
  `color` (a flickering fire: `light_energy = 1.0 + randf() * 0.4`).

```
(name: "lamp", kind: Light(color: (1, 0.7, 0.4), intensity: 1.5, range: 6), pos: (0, 2, 0)),
(name: "torch", kind: SpotLight(color: (1, 1, 0.9), intensity: 2, range: 12, angle: 25), pos: (0, 4, 0), rot: (-0.7071, 0, 0, 0.7071)),
```

## The sky

A **WorldEnvironment** node draws the sky where nothing else is:

- **Gradient**: Top, Horizon and Ground colors, and the sun's disk (Sun
  Size in degrees, 0 = none) where the DirectionalLight3D shines from. Far
  away things fade into the Horizon color.
- **Panorama**: a PNG all around the world (equirectangular: twice as wide
  as high).
- **Energy**: brightness.

```
(name: "env", kind: WorldEnvironment(sky: Gradient(top: (0.22, 0.42, 0.75), horizon: (0.7, 0.78, 0.86), ground: (0.3, 0.28, 0.25), sun_size: 2), energy: 1)),
(name: "env", kind: WorldEnvironment(sky: Panorama("sky/day.png"))),
```

The editor's 3D view shows the sky and the shadows as the game does.

## The look

The WorldEnvironment's **Look** section sets how light becomes the final
picture. **New 3D scenes and new WorldEnvironment nodes use the modern
look**, and a new 3D scene also starts with a DirectionalLight3D "Sun" with
shadows on. Older scenes keep the classic look (nothing written means
classic) until you press **Modern** in the Inspector.

| Setting | What it does | Modern | Renderer |
|---|---|---|---|
| Tonemap: Filmic (ACES) | Light is added in linear color (sRGB textures and colors are converted), then the ACES curve rolls bright parts off softly instead of clipping them. | on | both |
| Exposure | Brightness before the curve. | 1 | both |
| Sky Ambient | Ambient light from the sky: surfaces facing up take the sky's top color, sideways the horizon, down the ground (a panorama: its average up, around and down). 0 = the flat ambient. | 1 | both |
| Shadow Softness | Wider, smooth shadow edges (12 rotated samples, normal-offset so walls get no acne). | 1.5 | GPU |
| SSAO | Corners and creases get darker (screen-space ambient occlusion). | 0.8 | GPU |
| SSAO Radius | How far SSAO looks, in meters. | 0.5 | GPU |
| Bloom | Bright parts (sun disk, emission, highlights) glow. | 0.3 | GPU |
| Bloom Threshold | How bright a part must be to glow. | 1 | GPU |
| FXAA | Smooths jagged edges. | on | GPU |

The **Classic** preset turns everything off: the picture is exactly as
before (and the software renderer is fastest). On the software renderer the
filmic curve costs nothing extra (a 256-entry table per frame); the GPU-only
settings are simply not drawn there.

With the filmic tonemap the GPU also lights materials physically
(Cook-Torrance: GGX, Smith, Schlick). Reflections come from a small cube
made from the sky (32² per face, six roughness levels, made again only
when the sky or the sun changes): smooth surfaces reflect it sharply,
rough ones a blur of it. A material's PBR textures (normal map,
metallic-roughness, occlusion, emission; see MODELS.md) are used on the
GPU; the software renderer uses the color texture and a cheap normal map.
Light probes (LightmapGI) dim the sky's reflection where they see less
sky.

```
(name: "env", kind: WorldEnvironment(sky: Gradient(top: (0.22, 0.42, 0.75), horizon: (0.7, 0.78, 0.86), ground: (0.3, 0.28, 0.25), sun_size: 2), energy: 1,
    tonemap: Aces, exposure: 1, sky_ambient: 1, shadow_softness: 1.5, ssao: 0.8, ssao_radius: 0.5, bloom: 0.3, bloom_threshold: 1, fxaa: true)),
```

Only settings that differ from the classic look are written to the file.

The editor's 3D view is drawn on the GPU too (Editor Settings → *3D View →
Draw on the GPU*, on by default), so it shows soft shadows, SSAO, bloom and
the rest as the game does; without a usable GPU it falls back to the
software renderer.

## Height fog

The WorldEnvironment's Look section has **Height Fog**: fog that is thick
near the ground, thins out going up and builds up with distance, so far
buildings and trees fade into it and the horizon disappears.

| Setting | What it does |
|---|---|
| Fog Density | How thick it is at Fog Height, per meter (0 = off; 0.02-0.08 hides things 50-150 m away). |
| Fog Color | Its color. |
| Fog Height | World height (y) where it is that thick; thicker below, thinner above. |
| Height Falloff | How fast it thins going up, per meter (0 = the same everywhere). |
| Fog Start | No fog nearer than this (meters). |
| Sun Glow | It is brighter looking toward the sun. |
| Volumetric | Light shafts (GPU): the sun's light in the fog with the sun's shadows, drawn at a quarter of the size and added on. 0 = off. Needs the sun's shadows. |

Both renderers draw height fog over meshes and the sky (the software
renderer per vertex, so very big triangles show it a little less
exactly); volumetric light only the GPU. In the file (only when on):

```
WorldEnvironment(..., fog_color: (0.45, 0.52, 0.58), fog_density: 0.05, fog_height: 0, fog_falloff: 0.15, fog_start: 2, fog_sun_scatter: 0.3, volumetric_fog: 0.6)
```

The presets (Modern, Classic) keep the fog as it is.

## Color grading

The WorldEnvironment's **Color Grading** section changes the finished
colors (after tone mapping):

| Setting | What it does | Renderer |
|---|---|---|
| Color Table | A LUT image: 16 slices of 16×16 side by side (256×16 PNG); blue goes from slice to slice, red across a slice, green down. Each texel is the color its position becomes. | GPU |
| Table Strength | How much of the table is used. | GPU |
| Saturation | 1 = as is, 0 = grey. | both |
| Contrast | 1 = as is. | both |
| Shadows / Midtones / Highlights Tint | A color pushed into the dark, middle and bright parts (white = none), by Tint Strength. | both |
| Vignette | Darker corners. | both |
| Film Grain | A light noise that moves every frame. | GPU |

In the file (only what differs from neutral): `grade_lut: "textures/cold.png", lut_strength: 1, saturation: 0.75, contrast: 1.1, shadows_tint: (0.6, 0.75, 1), midtones_tint: ..., highlights_tint: ..., tint_strength: 0.5, vignette: 0.35, grain: 0.06`.
`tools/texgen` makes color tables (see its `lut` command).

## Baked light (LightmapGI)

Light on meshes that never move can be worked out once, in the editor, and
kept in textures: every light's shadows (the sun's, omni and spot lights'),
the sky's light that reaches less into corners and under things, and light
bounced from surface to surface (a red wall tints the floor near it). The
game then draws those meshes with their baked light, which costs less than
lighting them and looks better.

1. Add a **LightmapGI** node anywhere in the scene and save the scene.
2. In its Inspector set **Texel Size** (meters per lightmap pixel; 0.1 by
   default), **Bounces** (2) and **Quality** (Low / Medium / High: rays per
   pixel), and press **Bake Lightmaps**. The bake runs in the background
   (a progress bar, Cancel); the 3D view shows the result when it is done.
3. Bake again after moving static meshes or changing the lights or sky.
   **Hide** shows the scene without it (in the editor only).

What is baked: every visible MeshInstance3D that stays still: not under a
RigidBody3D or CharacterBody3D, a PathFollow3D, a BoneAttachment3D or a
MultiMeshInstance3D, without an Animator, AnimationTree or Ragdoll3D next to
it or above it, not a skinned model, not Unlit, and with no script on it or
above it (a script could move it). StaticBody3D floors, walls and props are
the usual candidates.

Moving things (characters, rigid bodies) keep their sun, omni and spot
light, and their sun shadows still fall on baked meshes: the lightmap
keeps which part of each pixel's light is the sun's, and a moving shadow
takes that part away. Their ambient light comes from **light probes**
the bake places on a grid (2 m apart, over the static meshes and 2 m above
them): each knows the light arriving from above, from the sides and from
below there, sky and bounced light alike. A character walking under a roof
gets darker, next to a red wall it gets a red tint. The probes nearest a
mesh's middle are blended (both renderers); probes inside walls are left
out.

The files are kept next to the scene: `level.rscn` → `level.lightmap/`
(`lightmap.ron` and `page0.png`, …; a page is at most 2048 × 2048). Export
them with the game. A mesh whose shape changed since the bake is drawn as
before (the Inspector and the game's output say so).

Limits: the bake runs on the CPU (all cores); a large scene at a small
texel size takes minutes (very large scenes get a bigger texel size so it
stays under about 6 million pixels). Each flat part of a mesh gets its own
area, so round models use many small ones. Textures on baked meshes are
seen at the lightmap's resolution. Probes are 2 m apart (farther in very
large scenes), so small dark corners do not show on moving things; one
value per mesh (a MultiMesh's copies share it). A light changed by a
script does not change baked light. The lightmap is baked for the scene's look (classic or modern); bake
again after switching it.

## Foliage: double-sided, cut-out shadows, wind

A material (`.rmat`, Material editor) has two settings for plants:

- **Double Sided** (`double_sided: true`): both sides are drawn (leaves,
  grass cards, fences, cloth). With a color texture, the texture's
  see-through texels (alpha < 0.5) are cut out of the picture *and* of the
  sun's and the spot lights' shadows on the GPU, so a leaf card casts a leaf
  shadow, not a square. Some sun also shines through to the back side.
  glTF materials with `doubleSided` or `alphaMode: MASK` import as
  double-sided.
- **Wind** (`wind: 0.3`): how much it sways, per meter above the mesh's
  origin, growing with the height squared: roots and trunks stay, tips move.
  Grass about 0.3, bushes 0.15, trees 0.03. Put the mesh's origin at its
  foot.

The wind itself is on the WorldEnvironment: `wind_strength` (0 = calm),
`wind_direction` (degrees around Y; 0 blows toward -Z, 90 toward -X) and
`wind_speed`. It moves with game time (paused games stand still). Both
renderers sway the same way (`rail_render::Wind::sway`); the GPU also sways
the shadows. The software renderer draws double-sided faces but does not
cut its shadows.

### Scattering grass and bushes

A MultiMeshInstance3D repeats its MeshInstance children (see MODELS.md).
For ground cover give it **Thin From** / **Thin To** (`thin_start`,
`thin_end`, meters from the camera): all copies are drawn up to Thin From,
fewer and fewer up to Thin To, none past it. The same copies go first, so
nothing pops back and forth as the camera moves. A good start for grass is
`count: 4000, extent: (40, 0, 40), thin_start: 15, thin_end: 40`.
