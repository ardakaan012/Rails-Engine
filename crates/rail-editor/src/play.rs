//! Running the game from the editor: Play starts `rail-run` (built next to
//! the editor) in its own window; Pause and Stop talk to it through its
//! standard input, and everything it prints shows up in Output. The script
//! debugger reaches it over a local connection (`--debug`).
//!
//! A project with Rust code (`native/`) is built first (`cargo build`, its
//! output in Output) and its own program runs instead of `rail-run`.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};

pub struct GameProcess {
    /// The game, or `cargo` while the project's Rust code builds.
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<String>,
    tx: Sender<String>,
    /// While building: the game to start when the build is done.
    pending: Option<Pending>,
}

struct Pending {
    exe: PathBuf,
    scene: PathBuf,
    base: PathBuf,
    stats: bool,
    collisions: bool,
    debug: Option<String>,
}

/// Lines a child prints (standard output and error) into `tx`, each
/// after `prefix`.
fn forward(child: &mut Child, tx: &Sender<String>, prefix: &'static str) {
    for out in [child.stdout.take().map(|o| Box::new(o) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|e| Box::new(e) as Box<dyn std::io::Read + Send>)].into_iter().flatten() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let line = if prefix.is_empty() { line } else { format!("{prefix}{line}") };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    }
}

fn no_console(cmd: &mut Command) {
    #[cfg(windows)]
    {
        // No extra console window.
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Start the game program `exe` on `scene`.
fn spawn_game(exe: &Path, scene: &Path, base: &Path, stats: bool, collisions: bool, debug: Option<&str>, tx: &Sender<String>) -> Result<(Child, Option<ChildStdin>), String> {
    let mut cmd = Command::new(exe);
    // The project's window size (Project Settings), else 1280×720.
    let (w, h) = rail_runtime::Project::load(&base.join("project.rail").to_string_lossy()).ok().and_then(|p| p.window).unwrap_or((1280, 720));
    cmd.arg("--editor").arg("--scene").arg(scene).arg("--base").arg(base).arg("--window").arg(format!("{w}x{h}"));
    if stats {
        cmd.arg("--stats");
    }
    if collisions {
        cmd.arg("--collisions");
    }
    if let Some(addr) = debug {
        // The script debugger: breakpoints and stepping from the editor.
        cmd.arg("--debug").arg(addr);
    }
    cmd.current_dir(base).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    no_console(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("could not start {}: {e}", exe.display()))?;
    forward(&mut child, tx, "");
    let stdin = child.stdin.take();
    Ok((child, stdin))
}

/// Start `cargo build` for the project's Rust code (`native/`).
pub fn spawn_cargo(base: &Path, release: bool, tx: &Sender<String>) -> Result<Child, String> {
    let mut cmd = Command::new("cargo");
    cmd.args(rail_editor_model::native::build_args(base, release)).current_dir(base).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    no_console(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "the project has Rust code (native/) but Rust (cargo) was not found: install it from https://rustup.rs and start the editor again".to_string()
        } else {
            format!("could not start cargo: {e}")
        }
    })?;
    forward(&mut child, tx, "cargo: ");
    Ok(child)
}

/// `rail-run` next to the editor's own executable.
pub fn runner_path() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let p = dir.join(format!("rail-run{}", std::env::consts::EXE_SUFFIX));
    p.exists().then_some(p)
}

impl GameProcess {
    /// `stats`: the stats line; `collisions`: collision shape wireframes;
    /// `debug`: the editor's script debugger address.
    pub fn start(scene: &Path, base: &Path, stats: bool, collisions: bool, debug: Option<String>) -> Result<GameProcess, String> {
        let (tx, rx) = channel();
        if rail_editor_model::native::has_native(base) {
            let exe = rail_editor_model::native::native_exe(base, false, std::env::consts::EXE_SUFFIX).ok_or("native/Cargo.toml has no [package] name")?;
            let _ = tx.send("Building the project's Rust code (native/) with cargo…".to_string());
            let child = spawn_cargo(base, false, &tx)?;
            let pending = Pending { exe, scene: scene.to_path_buf(), base: base.to_path_buf(), stats, collisions, debug };
            return Ok(GameProcess { child, stdin: None, rx, tx, pending: Some(pending) });
        }
        let exe = runner_path().ok_or("the game runner (rail-run) was not found next to the editor. Build it with: cargo build -p rail-run")?;
        let (child, stdin) = spawn_game(&exe, scene, base, stats, collisions, debug.as_deref(), &tx)?;
        Ok(GameProcess { child, stdin, rx, tx, pending: None })
    }

    /// Lines the game printed since the last call.
    pub fn take_lines(&self) -> Vec<String> {
        self.rx.try_iter().collect()
    }

    /// Still running (or still building)? When the build ends well, the
    /// game starts here.
    pub fn running(&mut self) -> bool {
        match self.child.try_wait() {
            Ok(None) => true,
            Ok(Some(status)) => {
                let Some(p) = self.pending.take() else { return false };
                if !status.success() {
                    let _ = self.tx.send("ERROR: the project's Rust code (native/) did not build; see the lines above.".to_string());
                    return false;
                }
                match spawn_game(&p.exe, &p.scene, &p.base, p.stats, p.collisions, p.debug.as_deref(), &self.tx) {
                    Ok((child, stdin)) => {
                        self.child = child;
                        self.stdin = stdin;
                        true
                    }
                    Err(e) => {
                        let _ = self.tx.send(format!("ERROR: {e}"));
                        false
                    }
                }
            }
            Err(_) => false,
        }
    }

    fn send(&mut self, cmd: &str) {
        if let Some(s) = &mut self.stdin {
            let _ = writeln!(s, "{cmd}");
            let _ = s.flush();
        }
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.send(if paused { "pause" } else { "resume" });
    }

    pub fn stop(&mut self) {
        self.send("stop");
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for GameProcess {
    fn drop(&mut self) {
        // Never start the game now (a build that just ended).
        self.pending = None;
        if matches!(self.child.try_wait(), Ok(None)) {
            self.stop();
        }
    }
}
