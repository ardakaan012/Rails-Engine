//! rail-run: runs a scene in a game window (`run`). The `rail-run`
//! program is `run` with no Rust plugins; a project's `native/` crate is
//! `run` with its own.
//!
//! ```text
//! rail-run --scene path/to/main.rscn [--base project/folder] [--window 1280x720]
//! rail-run --project path/to/project.rail [--scene-file other.rscn]
//! rail-run ... --renderer auto|software|gpu   (default: the project's setting)
//! rail-run ... --stats --collisions   (stats line; collision shape wireframes)
//! rail-run ... --debug 127.0.0.1:6007  (script debugger: connect to the editor)
//! ```
//!
//! With `--debug` (or `RAIL_DEBUG=HOST:PORT`), also for an exported game,
//! breakpoints and stepping come from the editor's Debugger tab.
//!
//! An exported game is this program with the project's files packed at its
//! end (Export Project → Single file): it unpacks them once into a cache
//! folder and runs that project.
//!
//! The editor starts this program when you press Play. It reads simple
//! commands on standard input (`pause`, `resume`, `stop`) and writes script
//! output and errors to standard output, which the editor shows in Output.
#![forbid(unsafe_code)]

use rail_app::{AppConfig, Engine, Scene};
use rail_input::{ActionState, InputMap, RawInput};
use rail_runtime::{GameHost, OutputTap, Project, RendererChoice, StatsTicker};
use rail_ui::Canvas;
use std::io::BufRead;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// The game (`GameHost`, shared with the editor's Game tab) plus the
/// controls and output the editor needs from a separate window.
struct Game {
    host: GameHost,
    paused: Arc<AtomicBool>,
    /// Set by the editor's Stop: scripts get exit(), then the game closes.
    stop: Arc<AtomicBool>,
    tap: OutputTap,
    ticker: StatsTicker,
    lines: Vec<String>,
    /// The editor's script debugger, when started with `--debug`.
    link: Option<rail_runtime::debug_link::GameLink>,
    /// Sound out of the speakers (None: no device, or built without the
    /// `audio` feature: the game runs silently).
    #[cfg(feature = "audio")]
    _audio: Option<rail_audio_device::AudioOutput>,
}

impl Game {
    /// Forward new script prints and errors to stdout for the editor.
    fn forward_output(&mut self) {
        self.tap.take(&self.host.runner, &mut self.lines);
        for line in self.lines.drain(..) {
            println!("{line}");
        }
    }
}

impl Scene for Game {
    fn name(&self) -> &'static str {
        "game"
    }
    fn configure_input(&mut self, map: &mut InputMap) {
        // Escape is free for the game; the editor's Stop closes the window.
        self.host.configure_input(map);
    }
    fn raw_input(&mut self, raw: &RawInput) {
        self.host.raw_input(raw);
    }
    // The scripts' mouse capture (Input.set_mouse_mode) and window requests
    // (Display.set_fullscreen, set_window_size, Game.quit, VSync) reach
    // the window.
    fn wants_cursor_grab(&self) -> bool {
        self.host.wants_cursor_grab()
    }
    fn app_requests(&mut self, out: &mut Vec<rail_app::AppRequest>) {
        self.host.app_requests(out);
    }
    fn update(&mut self, dt: f32, input: &mut ActionState) {
        if self.stop.load(Ordering::Relaxed) {
            let r = &mut self.host.runner;
            r.scripts.shutdown(&mut r.tree);
            r.last_error = r.scripts.errors.pop().or(r.last_error.take());
            self.forward_output();
            std::process::exit(0);
        }
        self.host.runner.paused = self.paused.load(Ordering::Relaxed);
        if let Some(l) = &mut self.link {
            l.pump();
        }
        self.host.update(dt, input);
        if let Some(l) = &mut self.link {
            l.pump();
            if !l.connected() {
                println!("The debugger (editor) went away; the game runs on.");
                self.link = None;
            }
        }
        self.forward_output();
        if let Some(line) = self.ticker.tick(dt, &self.host.runner) {
            println!("{line}");
        }
    }
    fn render(&mut self, eng: &mut Engine) {
        self.host.render(eng);
    }
    fn render_2d(&mut self, eng: &mut Engine) {
        self.host.render_2d(eng);
    }
    fn render_ui(&mut self, eng: &mut Engine) {
        self.host.render_ui(eng);
    }
    fn hud(&mut self, c: &mut Canvas) {
        self.host.hud(c);
    }
    fn report(&self) -> Option<String> {
        self.host.report()
    }
}

/// The GPU renderer this build has (None: built without the `gpu` feature).
#[cfg(feature = "gpu")]
const GPU: Option<rail_runtime::GpuStarter> = Some(rail_render_wgpu::start);
#[cfg(not(feature = "gpu"))]
const GPU: Option<rail_runtime::GpuStarter> = None;

/// Folder for unpacked games: the user's cache folder, else the temp folder.
fn cache_root() -> std::path::PathBuf {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(std::path::PathBuf::from);
    let base = if cfg!(windows) { env("LOCALAPPDATA") } else { env("XDG_CACHE_HOME").or_else(|| env("HOME").map(|h| h.join(".cache"))) };
    base.unwrap_or_else(std::env::temp_dir).join("rail-games")
}

/// If this program carries a game (packed at its end), unpack it once and
/// return its project file.
fn unpack_self() -> Result<Option<std::path::PathBuf>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let bytes = std::fs::read(&exe).map_err(|e| format!("{}: {e}", exe.display()))?;
    let Some(pack) = rail_assets::pack::find_in_exe(&bytes) else { return Ok(None) };
    let stem = exe.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "game".into());
    let dir = cache_root().join(format!("{stem}-{}", rail_assets::pack::fingerprint(pack)));
    let project = dir.join("project.rail");
    if !project.is_file() {
        // Unpack next to the final folder, then move it in place, so a
        // half-written folder is never used.
        let tmp = dir.with_extension(format!("tmp{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        rail_assets::pack::extract(pack, &tmp)?;
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::rename(&tmp, &dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    Ok(Some(project))
}

/// Run the game: everything `rail-run` does (command line, packed games,
/// the editor's Pause/Stop, sound, GPU), with Rust plugins (`NodeScript`s
/// used as `Script(plugin: "Name")`) registered by `setup`. A project's
/// own Rust code (`native/`) is a program whose `main` calls this.
pub fn run(setup: impl Fn(&mut rail_runtime::ScriptHost) + 'static) {
    let mut cfg = AppConfig::parse(std::env::args().skip(1));
    let packed = unpack_self().unwrap_or_else(|e| {
        eprintln!("ERROR: could not unpack the game: {e}");
        std::process::exit(1)
    });
    let default_project = packed.map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| "project.rail".into());
    let window_given = std::env::args().any(|a| a == "--window");
    let (scene_path, base, project) = if let Some(scene) = cfg.arg("--scene") {
        let scene = std::path::PathBuf::from(scene);
        let base = match cfg.arg("--base") {
            Some(b) => std::path::PathBuf::from(b),
            None => scene.parent().map(|p| p.to_path_buf()).unwrap_or_default(),
        };
        (scene, base, None)
    } else {
        let project = Project::load(cfg.arg("--project").unwrap_or(&default_project)).unwrap_or_else(|e| {
            eprintln!("ERROR: {e}");
            std::process::exit(1)
        });
        let scene = project.dir.join(cfg.arg("--scene-file").unwrap_or(&project.main_scene));
        (scene, project.dir.clone(), Some(project))
    };
    let mut host = GameHost::load_with(&scene_path, &base, setup).unwrap_or_else(|e| {
        println!("ERROR: {e}");
        std::process::exit(1)
    });
    host.stats = cfg.flag("--stats");
    host.collisions = cfg.flag("--collisions");
    #[cfg(feature = "audio")]
    let audio = match rail_audio_device::AudioOutput::start(host.runner.audio.mixer.clone()) {
        Ok(a) => Some(a),
        Err(e) => {
            println!("WARNING: no sound: {e}");
            None
        }
    };
    let mut game = Game {
        host,
        paused: Arc::new(AtomicBool::new(false)),
        stop: Arc::new(AtomicBool::new(false)),
        tap: OutputTap::default(),
        ticker: StatsTicker::default(),
        lines: Vec::new(),
        link: None,
        #[cfg(feature = "audio")]
        _audio: audio,
    };
    let args: Vec<String> = std::env::args().collect();
    if let Some(addr) = rail_runtime::debug_link::GameLink::address(&args) {
        let name = project.as_ref().map(|p| p.name.clone()).unwrap_or_else(|| scene_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
        match rail_runtime::debug_link::GameLink::connect(&addr, &name) {
            Ok(l) => {
                println!("Script debugger: connected to the editor at {addr}.");
                game.link = Some(l);
            }
            Err(e) => println!("WARNING: could not reach the script debugger at {addr} ({e}); running without it."),
        }
    }
    // A game uses Esc itself (a pause menu); the window's close button or
    // Game.quit() end it, unless the project wants Esc to quit.
    cfg.esc_quits = project.as_ref().is_some_and(|p| p.esc_quits);
    if let Some(p) = &project {
        game.host.apply_project(p);
        cfg.title = p.name.clone();
        cfg.icon = p.icon_rgba();
        if let (Some(w), false) = (p.window, window_given) {
            cfg.window = w;
        }
    }
    if !window_given && project.is_none() {
        cfg.window = (1280, 720);
    }

    // Commands from the editor (only when it started us: a game started on
    // its own may have no usable standard input).
    let paused = game.paused.clone();
    let stop = game.stop.clone();
    let from_editor = cfg.flag("--editor");
    std::thread::spawn(move || {
        if !from_editor {
            return;
        }
        for line in std::io::stdin().lock().lines() {
            match line.as_deref().map(str::trim) {
                Ok("pause") => paused.store(true, Ordering::Relaxed),
                Ok("resume") => paused.store(false, Ordering::Relaxed),
                Ok("stop") => {
                    // The game loop calls exit() on the scripts, then closes.
                    stop.store(true, Ordering::Relaxed);
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    std::process::exit(0);
                }
                Err(_) => std::process::exit(0),
                _ => {}
            }
        }
        // The editor went away: close the game too.
        std::process::exit(0);
    });

    let renderer = match cfg.arg("--renderer") {
        Some(s) => RendererChoice::parse(s).unwrap_or_else(|| {
            println!("WARNING: unknown --renderer {s:?} (auto, software, gpu); using auto");
            RendererChoice::Auto
        }),
        None => project.as_ref().map_or(RendererChoice::Auto, |p| p.renderer),
    };

    // VSync (GPU drawing straight to the window): the project's, or --vsync.
    let vsync = match cfg.arg("--vsync") {
        Some("off") | Some("0") | Some("false") => false,
        Some("on") | Some("1") | Some("true") => true,
        Some(s) => {
            println!("WARNING: unknown --vsync {s:?} (on, off); using the project's");
            project.as_ref().is_none_or(|p| p.vsync)
        }
        None => project.as_ref().is_none_or(|p| p.vsync),
    };

    println!("Running {}", scene_path.display());
    let mut eng = cfg.engine();
    println!("{}", rail_runtime::pick_renderer(&mut eng, renderer, GPU));
    #[cfg(all(feature = "window", feature = "gpu"))]
    rail_app::launch_with(&cfg, &mut eng, &mut game, |_, _| {}, |eng, win| attach_gpu(eng, win, vsync));
    #[cfg(not(all(feature = "window", feature = "gpu")))]
    {
        let _ = vsync;
        rail_app::launch(&cfg, &mut eng, &mut game, |_, _| {});
    }
}

/// Let the GPU (if it draws the game) show frames straight in the window,
/// without reading each frame back. If it cannot, frames are shown the
/// slower way, as before.
#[cfg(all(feature = "window", feature = "gpu"))]
fn attach_gpu(eng: &mut Engine, win: &rail_app::DesktopWindow, vsync: bool) {
    let (Some(gpu), Some(window)) = (eng.gpu.as_deref_mut(), win.window()) else { return };
    match rail_render_wgpu::present_to_window(gpu, window, vsync) {
        Ok(()) => println!("The GPU draws straight to the window (VSync {}).", if vsync { "on" } else { "off" }),
        Err(e) => println!("WARNING: the GPU cannot draw straight to the window ({e}); showing its frames the slower way."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_game_passes_mouse_capture_and_fullscreen_to_the_window() {
        let dir = std::env::temp_dir().join(format!("rail-run-window-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rscn"), r#"Scene(name: "main", nodes: [(name: "root", kind: Node3D, data: Script(file: "main.rail"))])"#).unwrap();
        std::fs::write(dir.join("main.rail"), "func ready():\n    Display.set_fullscreen(true)\n    Input.set_mouse_mode(\"captured\")\n").unwrap();
        let host = GameHost::load_with(&dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut game = Game {
            host,
            paused: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            tap: OutputTap::default(),
            ticker: StatsTicker::default(),
            lines: Vec::new(),
            link: None,
            #[cfg(feature = "audio")]
            _audio: None,
        };
        game.update(1.0 / 60.0, &mut ActionState::default());
        let mut reqs = Vec::new();
        game.app_requests(&mut reqs);
        assert_eq!(reqs, vec![rail_app::AppRequest::Window(rail_app::WindowRequest::Fullscreen(true))]);
        assert!(game.wants_cursor_grab());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
