# 3D models

Rail shows 3D models from `.glb` / `.gltf` (glTF 2.0) and `.obj` files.
Put the file anywhere inside the project folder; the FileSystem panel
lists it.

## Adding a model to a scene

- **Drag it into the 3D view.** It lands on the ground (y = 0) under the
  mouse, or where the camera looks if the mouse is over the sky.
- **Drag it onto a node in the Scene panel.** It is added under that node
  (on the empty space below the tree: under the root).
- **Double-click it** (or right-click > Add to Scene): added under the
  selected node, at its origin.

The model becomes a `MeshInstance3D` named after the file (`hero`,
`hero2`, ...). Copies of the same file share one mesh. One Ctrl+Z removes
it again.

In the scene file the model is a mesh resource with the file's path:

```
resources: { "models/hero.glb": Gltf("models/hero.glb") },
nodes: [ (name: "hero", kind: MeshInstance(mesh: "models/hero.glb")), ... ]
```

## Animated models

A skinned glTF model with animations also gets an **Animator** under it
that plays the clips straight from the model file
(`animations: ["models/hero.glb"]`); no files are written. If a clip's
name contains "idle", it plays on start; otherwise pick one under
Autoplay in the Animator's Inspector. Scripts play the others:

```
var anim = get_node("hero/Animator")
anim.play("Run", 0.2)          # cross-fade over 0.2 s
anim.queue("Idle")             # after Run ends
anim.seek(0.5)                 # jump to 0.5 s into the animation
anim.set_speed(0.5)            # slow motion (0 freezes it)
print(anim.get_position(), " / ", anim.get_length())
```

Where a bone is in the world: put a BoneAttachment3D on it (below) and
read its `global_position`.

To see an animation in the editor, select the Animator and press
**Preview** (or pick a clip from the list next to it): the model and
everything on its bones move, looping, without changing the scene. Stop
puts everything back. The timeline (Animation tab) shows bone tracks the
same way while you scrub or play.

The clips of a `.glb` name their bones only (`"Spine"`); in an Animator
a name that is not a node is a bone of the Animator's parent, the model.
In `.ranim` files write `Node:bone` (`"hero:Spine"`) as before.

## Things on bones (BoneAttachment3D)

To hold a sword in a hand or put a hat on a head, add a
**BoneAttachment3D** under the model's MeshInstance3D, pick the bone in
the Inspector (the list is the model's skeleton), and put the sword under
it. In the editor it sits where the bone is in the model's rest pose; in
the game it follows the bone every frame, so its children move with the
animation.

```
hero (MeshInstance3D: models/hero.glb)
├── Animator
└── RightHand (BoneAttachment3D, bone: "Hand.R")
    └── sword (MeshInstance3D)
```

In the scene file: `kind: BoneAttachment(bone: "Hand.R")`.

## Import settings (size and up axis)

A model made in centimeters comes in 100 times too big; one made with Z
up lies on its back. Right-click the model in the FileSystem panel and
choose **Import Settings…**:

- **Scale**: multiplies the whole model (`cm → m` sets 0.01).
- **Up axis**: Z turns a Z-up model so its up is +Y.

**Apply** writes `models/hero.glb.import` next to the model (the model
file is not changed) and every scene using the model shows it at once; a
running game picks it up too. Skinned models are turned and scaled above
their skeleton, so bones, animations, BoneAttachment3D and IK all fit.
Works for glTF and OBJ. In the file: `ModelImport(scale: 0.01, up: Z)`.

## Hands on things (SkeletonIK3D)

A rifle held in the right hand should also have the left hand on its
grip, whatever the animation does. Add a **SkeletonIK3D** under the
model's MeshInstance3D, pick the **Tip Bone** (the left hand) and write
the **Target**: the path, from the IK node, of a Node3D placed where the
hand should be. Each frame, after the animation, the hand's two parent
bones (forearm and upper arm) turn so the hand reaches it; the bones keep
their length, and a target out of reach gets the arm stretched toward it.

```
soldier (MeshInstance3D: models/soldier.glb)
├── Animator
├── RightHand (BoneAttachment3D, bone: "mixamorig:RightHand")
│   └── Rifle (MeshInstance3D)
│       └── Grip (Node3D)            ← where the left hand goes
└── LeftHandIK (SkeletonIK3D, tip: "mixamorig:LeftHand", target: "../RightHand/Rifle/Grip")
```

- **Pole**: an optional node path the elbow (or knee) bends toward. Empty:
  it bends the way the animation has it.
- **Influence** 0..1: 0 is the animation as it is, 1 the hand fully on the
  target. Scripts can fade it: `$LeftHandIK.influence = 0.0` while reloading.
- **Use Target Rotation**: the hand also turns like the target node.

IK works on legs too (tip: the foot, target: a node on the ground). The
editor's 3D view shows it too: the model in its rest pose (or the clip
the Animator preview plays) with the IK applied, so moving the target
moves the arm as you place it. That is only a preview: the scene file
keeps the model as it is. In the scene file:
`kind: SkeletonIK3D(tip: "mixamorig:LeftHand", target: "../RightHand/Rifle/Grip", pole: "", influence: 1)`.

## Materials and textures

A glTF model's materials come with it. When it is added to a scene the
editor writes, into a folder next to the model (`models/hero.glb` →
`models/hero/`):

- its images as PNG files (PNG images are copied, JPEG ones converted);
- a `.rmat` material per glTF material (`Skin.rmat`, `Glass_Pane.rmat`):
  the PBR textures (color, normal map with its strength,
  metallic-roughness, occlusion with its strength, emission), the
  emissive color, metallic and roughness factors, and see-through
  (`BLEND`) as opacity. An emission texture with a black emissive factor
  glows at its own color.

The model's base colors stay in its vertex colors, so a material's own
color starts white. Files that are already there are kept: edit a `.rmat`
in the Material editor and adding the model again does not undo it.
FileSystem > right-click the model > **Re-import Materials** makes them
again from the file (your edits to them are lost).

Each glTF material becomes a *surface*: the triangles that use it, drawn
with its `.rmat`. In the scene file the mesh resource lists the files, one
per glTF material (`""` = none):

```
"models/hero.glb": Gltf("models/hero.glb", ["models/hero/Skin.rmat", "models/hero/Glass_Pane.rmat"]),
```

A Material set on the MeshInstance3D itself replaces all of them (an
override). A missing `.rmat`: the editor draws that part plain, a game
names the file and stops.

Tangents (`TANGENT`) are read for normal maps; a model without them gets
them made from its texture coordinates (glTF's convention: the normal
map's green points up in the image).

OBJ files work the same way with their MTL file: a `.rmat` per MTL
material (`models/hut.obj` → `models/hut/Wood.rmat`) with `map_Kd`
(color), `norm`/`map_Bump`/`bump` (taken as a normal map), `map_Ke` and
`Ke` (emission), `Pr`/`Pm` or `Ns` (roughness, metallic) and `d`/`Tr`
(opacity). PNG maps inside the project are used where they are; JPEG and
others are converted into the folder. The scene names them like glTF's:
`Obj("models/hut.obj", ["models/hut/Wood.rmat", ...])`.

Not read (yet): texture transforms, vertex morphs, cameras and lights in
the file, OBJ's separate `map_Pr`/`map_Pm` images (pack them as glTF's
metallic-roughness texture: green = roughness, blue = metallic). Models
with several objects come in as one mesh.

### The material file (`.rmat`)

```
Material(
    albedo: (1, 1, 1), albedo_texture: "textures/concrete_albedo.png",
    emission: (0, 0, 0), opacity: 1, roughness: 1, metallic: 0,
    normal_texture: "textures/concrete_normal.png", uv_scale: (2, 2),
    metal_rough_texture: "textures/concrete_mr.png",
    occlusion_texture: "textures/concrete_ao.png",
    emission_texture: "", normal_scale: 1, occlusion_strength: 1,
)
```

Fields an older file lacks get their defaults, so old materials look as
they did. The GPU renderer uses all of it (Cook-Torrance light: GGX,
Smith, Schlick; the sky's prefiltered reflection, sharper the smoother
the surface; occlusion darkens ambient light and reflections). The
software renderer uses the color texture, emission, opacity, a highlight
from roughness / metallic and a cheap normal map (per pixel: brighter
where the map faces the sun; only on surfaces that also have a color
texture). Textures with Linear filtering get mip levels on the GPU.

## Inspector

A MeshInstance3D's Mesh section has a **Model** field: pick a model file
there, or drop one from the FileSystem on it, to change what the node
shows (Shape switches back to a built-in shape). Below it: triangles,
vertices, bones and the animations in the file, and **Add Animator** when
the model has animations but no Animator yet. A model with several
materials lists its surfaces with their `.rmat` files; the pencil opens
one in the Material editor. Under a node's Material the Inspector lists
the texture slots the material fills; the Material editor has a slot for
each (drop a PNG from the FileSystem) and the normal and occlusion
strengths.

## Changing and missing files

The editor checks the scene's model, animation, texture and material
files about twice a second. A file saved again (e.g. exported from
Blender) is loaded again by itself; Output says "Reloaded ...".

A model file that is deleted or moved shows as a small magenta cube, the
Inspector and Output say which file is missing, and the scene keeps the
file's name: put the file back and the model returns. The scene still
opens without it. A game (rail-run, an export) refuses to start with a
missing model and names the file.

## Texture sets from texgen

`tools/texgen` makes tileable PBR texture sets procedurally (no downloads),
the same files every run:

```text
cargo run --release -p texgen -- sets "<project folder>" 512
cargo run --release -p texgen -- lut "<project folder>/textures/lut_cold.png" cold
```

`sets` writes `textures/<name>_albedo.png`, `_normal.png` (glTF, green up)
and `_orm.png` (occlusion red, roughness green, metallic blue: both the
metal/rough and the occlusion map of the material), and
`materials/<name>.rmat`, for: concrete, plaster (peeling to brick), rust
(painted metal), dirt, wood (planks), grass_ground, asphalt, bark, brick,
and two plant cards with alpha: grass_card and leaves_card (double-sided,
with wind; see LIGHTING.md, Foliage). Set a material's UV Scale to repeat
the tile over big surfaces.

`lut` writes a color table for the WorldEnvironment's `grade_lut`:
`cold` (washed out, blue-green shadows) or `neutral` (no change, a start
for painting your own).

## Built-in shapes: textures that repeat by the meter

The scene file's built-in meshes (`Cuboid`, `Grid`, `Wedge`) take a `tile`
size in meters:

```text
"wall": Cuboid(half: (4, 1.5, 0.15), color: (1, 1, 1), tile: 2),
"ground": Grid(size: (200, 200), div: (48, 48), color: (1, 1, 1), tile: 3),
```

With `tile`, each face's texture coordinates come from the box's own
coordinates in meters (box-projected), so a material's texture repeats
every `tile` meters on every face, whatever the face's size: a 9 m wall
and a 1 m pillar show bricks of the same size. Without it, each face
stretches the texture once over itself, as before. Normal maps stay right
on every side (no face is mirrored).
