# Scenes inside scenes

A scene file (`.rscn`) can be put inside another scene as one node: an
**instance**. A door, a lamp, a stack of crates: make it once as its
own scene, then add it to as many scenes as you like. The instance stays
linked to its file. Change the file, and every instance follows.

## Adding an instance

- Drag a `.rscn` file from FileSystem onto the 3D or 2D view (it lands under
  the mouse) or onto a node in the Scene panel (it goes under that node).
- Or: Scene > **Instance Scene…** (Ctrl+Shift+A), or right-click a node >
  Instance Scene…, and pick the file.

A scene cannot contain itself, directly or through other scenes; the editor
says so instead of adding it. Instances can nest up to 8 deep (a house
holding doors holding handles).

## What you can change

The instance node itself is yours: its **name**, **place** (position,
rotation, scale), **visibility**, **script** and **text**. You can also add
your own children under it.

The nodes inside it come from its file. They show in gray in the Scene panel
and cannot be moved, renamed, deleted or given new children here. Clicking
one in the viewport selects the whole instance; select it in the Scene
panel to change it.

**Overrides.** Select a node inside an instance in the Scene panel and
change its place, visibility, text or any Inspector property (a crate's
color, a light's energy, a sprite's frame...): the change is kept in this
scene, for this instance only. The scene file and the other instances stay
as they are, and later changes to the file still come through for
everything you did not change. The Inspector says "changed in this scene";
**Revert** puts the node back as the file has it.

To change the nodes for every instance:

- **Open**: Inspector > Open, or right-click > Open Its Scene, or click the
  🔗 next to the instance. Edit, save, come back.
- **Make Local** (right-click or Inspector): unlink the instance. Its nodes
  become this scene's own, editable here; changes to the file no longer
  show. Ctrl+Z undoes it.

When an instanced scene file changes on disk (saved from the editor, or
edited by hand), the open scene reloads its instances by itself, with the
selection and the undo history kept.

## Save Branch as Scene

Built something in a scene that you want to reuse? Right-click its top node
> **Save Branch as Scene…** (also in the Scene menu). The node and its
children go to a new scene file, and an instance of that file takes their
place, in the same spot. One Ctrl+Z puts the branch back as it was (the file
stays).

## In the file

An instance is a node with `instance:` instead of `kind:`. Only the link is
saved, not the nodes inside:

```text
(name: "FrontDoor", instance: "parts/door.rscn", pos: (0, 0, 4)),
```

`text:` and `data:` (the script) are written only when they differ from the
instanced scene's root; `data: ()` means "no script" when the file's root has
one.

Overrides are listed on the instance, by the node's path inside it, with
only what changed (`kind:` for properties, `pos`/`rot`/`scale`, `visible`,
`text`):

```text
(name: "RedCrate", instance: "crate.rscn", pos: (3, 0, 0), overrides: [
    (path: "Body", kind: MeshInstance(mesh: "box", tint: (1, 0, 0))),
    (path: "Body/Lid", pos: (0, 0.7, 0), rot: (0, 0, 0, 1), scale: (1, 1, 1), visible: false),
]),
```

An override whose node is no longer in the scene file is dropped.

## Missing files

If an instanced scene file is missing or broken, the editor still opens the
scene: the instance shows as an empty node with a warning in Output, and its
link is kept when you save. The game (Play, Export) stops with an error
naming the file instead, so a broken scene never ships quietly.

## From scripts

`spawn_scene("res://parts/door.rscn")` adds a scene at run time (not linked:
the game has no editor). Scenes spawned this way may themselves contain
instances.

## Paths (Path3D, PathFollow3D)

A **Path3D** is a smooth line through points: a rail track, a patrol
route, a camera move. Its points are listed in the Inspector (x, y, z
in the node's own space; **+** adds a point after one, the bin removes
it). The line goes through every point in order; **Closed** joins the
last point back to the first. The 3D view draws the line, and the
points get numbers when the path is selected.

In the 3D view, with the path selected: drag a point to move it along
the ground (hold **Shift** to move it up and down instead; snapping puts
it on 10 cm steps); **Ctrl+click** adds a point there (between the two
points it is near, else after the last, at the last point's height);
**Ctrl+Shift+click** on a point removes it. Each change is one undo step.

A **PathFollow3D** under a Path3D sits **Progress** meters along it. Put
what should move (a mesh, a camera, a whole scene) under the
PathFollow3D. **Loop** starts again from the start after the end;
**Rotate** turns it so -Z points along the path. In the editor it moves
as you change Progress (or the Ratio slider), so you can see where it
will be.

In the file the points are the Path3D's text, one `x y z` per line:

```
(name: "route", kind: Path3D(closed: true), text: "0 0 0\n10 0 0\n10 0 10"),
(name: "cart", parent: "route", kind: PathFollow3D(progress: 2.5)),
```

Scripts: `$route/cart.progress += 3.0 * delta`. See RAIL_SCRIPT_V2.md
for the rest.

## Many copies (MultiMeshInstance3D)

For grass, trees and rocks: add a **MultiMeshInstance3D** and put one or
more MeshInstance3D nodes under it. Each child is drawn **Count** times,
scattered in a box around the node (**Area** is the half size: 10, 0, 10
means 20 × 20 m on the node's ground). **Scale Min/Max** vary the size,
**Random Turn** turns each copy round Y, and **Seed** picks other places
(the same seed always gives the same places). The child itself is the
template: its own position and rotation are applied to every copy, and it
is not drawn where it stands. Several children (a tree and its leaves)
stay together.

On the GPU the copies of each part of the template are drawn together
(instancing: one draw call for all of them), so thousands of copies are
cheap to draw; the software renderer draws them one by one.

Limits: at most 20000 copies per node; copies have no collision. Use a
mesh LOD with a cull distance for far copies.
