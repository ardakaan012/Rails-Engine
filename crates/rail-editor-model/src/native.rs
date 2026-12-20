//! A project's own Rust code: an optional `native/` folder that is a small
//! Cargo project. Its program is the game runner with the project's Rust
//! plugins (`NodeScript`s) registered:
//!
//! ```text
//! fn main() {
//!     rail_run::run(|host| host.register("Spin", || Box::new(Spin::default())));
//! }
//! ```
//!
//! A node uses one with `Script(plugin: "Spin")`. With `native/` in the
//! project, Play builds it with `cargo` and runs it in a window, and Export
//! ships it instead of `rail-run`. It needs Rust (cargo) on the computer.
//!
//! `native/Cargo.toml` names the engine's folder (where `crates/rail-run`
//! is) with a full path: moving the project to another computer means
//! fixing those paths.

use std::path::{Path, PathBuf};

/// The folder of a project's Rust code.
pub const NATIVE_DIR: &str = "native";

/// The project has Rust code (`native/Cargo.toml`).
pub fn has_native(project: &Path) -> bool {
    project.join(NATIVE_DIR).join("Cargo.toml").is_file()
}

/// The engine's folder (the one with `crates/rail-run/Cargo.toml`): `start`
/// or one of the folders above it (the editor's program is in
/// `<engine>/target/debug` or `release`).
pub fn find_engine_root(start: &Path) -> Option<PathBuf> {
    start.ancestors().find(|d| d.join("crates").join("rail-run").join("Cargo.toml").is_file()).map(Path::to_path_buf)
}

/// Package and program name of a project's Rust code: from the project's
/// name, letters, digits and `-` only (`My Game!` → `my-game`).
pub fn crate_name(project_name: &str) -> String {
    let mut s = String::new();
    for c in project_name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase());
        } else if !s.ends_with('-') && !s.is_empty() {
            s.push('-');
        }
    }
    let s = s.trim_end_matches('-').to_string();
    match s.chars().next() {
        None => "game".into(),
        Some(c) if c.is_ascii_digit() => format!("game-{s}"),
        Some(_) => s,
    }
}

/// The package name in `native/Cargo.toml` (None: no Rust code, or no name).
pub fn package_name(project: &Path) -> Option<String> {
    let text = std::fs::read_to_string(project.join(NATIVE_DIR).join("Cargo.toml")).ok()?;
    let mut in_package = false;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_package = l == "[package]";
        } else if in_package {
            if let Some(v) = l.strip_prefix("name").map(str::trim_start).and_then(|r| r.strip_prefix('=')) {
                return Some(v.trim().trim_matches('"').to_string());
            }
        }
    }
    None
}

/// The program `cargo build` makes (`native/target/<debug|release>/<name>`).
pub fn native_exe(project: &Path, release: bool, exe_suffix: &str) -> Option<PathBuf> {
    let name = package_name(project)?;
    Some(project.join(NATIVE_DIR).join("target").join(if release { "release" } else { "debug" }).join(format!("{name}{exe_suffix}")))
}

/// Arguments for `cargo` that build the project's Rust code.
pub fn build_args(project: &Path, release: bool) -> Vec<String> {
    let mut a = vec!["build".to_string(), "--manifest-path".to_string(), project.join(NATIVE_DIR).join("Cargo.toml").to_string_lossy().into_owned()];
    if release {
        a.push("--release".into());
    }
    a
}

/// Names the Rust code registers (`register("Spin", ...)` in its `.rs`
/// files), for the Inspector's plugin list. Sorted, no repeats.
pub fn plugin_names(project: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![project.join(NATIVE_DIR).join("src")];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                let Ok(text) = std::fs::read_to_string(&p) else { continue };
                let mut rest = text.as_str();
                while let Some(i) = rest.find("register(") {
                    rest = &rest[i + "register(".len()..];
                    let r = rest.trim_start();
                    if let Some(r) = r.strip_prefix('"') {
                        if let Some(end) = r.find('"') {
                            let name = &r[..end];
                            if !name.is_empty() && !out.iter().any(|n| n == name) {
                                out.push(name.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    out.sort();
    out
}

/// A path for TOML: forward slashes, quotes escaped.
fn toml_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/").replace('"', "\\\"")
}

/// The files of a new `native/` folder (relative path, text).
pub fn template(engine: &Path, project_name: &str) -> Vec<(String, String)> {
    let name = crate_name(project_name);
    let crates = engine.join("crates");
    let dep = |c: &str| format!("{c} = {{ path = \"{}\" }}", toml_path(&crates.join(c)));
    let cargo = format!(
        r#"# This project's Rust code: the game runner with its own plugins.
# The editor builds it (cargo) when you press Play or Export.
# The paths below are the engine's folder on this computer: fix them if
# the project moves to another computer.
[package]
name = "{name}"
version = "0.1.0"
edition = "2021"
publish = false

[dependencies]
{}
{}
{}
{}

# Not part of any other Cargo workspace (the project may sit inside one).
[workspace]

# The engine draws in software: keep it fast in debug builds too.
[profile.dev]
opt-level = 1
[profile.dev.package."*"]
opt-level = 2
"#,
        dep("rail-run"),
        dep("rail-runtime"),
        dep("rail-script"),
        dep("rail-math"),
    );
    let main = r#"//! This project's Rust code. Each plugin is a `NodeScript`: a node with
//! `Script(plugin: "Name")` (Inspector > Script > Rust plugin) runs it.
//! Rail Script and Rust plugins work side by side in one game.
#![forbid(unsafe_code)]

use rail_math::{Quat, Vec3};
use rail_runtime::{NodeScript, ScriptCtx};

/// Turns its node around the up axis.
struct Spin {
    /// Radians per second.
    speed: f32,
}

impl Default for Spin {
    fn default() -> Self {
        Spin { speed: 1.5 }
    }
}

impl NodeScript for Spin {
    fn ready(&mut self, ctx: &mut ScriptCtx) -> Result<(), String> {
        let name = ctx.tree.get(ctx.node).map(|n| n.name.as_str().to_string()).unwrap_or_default();
        ctx.log.push(format!("Spin is on {name}"));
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
"#;
    vec![("Cargo.toml".into(), cargo), ("src/main.rs".into(), main.into()), (".gitignore".into(), "target/\n".into())]
}

/// Make `native/` in `project` (refuses if it is there). Returns the files
/// written (project-relative).
pub fn create(project: &Path, engine: &Path, project_name: &str) -> Result<Vec<String>, String> {
    let dir = project.join(NATIVE_DIR);
    if dir.exists() {
        return Err(format!("{NATIVE_DIR}/ is already there"));
    }
    if !engine.join("crates").join("rail-run").join("Cargo.toml").is_file() {
        return Err(format!("{} is not the engine's folder (no crates/rail-run)", engine.display()));
    }
    let mut written = Vec::new();
    for (rel, text) in template(engine, project_name) {
        let p = dir.join(&rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))?;
        written.push(format!("{NATIVE_DIR}/{rel}"));
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_paths_and_the_template() {
        assert_eq!(crate_name("My Game!"), "my-game");
        assert_eq!(crate_name("  Ödev  3 "), "dev-3");
        assert_eq!(crate_name("3D Racer"), "game-3d-racer");
        assert_eq!(crate_name("***"), "game");

        let dir = std::env::temp_dir().join(format!("rail-native-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let engine = dir.join("engine");
        let project = dir.join("proj");
        std::fs::create_dir_all(engine.join("crates/rail-run")).unwrap();
        std::fs::write(engine.join("crates/rail-run/Cargo.toml"), "[package]").unwrap();
        std::fs::create_dir_all(engine.join("target/debug")).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        assert_eq!(find_engine_root(&engine.join("target/debug")).as_deref(), Some(engine.as_path()));
        assert_eq!(find_engine_root(&project), None);

        assert!(!has_native(&project));
        assert!(create(&project, &project, "x").unwrap_err().contains("engine"));
        let files = create(&project, &engine, "My Game").unwrap();
        assert_eq!(files, ["native/Cargo.toml", "native/src/main.rs", "native/.gitignore"]);
        assert!(has_native(&project));
        assert!(create(&project, &engine, "My Game").is_err(), "not twice");
        assert_eq!(package_name(&project).as_deref(), Some("my-game"));
        let toml = std::fs::read_to_string(project.join("native/Cargo.toml")).unwrap();
        assert!(toml.contains(&format!("rail-run = {{ path = \"{}/crates/rail-run\" }}", engine.to_string_lossy().replace('\\', "/"))), "{toml}");
        assert!(toml.contains("[workspace]"));
        assert_eq!(native_exe(&project, true, ".exe").unwrap(), project.join("native/target/release/my-game.exe"));
        assert_eq!(build_args(&project, true).last().map(String::as_str), Some("--release"));
        assert_eq!(build_args(&project, false)[0..2], ["build", "--manifest-path"]);

        // Plugin names from the code (more files, repeats, spaces).
        assert_eq!(plugin_names(&project), ["Spin"]);
        std::fs::create_dir_all(project.join("native/src/doors")).unwrap();
        std::fs::write(project.join("native/src/doors/mod.rs"), "h.register( \"Swing\", f); h.register(\"Spin\", g); register(name, f)").unwrap();
        assert_eq!(plugin_names(&project), ["Spin", "Swing"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
