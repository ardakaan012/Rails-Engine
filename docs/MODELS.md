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

IK works on legs too (tip: the foot, target: a node on the ground). It runs
in the game, not in the editor's 3D view. In the scene file:
`kind: SkeletonIK3D(tip: "mixamorig:LeftHand", target: "../RightHand/Rifle/Grip", pole: "", influence: 1)`.

## Materials and textures

A glTF model's materials come with it. When it is added to a scene the
editor writes, into a folder next to the model (`models/hero.glb` →
`models/hero/`):

- its images as PNG files (PNG images are copied, JPEG ones converted);
- a `.rmat` material per glTF material (`Skin.rmat`, `Glass_Pane.rmat`):
  color texture, normal map, glow (emissive color), metallic/roughness,
  and see-through (`BLEND`) as opacity.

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

Not read (yet): emissive textures, occlusion and metallic-roughness
textures, texture transforms, vertex morphs, cameras and lights in the
file. Models with several objects come in as one mesh.

## Inspector

A MeshInstance3D's Mesh section has a **Model** field: pick a model file
there, or drop one from the FileSystem on it, to change what the node
shows (Shape switches back to a built-in shape). Below it: triangles,
vertices, bones and the animations in the file, and **Add Animator** when
the model has animations but no Animator yet. A model with several
materials lists its surfaces with their `.rmat` files; the pencil opens
one in the Material editor.

## Changing and missing files

The editor checks the scene's model, animation, texture and material
files about twice a second. A file saved again (e.g. exported from
Blender) is loaded again by itself; Output says "Reloaded ...".

A model file that is deleted or moved shows as a small magenta cube, the
Inspector and Output say which file is missing, and the scene keeps the
file's name: put the file back and the model returns. The scene still
opens without it. A game (rail-run, an export) refuses to start with a
missing model and names the file.
