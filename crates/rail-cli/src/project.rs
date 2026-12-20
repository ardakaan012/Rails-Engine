//! `rail new`, `rail build`, `rail export`, plus a dependency-free ZIP writer.

use std::path::{Path, PathBuf};
use std::process::Command;

const MAIN_RS: &str = r#"//! {NAME}: a Rail project. The scene, scripts and meshes live in files next
//! to this program and hot-reload while it runs; Rust plugins go here.
#![forbid(unsafe_code)]

use rail_runtime::{run_project, NodeScript, ScriptCtx};

/// A Rust plugin, attached in scenes with `data: Script(plugin: "Bob")`.
struct Bob {
    t: f32,
}

impl NodeScript for Bob {
    fn process(&mut self, ctx: &mut ScriptCtx, dt: f32) -> Result<(), String> {
        self.t += dt;
        let mut tr = ctx.tree.local(ctx.node).ok_or("node removed")?;
        tr.pos.y = 1.0 + (self.t * 2.0).sin() * 0.5;
        ctx.tree.set_local(ctx.node, tr);
        Ok(())
    }
}

fn main() {
    run_project("project.rail", |host| {
        host.register("Bob", || Box::new(Bob { t: 0.0 }));
    });
}
"#;

const PROJECT_FILE_TEXT: &str = r#"Project(
    name: "{NAME}",
    main_scene: "scenes/main.rscn",
    // Window size; the internal render adapts to the PC (quality tier +
    // adaptive resolution). Override with --window 1280x720 etc.
    window: (1920, 1080),
    clear_color: 0x202830,
    fog: (40, 90),
)
"#;

const MAIN_SCENE: &str = r#"// Edit and save while the game runs: the scene hot-reloads.
Scene(
    name: "main",
    resources: {
        "ground": Grid(size: (30, 30), div: (15, 15), color: (0.35, 0.4, 0.32)),
        "cube": Cuboid(half: (0.5, 0.5, 0.5), color: (0.85, 0.45, 0.25)),
        "ball": Sphere(radius: 0.6, rings: 8, segments: 12, color: (0.3, 0.55, 0.9)),
    },
    nodes: [
        (name: "World", kind: Node3D),
        (name: "Camera", kind: Camera(fov: 1.0, near: 0.1, far: 120, current: true), pos: (0, 6, 12), rot: (-0.2588, 0, 0, 0.9659)),
        (name: "Ground", kind: MeshInstance(mesh: "ground", shading: Flat)),
        (name: "Spinner", kind: MeshInstance(mesh: "cube", shading: Flat), pos: (-2, 0.5, 0), data: Script(file: "scripts/spin.rail")),
        (name: "Bobber", kind: MeshInstance(mesh: "ball", shading: Vertex), pos: (2, 1, 0), data: Script(plugin: "Bob")),
    ],
)
"#;

const SPIN_SCRIPT: &str = r#"// Rail Script: runs on the node it is attached to. Hot-reloads on save.
let mut speed: f32 = 1.5;

fn ready() {
    println!("spinner ready, speed = {speed}");
}

fn process(dt: f32) {
    set_rot_y(rot_y() + speed * dt);
}
"#;

fn cargo_toml(name: &str, engine: &Path) -> String {
    let e = engine.to_string_lossy().replace('\\', "/");
    format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
edition = "2021"

[dependencies]
rail-runtime = {{ path = "{e}/crates/rail-runtime" }}

[features]
default = ["window"]
window = ["rail-runtime/window"]

[lints.rust]
unsafe_code = "forbid"

[profile.release]
lto = "thin"
codegen-units = 1
panic = "abort"

# Standalone project (not part of the engine workspace).
[workspace]
"#
    )
}

fn arg<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(|s| s.as_str())
}

/// Folder holding the engine (has crates/rail-runtime): `--engine`, else the
/// nearest parent of the current directory or of the `rail` executable.
fn engine_root(args: &[String]) -> Result<PathBuf, String> {
    if let Some(e) = arg(args, "--engine") {
        let p = PathBuf::from(e);
        return if p.join("crates/rail-runtime").is_dir() { std::fs::canonicalize(&p).map_err(|e| e.to_string()) } else { Err(format!("{e} is not a Rail engine folder")) };
    }
    let starts = [std::env::current_dir().ok(), std::env::current_exe().ok()];
    for mut d in starts.into_iter().flatten() {
        loop {
            if d.join("crates/rail-runtime").is_dir() {
                return Ok(d);
            }
            if !d.pop() {
                break;
            }
        }
    }
    Err("cannot find the engine; pass --engine PATH".into())
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn new_project(args: &[String]) -> Result<(), String> {
    let dir = args.first().filter(|a| !a.starts_with("--")).ok_or("usage: rail new <dir> [--engine PATH]")?;
    let dir = PathBuf::from(dir);
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
    if !valid_name(&name) {
        return Err(format!("'{name}' is not a valid project name (letters, digits, - and _)"));
    }
    if dir.exists() && std::fs::read_dir(&dir).map(|mut r| r.next().is_some()).unwrap_or(true) {
        return Err(format!("{} already exists and is not empty", dir.display()));
    }
    let engine = engine_root(args)?;
    let files: [(&str, String); 5] = [
        ("Cargo.toml", cargo_toml(&name, &engine)),
        ("project.rail", PROJECT_FILE_TEXT.replace("{NAME}", &name)),
        ("src/main.rs", MAIN_RS.replace("{NAME}", &name)),
        ("scenes/main.rscn", MAIN_SCENE.to_string()),
        ("scripts/spin.rail", SPIN_SCRIPT.to_string()),
    ];
    for (rel, text) in &files {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().expect("has parent")).map_err(|e| e.to_string())?;
        std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    std::fs::write(dir.join(".gitignore"), "target/\ndist/\n").map_err(|e| e.to_string())?;
    println!("created {} ({} files)\n\n  cd {}\n  cargo run --release      # or: rail build / rail export", dir.display(), files.len() + 1, dir.display());
    Ok(())
}

fn project_root() -> Result<PathBuf, String> {
    let mut d = std::env::current_dir().map_err(|e| e.to_string())?;
    loop {
        if d.join("project.rail").is_file() && d.join("Cargo.toml").is_file() {
            return Ok(d);
        }
        if !d.pop() {
            return Err("not inside a Rail project (no project.rail + Cargo.toml found)".into());
        }
    }
}

fn package_name(root: &Path) -> Result<String, String> {
    let t = std::fs::read_to_string(root.join("Cargo.toml")).map_err(|e| e.to_string())?;
    t.lines()
        .find_map(|l| l.trim().strip_prefix("name").map(|r| r.trim_start().trim_start_matches('=').trim().trim_matches('"').to_string()))
        .ok_or_else(|| "Cargo.toml has no package name".into())
}

fn run_cargo(root: &Path, args: &[&str]) -> Result<(), String> {
    println!("$ cargo {}", args.join(" "));
    let st = Command::new("cargo").args(args).current_dir(root).status().map_err(|e| format!("cannot start cargo: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("cargo {} failed", args.join(" ")))
    }
}

pub fn build(_args: &[String]) -> Result<(), String> {
    let root = project_root()?;
    run_cargo(&root, &["build", "--release"])
}

/// `(triple or None for host, label, exe suffix)`
fn target_of(t: Option<&str>) -> (Option<String>, String, &'static str) {
    let host_windows = cfg!(windows);
    match t {
        None => (None, if host_windows { "windows" } else if cfg!(target_os = "macos") { "macos" } else { "linux" }.into(), if host_windows { ".exe" } else { "" }),
        Some("linux") if !host_windows && cfg!(target_os = "linux") => (None, "linux".into(), ""),
        Some("windows") if host_windows => (None, "windows".into(), ".exe"),
        Some("linux") => (Some("x86_64-unknown-linux-gnu".into()), "linux".into(), ""),
        Some("windows") => (Some("x86_64-pc-windows-gnu".into()), "windows".into(), ".exe"),
        Some(triple) => (Some(triple.to_string()), triple.to_string(), if triple.contains("windows") { ".exe" } else { "" }),
    }
}

/// Files shipped next to the executable: everything except sources and
/// build output.
fn asset_files(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let rel = p.strip_prefix(root).unwrap_or(&p);
        let first = rel.components().next().map(|c| c.as_os_str().to_string_lossy().into_owned()).unwrap_or_default();
        if ["target", "src", "dist", ".git"].contains(&first.as_str()) || first.starts_with("Cargo.") || first == ".gitignore" {
            continue;
        }
        if p.is_dir() {
            asset_files(root, &p, out);
        } else {
            out.push(p);
        }
    }
}

pub fn export(args: &[String]) -> Result<(), String> {
    let root = project_root()?;
    let name = package_name(&root)?;
    let (triple, label, suffix) = target_of(arg(args, "--target"));
    let mut cargo_args = vec!["build", "--release"];
    if let Some(t) = &triple {
        cargo_args.extend(["--target", t.as_str()]);
    }
    if let Err(e) = run_cargo(&root, &cargo_args) {
        if let Some(t) = &triple {
            eprintln!("hint: cross-compiling needs `rustup target add {t}` and a linker for it (for windows-gnu: mingw-w64).");
        }
        return Err(e);
    }
    let bin_dir = match &triple {
        Some(t) => root.join("target").join(t).join("release"),
        None => root.join("target/release"),
    };
    let exe = bin_dir.join(format!("{name}{suffix}"));
    if !exe.is_file() {
        return Err(format!("built binary not found at {}", exe.display()));
    }
    let out_root = arg(args, "--out").map(PathBuf::from).unwrap_or_else(|| root.join("dist"));
    let folder = format!("{name}-{label}");
    let dist = out_root.join(&folder);
    let _ = std::fs::remove_dir_all(&dist);
    std::fs::create_dir_all(&dist).map_err(|e| e.to_string())?;
    let mut files: Vec<(String, PathBuf)> = vec![(format!("{name}{suffix}"), exe)];
    let mut assets = Vec::new();
    asset_files(&root, &root, &mut assets);
    for a in assets {
        let rel = a.strip_prefix(&root).unwrap_or(&a).to_string_lossy().replace('\\', "/");
        files.push((rel, a));
    }
    let mut zip = rail_assets::zip::ZipWriter::default();
    for (rel, src) in &files {
        let dst = dist.join(rel);
        std::fs::create_dir_all(dst.parent().expect("has parent")).map_err(|e| e.to_string())?;
        std::fs::copy(src, &dst).map_err(|e| format!("{}: {e}", src.display()))?;
        let data = std::fs::read(src).map_err(|e| e.to_string())?;
        zip.add(&format!("{folder}/{rel}"), &data, rel.ends_with(&format!("{name}{suffix}")) && suffix.is_empty());
    }
    let zip_path = out_root.join(format!("{folder}.zip"));
    std::fs::write(&zip_path, zip.finish()).map_err(|e| e.to_string())?;
    println!("exported {} files to {}\n         and {}", files.len(), dist.display(), zip_path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_targets() {
        assert!(valid_name("my-game_2"));
        assert!(!valid_name("2game") && !valid_name("a b") && !valid_name(""));
        let (t, label, _) = target_of(Some("windows"));
        assert_eq!(label, "windows");
        assert_eq!(t.is_some(), !cfg!(windows));
        assert_eq!(target_of(Some("aarch64-linux-android")).0.as_deref(), Some("aarch64-linux-android"));
    }
}
