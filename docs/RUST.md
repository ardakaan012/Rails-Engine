# Rust code in a project

Most of a game is written in Rail Script. When something needs Rust (heavy
math, a big simulation, a library from crates.io), a project can have its
own Rust code next to its scenes and scripts. Both work together in one
game.

## Setting it up

Project > **Add Rust Code (native/)** makes a small Cargo project in the
project folder:

```
native/
├── Cargo.toml     (uses the engine from its folder on this computer)
└── src/main.rs    (an example plugin, "Spin")
```

`src/main.rs` is the game runner with the project's plugins:

```rust
fn main() {
    rail_run::run(|host| {
        host.register("Spin", || Box::new(Spin::default()));
    });
}
```

It needs Rust on the computer (https://rustup.rs). Edit the code in any
editor (VS Code with rust-analyzer works well).

## Plugins

A plugin is a `NodeScript`: like a Rail Script, it runs on one node. Give a
node a plugin in the Inspector: Script > **Rust plugin** lists every name
the code registers (`host.register("Name", ...)`). In the scene file it is
`data: Script(plugin: "Spin")`.

```rust
use rail_math::{Quat, Vec3};
use rail_runtime::{NodeScript, ScriptCtx};

#[derive(Default)]
struct Spin {
    speed: f32,
}

impl NodeScript for Spin {
    fn ready(&mut self, ctx: &mut ScriptCtx) -> Result<(), String> {
        self.speed = 1.5;
        ctx.log.push("Spin is ready".into()); // shows in Output
        Ok(())
    }

    fn process(&mut self, ctx: &mut ScriptCtx, dt: f32) -> Result<(), String> {
        let mut t = ctx.tree.local(ctx.node).ok_or("the node is gone")?;
        t.rot = (Quat::from_axis_angle(Vec3::Y, self.speed * dt) * t.rot).normalize();
        ctx.tree.set_local(ctx.node, t);
        Ok(())
    }
}
```

The methods, all optional:

| Method | Called |
|---|---|
| `ready(ctx)` | once, when the node enters the game |
| `process(ctx, dt)` | every frame |
| `physics(ctx, dt)` | every frame, after `process` |
| `input_event(ctx, action, pressed)` | an input action was pressed or released |
| `signal(ctx, from, name)` | a signal it listens to was emitted |
| `call_method(ctx, method, args)` | a Rail Script signal connection calls it by name; return `Ok(true)` if it has that method |
| `exit(ctx)` | the node leaves the game |

`ScriptCtx` gives the scene tree (`ctx.tree`: nodes, transforms,
`get_node`), the node (`ctx.node`), the time, the input actions
(`ctx.input`: the input map and which actions are held) and the Output
(`ctx.log`). An `Err("...")` stops the plugin and shows the message in
Output, like a script error.

To emit a signal that Rail Script scripts `connect` to, with arguments:

```rust
use rail_script::v2::Val;
ctx.bus.signals.push((ctx.node, "hit".into(), vec![Val::Float(10.0)]));
```

A Rail Script can connect such a signal to a plugin's method by name; the
plugin answers it in `call_method`.

Saving and loading work like `Save.*` in Rail Script (same folders, same
file format; see [SAVING.md](SAVING.md)):

```rust
let st = &ctx.bus.storage;
let best = st.read_val("user://best.ron")?.and_then(|v| v.as_f64()).unwrap_or(0.0);
st.write_val("user://best.ron", &Val::Float(best.max(12.5)))?;
st.write_text("user://log.txt", "any text")?;
```

## Play and Export

- **Play**: with `native/` in the project, the editor first runs
  `cargo build` (its output, and the errors with line numbers, appear in
  Output), then plays the game in its own window with that program. The
  Game tab cannot run Rust code (it runs inside the editor), so such a
  project always plays in a window. Building again after a small change
  takes a few seconds.
- **Export**: the Rust code is built with `cargo build --release` and that
  program is the exported game (single file or folder, as usual). The
  `native/` folder itself is not packed into the game. Rust code is
  exported for the system the editor runs on (a Windows game on Windows);
  for another system build there, or set the preset's Runner to a program
  built there.
- Without `native/` nothing changes: the game runs on `rail-run`.

## Moving the project

`native/Cargo.toml` names the engine's folder on this computer:

```toml
rail-run = { path = "C:/Users/you/Desktop/rail-engine/rail/crates/rail-run" }
```

On another computer, change these paths to where the engine is there.
The engine's crates keep their own rules (no `unsafe`, no extra
dependencies in the runtime), but your `native/` code may use any crate
from crates.io.
