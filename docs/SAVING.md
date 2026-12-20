# Saving and loading

Games keep saves, settings and unlocks in files. Rail Script does it with
`Save.*`; Rust plugins with `ctx.bus.storage` (see [RUST.md](RUST.md)).

```
func save_game():
    var data = {
        "version": 1,
        "level": current_level,
        "coins": coins,
        "position": get_node("Hero").position,
    }
    if not Save.write("user://save.ron", data):
        print("could not save")      # Output has the reason

func load_game():
    var data = Save.read("user://save.ron", {})
    if data.is_empty():
        return                        # no save yet: a new game
    current_level = data["level"]
    coins = data["coins"]
    get_node("Hero").position = data["position"]
```

## Where files go

| Path | What it is |
|------|------------|
| `user://...` | The player's save folder. Read and write. |
| `res://...` | The game's own files (the project folder; inside the exported game). Read only. |

`user://` is a folder of the game's own in the system's place for program
data:

| System  | Folder |
|---------|--------|
| Windows | `%APPDATA%\<folder>\` (like `C:\Users\you\AppData\Roaming\My Game\`) |
| Linux   | `~/.local/share/<folder>/` (or `$XDG_DATA_HOME`) |
| macOS   | `~/Library/Application Support/<folder>/` |

`<folder>` is the project's name, or **Project Settings > Save folder** if
set (`user_dir:` in `project.rail`). Pick it before you release the game:
renaming the project or the folder later leaves players' old saves behind.
**Project > Open User Data Folder** shows it. Playing from the editor and the
exported game use the same folder, so a save made while testing is there in
the exported game too (delete it from that folder to start fresh).

Paths stay inside these folders: `..`, drive letters and absolute paths are
refused. Folders are made as needed (`user://slots/1.ron` works on the first
save).

## Functions

| Function | |
|---|---|
| `Save.write(path, value) -> bool` | Saves `value` to a `user://` file. `false` (and a warning in Output) if it could not. |
| `Save.read(path, default)` | The saved value. `default` (or `null`) when there is no file; when the file is broken, `default` and a warning. |
| `Save.exists(path) -> bool` | Is there a file or folder? |
| `Save.remove(path) -> bool` | Deletes a `user://` file (or empty folder); `false` if there was none. |
| `Save.list(folder) -> Array` | Names in a folder, sorted; folders end with `/`. Empty if the folder is not there. |

`Save.read` also reads `res://` files: tables made by hand that ship with the
game (levels, item lists).

## What can be saved

Numbers, text, `true`/`false`, `null`, arrays, dictionaries, `Vec2`, `Vec3`
and `Color`, nested as deep as you like. Nodes and signals cannot be saved:
save what you need of them (a name, a position).

Values come back with their types: an `int` stays an `int`, a `float` stays
a `float` (even `100.0`), a `Vec3` stays a `Vec3`.

## The file

Saves are text (RON, like scene files), so you can open and fix them in a
text editor:

```text
{
    "version": 1,
    "level": 3,
    "coins": 120,
    "health": Float(100),
    "position": Vec3(4.5, 0, -2),
    "inventory": ["key", "rope"],
}
```

- A whole number is an `int`; a `float` that happens to be whole is written
  `Float(100)` so it reads back as a float.
- `Vec2(x, y)`, `Vec3(x, y, z)`, `Color(r, g, b, a)`; `()` is `null`.
- A dictionary whose keys are not all text is written `Dict([(key, value), ...])`.

A save is written to a temporary file first and then put in place of the old
one, so a crash or power cut while saving never leaves a half-written save.

## Good habits

- **Keep a version number** in the save, and read old ones carefully:

  ```
  var data = Save.read("user://save.ron", {})
  if data.get("version", 0) < 2:
      data["coins"] = 0          # added in version 2
  ```

- **Settings in their own file** (`user://settings.ron`), loaded at start,
  so a broken save never loses the player's volume and keys.
- **Slots** as files in a folder: `user://slots/1.ron`, `user://slots/2.ron`;
  `Save.list("user://slots")` lists them.
- **Don't save every frame.** Save at checkpoints, on pause or on quit.
  Saving is quick, but it is a disk write.
