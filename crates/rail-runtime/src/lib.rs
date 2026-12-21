//! rail-runtime: runs a data-driven project.
//!
//! `SceneRunner` loads a `.rscn` file (meshes through `MeshLibrary`, scripts
//! through `ScriptHost`), runs the scripts, renders the tree through the
//! node's `Camera` (or a default orbit view), and hot-reloads the scene,
//! its scripts and its mesh files when they change on disk.
//!
//! `run_project("project.rail", |host| ...)` is the whole `main` of a project
//! made by `rail new`; the closure registers Rust plugins.
#![forbid(unsafe_code)]

use rail_app::{AppConfig, Engine, Scene};
use rail_assets::{parse_ron, FileWatcher};
use rail_input::{ActionState, InputMap};
use rail_math::{Mat4, Vec2, Vec3};
use rail_raster::{replay, FrameParams};
use rail_render::{DrawList, MeshStore};
use rail_scene::{current_camera, scene_sun, MeshLibrary, SUN_SCALE, NodeId, NodeKind, SceneDoc, SceneTree};
pub use rail_script::{NodeScript, ScriptCtx, ScriptHost, Value};
/// The script debugger across programs (game window or exported game ↔ editor).
pub use rail_script::v2::debug_link;
pub use rail_app::AppRequest;

pub mod animation;
pub mod debug_shapes;
pub mod audio;
pub mod game_host;
pub mod physics;
pub mod ragdoll;
pub use game_host::{read_input_map, GameHost, OutputTap, PlaySession, StatsTicker, DESIGN_2D};
use rail_ui::{Canvas, TextBuf};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Light used when the scene has no DirectionalLight3D (the renderer's own defaults).
const DEFAULT_LIGHT_DIR: Vec3 = Vec3::new(0.4, 0.8, 0.3);
const DEFAULT_LIGHT: f32 = 0.85;
const DEFAULT_AMBIENT: f32 = 0.25;

/// Which renderer draws the game's 3D (`renderer: "auto"` in `project.rail`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RendererChoice {
    /// The GPU if the computer has a usable one, else software.
    #[default]
    Auto,
    /// Always Rail's own software renderer (CPU).
    Software,
    /// The GPU; falls back to software (with a warning) if it can't start.
    Gpu,
}

impl RendererChoice {
    pub const ALL: [RendererChoice; 3] = [RendererChoice::Auto, RendererChoice::Software, RendererChoice::Gpu];

    pub fn parse(s: &str) -> Option<RendererChoice> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(RendererChoice::Auto),
            "software" | "cpu" => Some(RendererChoice::Software),
            "gpu" => Some(RendererChoice::Gpu),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            RendererChoice::Auto => "auto",
            RendererChoice::Software => "software",
            RendererChoice::Gpu => "gpu",
        }
    }
}

/// Starts a GPU renderer for up to `max_w × max_h` pixels: the backend and
/// the adapter's name. Programs built with a GPU backend pass one to
/// [`pick_renderer`] (e.g. `rail_render_wgpu::start`).
pub type GpuStarter = fn(usize, usize) -> Result<(Box<dyn rail_render::RenderBackend>, String), String>;

/// Put the GPU renderer in `eng` when `choice` allows it and `start_gpu`
/// works; otherwise the software renderer stays. Returns the line to show
/// the user (`Renderer: GPU, <adapter>` / `Renderer: software (...)` /
/// a `WARNING:` when the GPU was asked for and could not start).
pub fn pick_renderer(eng: &mut Engine, choice: RendererChoice, start_gpu: Option<GpuStarter>) -> String {
    eng.set_gpu(None);
    if choice == RendererChoice::Software {
        return "Renderer: software".into();
    }
    let (w, h) = eng.fb.max_size();
    let started = match start_gpu {
        Some(start) => start(w, h),
        None => Err("this build has no GPU renderer".into()),
    };
    match started {
        Ok((gpu, name)) => {
            eng.set_gpu(Some(gpu));
            format!("Renderer: GPU, {name}")
        }
        Err(e) if choice == RendererChoice::Gpu => format!("WARNING: the GPU renderer could not start ({e}); using software"),
        Err(e) => format!("Renderer: software ({e})"),
    }
}

/// Most nodes a running scene holds (instanced scenes, spawned scenes and
/// all their nodes counted in): a level of a few hundred prefabs.
pub const SCENE_NODES: usize = 16384;

/// Project settings (`project.rail`).
#[derive(Clone, Debug)]
pub struct Project {
    pub name: String,
    pub main_scene: String,
    pub clear_color: u32,
    pub fog: (f32, f32),
    /// Window / output size (`window: (1920, 1080)`); `--window` overrides.
    pub window: Option<(usize, usize)>,
    /// Window icon: a PNG file in the project (`icon: "icon.png"`).
    pub icon: Option<String>,
    /// Renderer for the game's 3D (`renderer: "auto" | "software" | "gpu"`).
    pub renderer: RendererChoice,
    /// Name of the save folder (`user_dir: "My Game"`); the project's name
    /// when not set. See [`Project::user_folder`].
    pub user_dir: Option<String>,
    /// Wait for the screen's refresh (VSync) when the GPU draws in the
    /// window: no tearing, no frames the screen cannot show. Default on.
    pub vsync: bool,
    /// Esc ends the game (`esc_quits: true`). Default off: Esc is the
    /// game's own (a pause menu); close the window or call Game.quit().
    pub esc_quits: bool,
    /// The software renderer draws shadows of omni and spot lights with
    /// Shadow on (`light_shadows: true`). Default off: they cost frame
    /// time; the GPU draws them either way.
    pub light_shadows: bool,
    /// Folder the project file lives in; scene paths are relative to it.
    pub dir: PathBuf,
}

impl Project {
    pub fn parse(src: &str, dir: &Path) -> Result<Project, String> {
        let v = parse_ron(src).map_err(|e| format!("project {e}"))?;
        if v.name() != Some("Project") {
            return Err("project file must contain Project(..)".into());
        }
        let fog = v.get("fog").and_then(|f| f.floats::<2>()).unwrap_or([40.0, 90.0]);
        Ok(Project {
            name: v.get("name").and_then(|s| s.as_str()).unwrap_or("Rail project").to_string(),
            main_scene: v.get("main_scene").and_then(|s| s.as_str()).ok_or("Project needs main_scene: \"...\"")?.to_string(),
            clear_color: v.get("clear_color").and_then(|c| c.as_u32()).unwrap_or(0x0020_2830),
            fog: (fog[0], fog[1]),
            window: v.get("window").and_then(|w| w.floats::<2>()).map(|w| (w[0].max(64.0) as usize, w[1].max(64.0) as usize)),
            icon: v.get("icon").and_then(|s| s.as_str()).filter(|s| !s.is_empty()).map(str::to_string),
            renderer: v.get("renderer").and_then(|s| s.as_str()).and_then(RendererChoice::parse).unwrap_or_default(),
            user_dir: v.get("user_dir").and_then(|s| s.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
            vsync: v.get("vsync").and_then(|b| b.as_bool()).unwrap_or(true),
            esc_quits: v.get("esc_quits").and_then(|b| b.as_bool()).unwrap_or(false),
            light_shadows: v.get("light_shadows").and_then(|b| b.as_bool()).unwrap_or(false),
            dir: dir.to_path_buf(),
        })
    }

    /// The game's `user://` folder (saves): `user_dir`, else the name, in
    /// the system's folder for application data.
    pub fn user_folder(&self) -> Option<PathBuf> {
        rail_script::storage::user_folder(self.user_dir.as_deref().unwrap_or(&self.name))
    }

    /// `user://` of the project in `dir` (None without a readable project.rail).
    pub fn user_folder_of(dir: &Path) -> Option<PathBuf> {
        let src = std::fs::read_to_string(dir.join("project.rail")).ok()?;
        Project::parse(&src, dir).ok()?.user_folder()
    }

    /// The icon as RGBA bytes (width, height), if the project has a readable PNG one.
    pub fn icon_rgba(&self) -> Option<(Vec<u8>, u32, u32)> {
        let img = rail_assets::png::load(&self.dir.join(self.icon.as_deref()?).to_string_lossy()).ok()?;
        let mut rgba = Vec::with_capacity(img.px.len() * 4);
        for p in &img.px {
            rgba.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]);
        }
        Some((rgba, img.w, img.h))
    }

    /// Load from a path; relative paths are tried from the working directory
    /// and then from the executable's folder (exported builds).
    pub fn load(path: &str) -> Result<Project, String> {
        let mut candidates = vec![PathBuf::from(path)];
        if let Some(exe_dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
            candidates.push(exe_dir.join(path));
        }
        for c in &candidates {
            if let Ok(src) = std::fs::read_to_string(c) {
                let dir = c.parent().map(Path::to_path_buf).unwrap_or_default();
                return Project::parse(&src, if dir.as_os_str().is_empty() { Path::new(".") } else { &dir });
            }
        }
        Err(format!("cannot find {path} (looked in the working directory and next to the executable)"))
    }
}

type Setup = Box<dyn Fn(&mut ScriptHost)>;

/// A panorama's ambient colors, worked out once: (texture, its version,
/// (up, horizon, down)).
type PanoAmbient = (u32, u32, (Vec3, Vec3, Vec3));

/// Loads and runs one scene file with hot reload.
pub struct SceneRunner {
    pub path: PathBuf,
    /// Folder that resource and script paths in the scene resolve against.
    pub base: PathBuf,
    pub tree: SceneTree,
    pub meshes: MeshStore,
    pub lib: MeshLibrary,
    pub scripts: ScriptHost,
    pub doc: SceneDoc,
    pub ids: Vec<NodeId>,
    setup: Setup,
    list: DrawList,
    input_map: InputMap,
    watcher: FileWatcher,
    /// Watched files: (path, kind) with kind 0 = scene, 1 = script, 2 = mesh,
    /// 3 = the bus layout.
    watched: Vec<(String, u8)>,
    pub clear_color: u32,
    pub fog: (f32, f32),
    /// Software shadows of omni/spot lights (`Project::light_shadows`).
    pub light_shadows: bool,
    /// Window changes, VSync and quitting asked for by scripts, for the
    /// frame loop (`Scene::app_requests`); the editor reads `Quit` too.
    pub app_requests: Vec<rail_app::AppRequest>,
    pub paused: bool,
    /// Scripts asked for the cursor to be captured (mouse look):
    /// `Input.set_mouse_mode("captured")`. The window hides and locks it.
    pub mouse_captured: bool,
    /// Size of the game image in pixels (from the last frame drawn), for
    /// `Input.get_mouse_position()`.
    pub view_size: Vec2,
    /// Default camera when the scene has none: orbit (yaw, pitch, distance).
    pub orbit: (f32, f32, f32),
    pub reloads: u32,
    pub last_error: Option<String>,
    text: TextBuf<120>,
    drawn: (usize, usize),
    /// The card mesh and font atlas for Sprite3D / Label3D (made when a
    /// scene first has them).
    cards: Option<(rail_render::MeshHandle, Option<rail_render::TextureHandle>)>,
    /// Texts shown translated: (node, its key, the text shown for it).
    tr_texts: Vec<(NodeId, String, String)>,
    /// Ragdoll3D simulations running.
    ragdolls: Vec<ragdoll::Ragdoll>,
    /// LightmapGI: the baked light of the scene's static meshes.
    pub lightmaps: rail_scene::lightmap::Lightmaps,
    /// Static and rigid bodies of the scene (3D), stepped at 60 Hz.
    pub physics: physics::ScenePhysics,
    /// The scene's Animators.
    pub anims: animation::Animations,
    /// The scene's Particles3D emitters.
    pub particles: rail_scene::SceneParticles,
    /// AnimatedSprite2D events of the last step (reused).
    sprite_events: Vec<(NodeId, rail_scene::SpriteEvent)>,
    /// What particles are drawn with (made when a scene has some).
    particle_look: Option<rail_scene::ParticleLook>,
    /// Seconds of game time since the scene started (wind sways with it).
    pub clock: f32,
    /// The round image of soft 2D particles (when the scene has some).
    pub dot_2d: Option<rail_render::TextureHandle>,
    /// A panorama sky's ambient colors: (texture, version, colors).
    pano_ambient: std::cell::Cell<Option<PanoAmbient>>,
    /// UI controls as last laid out, and what the pointer does to them.
    pub ui_layout: rail_ui::scene_ui::UiLayout,
    pub ui_state: rail_ui::scene_ui::UiState,
    /// UI design size (the project's; 1280×720 by default).
    pub ui_design: Vec2,
    /// Pointer and keys for the UI: this frame and the last.
    ui_keys: UiKeys,
    ui_prev: UiKeys,
    /// Fonts of UI themes, by path (None: could not be loaded).
    ui_fonts: std::collections::HashMap<String, Option<rail_ui::SdfFont>>,
    /// Sound: AudioSources, play_sound() and the mixer.
    pub audio: audio::SceneAudio,
}

/// Themes and fonts for drawing the UI.
struct UiRes<'a> {
    lib: &'a MeshLibrary,
    fonts: &'a std::collections::HashMap<String, Option<rail_ui::SdfFont>>,
}

impl rail_ui::scene_ui::UiResources for UiRes<'_> {
    fn theme(&self, h: u32) -> Option<&rail_scene::Theme> {
        self.lib.theme_data(h).map(|t| &**t)
    }
    fn font(&self, path: &str) -> Option<&rail_ui::SdfFont> {
        self.fonts.get(path).and_then(|f| f.as_ref())
    }
}

/// What the UI reads from the keyboard and mouse.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct UiKeys {
    /// Pointer over the output image, 0..1.
    mouse: Option<(f32, f32)>,
    left: bool,
    tab: bool,
    shift: bool,
    enter: bool,
    up: bool,
    down: bool,
    backspace: bool,
    /// Text typed this frame (for a LineEdit).
    text: [char; 16],
    text_len: u8,
    wheel: f32,
}

impl SceneRunner {
    /// Load a scene; paths inside it are relative to the scene's folder.
    pub fn load(path: impl AsRef<Path>, setup: impl Fn(&mut ScriptHost) + 'static) -> Result<SceneRunner, String> {
        let base = path.as_ref().parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
        Self::load_with_base(path, base, setup)
    }

    /// Load a scene whose resource/script paths are relative to `base`
    /// (the project folder).
    pub fn load_with_base(path: impl AsRef<Path>, base: impl AsRef<Path>, setup: impl Fn(&mut ScriptHost) + 'static) -> Result<SceneRunner, String> {
        let path = path.as_ref().to_path_buf();
        let base = base.as_ref().to_path_buf();
        let mut r = SceneRunner {
            tree: SceneTree::new(SCENE_NODES),
            meshes: MeshStore::new(),
            lib: MeshLibrary::new(&base),
            scripts: ScriptHost::new(),
            doc: SceneDoc::default(),
            ids: Vec::new(),
            setup: Box::new(setup),
            list: DrawList::with_capacity(4096),
            input_map: InputMap::default_pc(),
            watcher: FileWatcher::new(0.5),
            watched: Vec::new(),
            clear_color: 0x0020_2830,
            light_shadows: false,
            fog: (40.0, 90.0),
            app_requests: Vec::new(),
            paused: false,
            mouse_captured: false,
            view_size: Vec2::new(1280.0, 720.0),
            orbit: (0.6, -0.5, 18.0),
            reloads: 0,
            last_error: None,
            text: TextBuf::new(),
            drawn: (0, 0),
            cards: None,
            tr_texts: Vec::new(),
            ragdolls: Vec::new(),
            lightmaps: Default::default(),
            physics: physics::ScenePhysics::new(),
            anims: animation::Animations::default(),
            particles: rail_scene::SceneParticles::default(),
            sprite_events: Vec::new(),
            particle_look: None,
            clock: 0.0,
            dot_2d: None,
            pano_ambient: std::cell::Cell::new(None),
            ui_layout: Default::default(),
            ui_state: Default::default(),
            ui_design: Vec2::new(1280.0, 720.0),
            ui_keys: UiKeys::default(),
            ui_prev: UiKeys::default(),
            ui_fonts: Default::default(),
            audio: audio::SceneAudio::default(),
            path,
            base,
        };
        r.audio.load_layout(&r.base);
        r.sync_audio_buses();
        // user:// and res:// for Save.*: the project's save folder.
        r.scripts.bus.storage = rail_script::storage::Storage::new(&r.base, Project::user_folder_of(&r.base));
        r.load_translations();
        r.reload()?;
        Ok(r)
    }

    /// Point `user://` somewhere else (tests, a "portable" build); takes
    /// effect at once.
    pub fn set_user_dir(&mut self, dir: Option<PathBuf>) {
        self.scripts.bus.storage = rail_script::storage::Storage::new(&self.base, dir);
    }

    fn read_rel(base: &Path, f: &str) -> Result<String, String> {
        if f.contains("..") {
            return Err(format!("{f}: paths may not leave the project folder"));
        }
        std::fs::read_to_string(base.join(f)).map_err(|e| format!("{f}: {e}"))
    }

    /// (Re)load the scene file: new tree, fresh scripts. On error the
    /// current scene keeps running.
    /// With a LightmapGI: its baked light (`scene.lightmap/` next to the
    /// scene file), when it was baked.
    fn load_lightmaps(&mut self) {
        self.lightmaps = Default::default();
        if !self.tree.iter().any(|(_, n)| matches!(n.kind, NodeKind::Lightmap { .. })) {
            return;
        }
        let dir = rail_scene::lightmap::lightmap_dir(&self.path);
        if !dir.join("lightmap.ron").exists() {
            self.scripts.log.push("LightmapGI: not baked yet (Bake in its Inspector)".into());
            return;
        }
        match rail_scene::lightmap::load(&dir) {
            Ok(b) => {
                let lib = &mut self.lib;
                let mut add = |img: rail_render::Image| {
                    let t = lib.add_texture(img);
                    lib.set_texture_sampler(t, rail_render::Sampler { linear: true, repeat: false });
                    t
                };
                self.lightmaps = rail_scene::lightmap::apply(&b, &self.tree, self.tree.root(), &mut self.meshes, &mut add);
                if !self.lightmaps.stale.is_empty() {
                    self.scripts.log.push(format!("LightmapGI: {} baked mesh(es) changed since the bake; bake again", self.lightmaps.stale.len()));
                }
            }
            Err(e) => self.scripts.log.push(format!("LightmapGI: {e}")),
        }
    }

    /// Scripts' moves and rays see the static bodies' Mesh shapes (only
    /// copied when they changed).
    fn share_mesh_colliders(&mut self) {
        if std::mem::take(&mut self.physics.meshes_changed) {
            self.scripts.bus.meshes.clone_from(&self.physics.mesh_colliders);
        }
    }

    pub fn reload(&mut self) -> Result<(), String> {
        let src = std::fs::read_to_string(&self.path).map_err(|e| format!("{}: {e}", self.path.display()))?;
        let doc = SceneDoc::parse(&src, &mut self.lib.bind(&mut self.meshes)).map_err(|e| format!("{}: {e}", self.path.display()))?;
        let mut tree = SceneTree::new(SCENE_NODES);
        let root = tree.root();
        let ids = doc.instantiate(&mut tree, root).ok_or_else(|| format!("scene too large ({SCENE_NODES} nodes max, instanced scenes counted in)"))?;
        let mut scripts = ScriptHost::new();
        scripts.bus.storage = self.scripts.bus.storage.clone();
        scripts.bus.i18n = std::mem::take(&mut self.scripts.bus.i18n);
        (self.setup)(&mut scripts);
        let base = self.base.clone();
        let mut script_files = Vec::new();
        scripts.attach_from_scene(&doc, &ids, &mut |f| {
            script_files.push(base.join(f).to_string_lossy().into_owned());
            Self::read_rel(&base, f)
        })?;
        tree.update_transforms();
        rail_script::v2::debug::reset();
        // The old scene's scripts get their exit() call.
        self.scripts.shutdown(&mut self.tree);
        self.tree = tree;
        self.scripts = scripts;
        self.doc = doc;
        self.ids = ids;
        self.physics = physics::ScenePhysics::build(&self.tree, &self.meshes);
        self.ragdolls.clear();
        self.share_mesh_colliders();
        self.scripts.bus.nav = rail_scene::SceneNav::build(&self.tree, &self.physics.mesh_colliders);
        let (anims, errors) = animation::Animations::build(&self.tree, &self.lib);
        self.anims = anims;
        self.scripts.log.extend(errors);
        self.particles = rail_scene::SceneParticles::build(&self.tree);
        self.scripts.bus.sprite_frames = self.lib.all_sprite_frames();
        self.scripts.bus.tile_cells = self.lib.all_tile_cells().to_vec();
        self.physics.add_tiles(&self.tree, &self.scripts.bus.tile_cells);
        self.scripts.bus.view2d.follow(&self.tree, 0.0);
        self.load_lightmaps();
        self.fit_draw_list();
        self.tr_texts.clear();
        self.translate_texts();
        // Watch list: scene, scripts, imported mesh files.
        self.watcher = FileWatcher::new(0.5);
        self.watched.clear();
        let scene_path = self.path.to_string_lossy().into_owned();
        self.watcher.watch(&scene_path);
        self.watched.push((scene_path, 0));
        for f in script_files {
            self.watcher.watch(&f);
            self.watched.push((f, 1));
        }
        for f in self.lib.files().to_vec() {
            self.watcher.watch(&f);
            self.watched.push((f, 2));
        }
        let layout = self.base.join(rail_scene::audio_bus::DEFAULT_BUS_LAYOUT).to_string_lossy().into_owned();
        self.watcher.watch(&layout);
        self.watched.push((layout, 3));
        self.audio.scene_changed();
        self.sync_audio_buses();
        self.last_error = None;
        Ok(())
    }

    fn poll_reload(&mut self, dt: f32) {
        let changed: Vec<usize> = self.watcher.poll(dt as f64).to_vec();
        for i in changed {
            let (path, kind) = self.watched[i].clone();
            let res = match kind {
                0 => self.reload(),
                1 => {
                    let base = self.base.clone();
                    // Program keys are the relative names used in the scene file.
                    let key = Path::new(&path).strip_prefix(&base).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_else(|_| path.clone());
                    std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|src| self.scripts.reload_program(&key, &src).map(|_| ()))
                }
                3 => {
                    self.audio.load_layout(&self.base.clone());
                    self.sync_audio_buses();
                    Ok(())
                }
                _ => self.lib.reload_file(&mut self.meshes, &path).map(|_| {
                    self.scripts.bus.sprite_frames = self.lib.all_sprite_frames();
                }),
            };
            match res {
                Ok(()) => {
                    self.reloads += 1;
                    eprintln!("hot reload: {path}");
                }
                Err(e) => {
                    eprintln!("hot reload failed: {e}");
                    self.last_error = Some(e);
                }
            }
        }
    }

    /// Advance scripts by `dt` (no hot-reload polling; used by the editor).
    pub fn step_scripts(&mut self, dt: f32, input: Option<&ActionState>) {
        let map = self.input_map;
        let mut spawner = RunSpawner { base: &self.base, lib: &mut self.lib, meshes: &mut self.meshes };
        self.scripts.update_with(&mut self.tree, dt, input.map(|a| (&map, a)), Some(&mut spawner));
        if let Some(e) = self.scripts.errors.drain(..).next_back() {
            self.last_error = Some(e);
        }
        self.handle_requests();
        self.tree.update_transforms();
    }

    /// A script is stopped in the debugger: the game waits. When the editor
    /// asks to go on, the stopped call continues first. True while stopped.
    pub fn debugger_holds(&mut self, input: &ActionState) -> bool {
        use rail_script::v2::debug;
        if !debug::is_paused() {
            return false;
        }
        if debug::with(|d| d.resume.is_some()) {
            let map = self.input_map;
            self.scripts.debug_resume(&mut self.tree, Some((&map, input)));
            if let Some(e) = self.scripts.errors.drain(..).next_back() {
                self.last_error = Some(e);
            }
            self.handle_requests();
            self.tree.update_transforms();
        }
        debug::is_paused()
    }

    /// Mouse and keys for the UI (called by the app with this frame's input).
    pub fn ui_raw_input(&mut self, raw: &rail_input::RawInput) {
        use rail_input::Key;
        self.ui_keys = UiKeys {
            mouse: Some((raw.mouse_x, raw.mouse_y)),
            left: raw.is_down(Key::MouseLeft),
            tab: raw.is_down(Key::Tab),
            shift: raw.is_down(Key::Shift),
            enter: raw.is_down(Key::Enter),
            up: raw.is_down(Key::Up),
            down: raw.is_down(Key::Down),
            backspace: raw.is_down(Key::Backspace),
            text: {
                let mut t = ['\0'; 16];
                for (i, c) in raw.text().iter().take(16).enumerate() {
                    t[i] = *c;
                }
                t
            },
            text_len: raw.text().len().min(16) as u8,
            wheel: raw.wheel,
        };
    }

    fn push_ui_events(&mut self, ev: &[rail_ui::scene_ui::UiEvent]) {
        use rail_scene::Widget;
        use rail_script::v2::Val;
        use rail_ui::scene_ui::UiEvent;
        for e in ev {
            let (n, name) = e.signal();
            let widget = match self.tree.get(n).map(|x| x.kind) {
                Some(NodeKind::Control { widget, .. }) => Some(widget),
                _ => None,
            };
            // The new value goes with the signal, as in Godot.
            let args = match (e, widget) {
                (UiEvent::ValueChanged(_), Some(Widget::Slider { value, .. })) => vec![Val::Float(value as f64)],
                (UiEvent::Toggled(_), Some(Widget::CheckBox { checked, .. })) => vec![Val::Bool(checked)],
                (UiEvent::TextChanged(_) | UiEvent::TextSubmitted(_), _) => vec![Val::str(self.tree.text(n))],
                (UiEvent::ItemSelected(_), Some(Widget::OptionButton { selected, .. })) => vec![Val::Int(selected as i64)],
                _ => Vec::new(),
            };
            self.scripts.bus.incoming.push((n, name.into(), args));
        }
    }

    /// Clicks, hover and keyboard focus on the UI laid out last frame;
    /// the controls' signals reach scripts in this update.
    pub fn step_ui(&mut self) {
        let (k, p) = (self.ui_keys, self.ui_prev);
        self.ui_prev = k;
        if self.ui_layout.boxes.is_empty() {
            return;
        }
        let screen = self.ui_layout.screen;
        let focused = self.ui_state.focus.is_some();
        let input = rail_ui::scene_ui::UiInput {
            pointer: k.mouse.map(|(x, y)| Vec2::new(x * screen.x, y * screen.y)),
            down: k.left,
            next: (k.tab && !p.tab && !k.shift) || (focused && k.down && !p.down),
            prev: (k.tab && !p.tab && k.shift) || (focused && k.up && !p.up),
            activate: k.enter && !p.enter,
            text: k.text,
            text_len: k.text_len,
            backspace: k.backspace && !p.backspace,
            wheel: k.wheel,
        };
        let ev = rail_ui::scene_ui::interact(&mut self.tree, &self.ui_layout, &mut self.ui_state, &input);
        self.push_ui_events(&ev);
        self.scripts.bus.ui_focus = self.ui_state.focus;
    }

    /// Lay out and draw the scene's UI controls over an output image.
    pub fn draw_ui(&mut self, out: &mut [u32], w: usize, h: usize) {
        let mut c = rail_ui::UiCanvas::new(out, w, h);
        self.draw_ui_on(&mut c, w, h);
    }

    /// The game's UI on a canvas (pixels, or quads for the GPU).
    pub fn draw_ui_on(&mut self, c: &mut rail_ui::UiCanvas, w: usize, h: usize) {
        if !self.tree.iter().any(|(_, n)| matches!(n.kind, NodeKind::Control { .. })) {
            self.ui_layout = Default::default();
            return;
        }
        self.load_ui_fonts();
        let (screen, scale) = rail_ui::scene_ui::fit_screen(w, h, self.ui_design);
        let res = UiRes { lib: &self.lib, fonts: &self.ui_fonts };
        self.ui_layout = rail_ui::scene_ui::layout(&self.tree, screen, &res);
        rail_ui::scene_ui::draw(&self.tree, &self.ui_layout, c, &res, Some(self.lib.texture_store()), scale, &self.ui_state);
    }

    /// Load the fonts of the themes controls use (once; a font that fails
    /// is reported once and the built-in one is used).
    fn load_ui_fonts(&mut self) {
        let mut want: Vec<String> = Vec::new();
        for (_, n) in self.tree.iter() {
            if let NodeKind::Control { rect, .. } = n.kind {
                if let Some(t) = self.lib.theme_data(rect.theme) {
                    if !t.font.is_empty() && !self.ui_fonts.contains_key(&t.font) && !want.contains(&t.font) {
                        want.push(t.font.clone());
                    }
                }
            }
        }
        for path in want {
            let loaded = Self::read_rel_bytes(&self.base, &path).and_then(|b| rail_ui::SdfFont::parse(&b).map_err(|e| format!("{path}: {e}")));
            match loaded {
                Ok(f) => {
                    self.ui_fonts.insert(path, Some(f));
                }
                Err(e) => {
                    self.scripts.log.push(format!("font: {e} (using the built-in font)"));
                    self.ui_fonts.insert(path, None);
                }
            }
        }
    }

    fn read_rel_bytes(base: &Path, f: &str) -> Result<Vec<u8>, String> {
        if f.contains("..") {
            return Err(format!("{f}: paths may not leave the project folder"));
        }
        std::fs::read(base.join(f)).map_err(|e| format!("{f}: {e}"))
    }

    /// Advance Animators; their events and endings reach scripts at
    /// the next update.
    pub fn step_animations(&mut self, dt: f32) {
        self.scripts.bus.root_motions.clear();
        if self.anims.is_empty() {
            return;
        }
        self.anims.update(dt, &mut self.tree, &self.lib, &mut self.meshes);
        self.tree.update_transforms();
        self.apply_root_motion();
        let bus = &mut self.scripts.bus;
        bus.calls.extend(self.anims.calls.drain(..).map(|(n, m)| (n, m, Vec::new())));
        for (n, name) in self.anims.finished.drain(..) {
            bus.incoming.push((n, "animation_finished".into(), vec![rail_script::v2::Val::str(&name)]));
        }
        for (n, name) in self.anims.state_changes.drain(..) {
            bus.incoming.push((n, "state_changed".into(), vec![rail_script::v2::Val::str(&name)]));
        }
        self.anims.playing_into(&mut bus.playing);
        bus.tree_states = self.anims.tree_states();
        bus.screen = self.view_size;
        bus.mouse_captured = self.mouse_captured;
    }

    /// Root motion: each Animator / AnimationTree with a root motion bone
    /// moves its character — the nearest KinematicBody above the model
    /// (sliding along walls, up slopes and steps), else the model node —
    /// by the bone's movement and turn. Scripts read it with
    /// get_root_motion() / get_root_rotation().
    fn apply_root_motion(&mut self) {
        for i in 0..self.anims.root_moves.len() {
            let m = self.anims.root_moves[i];
            // A ragdoll lies where physics puts it: no walking.
            if self.ragdolls.iter().any(|r| r.mesh == m.model) {
                continue;
            }
            let Some(g) = self.tree.global(m.model) else { continue };
            let w = g.transform_vector(m.motion.offset);
            let offset = Vec3::new(w.x, 0.0, w.z);
            let yaw = m.motion.yaw;
            // The character: a KinematicBody above the model (or the model).
            let mut body = None;
            let mut at = Some(m.model);
            while let Some(n) = at {
                if matches!(self.tree.get(n).map(|x| x.kind), Some(NodeKind::KinematicBody { body: b }) if !b.flat) {
                    body = Some(n);
                    break;
                }
                at = self.tree.get(n).and_then(|x| x.parent());
            }
            let target = body.unwrap_or(m.model);
            let bus = &mut self.scripts.bus;
            bus.root_motions.push((m.anim, offset, yaw));
            if target != m.anim {
                bus.root_motions.push((target, offset, yaw));
            }
            if !m.apply || (offset == Vec3::ZERO && yaw == 0.0) {
                continue;
            }
            if body.is_some() {
                if let Err(e) = rail_script::v2::api::slide_by(&mut self.tree, &mut self.scripts.bus, target, offset) {
                    self.scripts.log.push(format!("ERROR: root motion: {e}"));
                }
            } else if let Some(local) = self.tree.local(target) {
                let parent = self.tree.get(target).and_then(|x| x.parent());
                let d = match parent.and_then(|p| self.tree.global(p)) {
                    Some(pm) => pm.inverse().transform_vector(offset),
                    None => offset,
                };
                self.tree.set_local(target, rail_scene::Transform { pos: local.pos + d, ..local });
            }
            // The turn: around the world's up axis, through the node.
            if yaw != 0.0 {
                if let Some(local) = self.tree.local(target) {
                    let parent_rot = self.tree.get(target).and_then(|x| x.parent()).map_or(rail_math::Quat::IDENTITY, |p| rail_scene::collide::world_trs(&self.tree, p).1);
                    let turn = parent_rot.conjugate() * rail_math::Quat::from_axis_angle(Vec3::Y, yaw) * parent_rot;
                    self.tree.set_local(target, rail_scene::Transform { rot: (turn * local.rot).normalize(), ..local });
                }
            }
            self.tree.update_transforms();
        }
    }

    /// Sound once a frame: AudioSources follow their nodes; sources that
    /// ended say finished() at the next update. Runs while paused too
    /// (sources hold).
    pub fn step_audio(&mut self) {
        let finished = self.audio.update(&self.tree, &self.lib, self.paused);
        let bus = &mut self.scripts.bus;
        for n in finished {
            bus.incoming.push((n, "finished".into(), Vec::new()));
        }
        bus.audio_playing = self.audio.playing();
        self.scripts.log.append(&mut self.audio.log);
        self.sync_audio_buses();
    }

    /// Give scripts the buses' names and volumes.
    fn sync_audio_buses(&mut self) {
        self.scripts.bus.audio_buses = self.audio.buses().into_iter().map(|(n, v, m)| (n.as_str().into(), v, m)).collect();
    }

    /// Things scripts asked for this frame: remove or add nodes, switch the
    /// scene, play sounds or animations.
    fn handle_requests(&mut self) {
        use rail_script::v2::api::Request;
        let requests: Vec<Request> = std::mem::take(&mut self.scripts.bus.requests);
        self.scripts.bus.detached.clear();
        for r in requests {
            let res: Result<(), String> = match r {
                Request::Free(n) => {
                    self.tree.remove(n);
                    Ok(())
                }
                Request::TilesChanged(n) => {
                    self.physics.rebuild_tiles(&self.tree, &self.scripts.bus.tile_cells, n);
                    Ok(())
                }
                Request::Spawn { path, parent } => self.spawn(&path, parent),
                Request::Quit => {
                    self.app_requests.push(rail_app::AppRequest::Quit);
                    Ok(())
                }
                Request::Fullscreen(on) => {
                    self.app_requests.push(rail_app::AppRequest::Window(rail_app::WindowRequest::Fullscreen(on)));
                    Ok(())
                }
                Request::WindowSize(w, h) => {
                    self.app_requests.push(rail_app::AppRequest::Window(rail_app::WindowRequest::Size(w, h)));
                    Ok(())
                }
                Request::VSync(on) => {
                    self.app_requests.push(rail_app::AppRequest::VSync(on));
                    Ok(())
                }
                Request::Spawned(_) => {
                    self.after_spawn();
                    Ok(())
                }
                Request::ChangeScene(path) => {
                    let rel = path.trim_start_matches("res://").to_string();
                    let old = std::mem::replace(&mut self.path, self.base.join(&rel));
                    self.reload().inspect_err(|_| self.path = old).map_err(|e| format!("change_scene(\"{path}\"): {e}"))
                }
                Request::Sound(p) => {
                    self.audio.play_file(&mut self.lib, &p);
                    Ok(())
                }
                Request::AudioPlay(n, from) => {
                    self.audio.play_node(&self.tree, &self.lib, n, from);
                    Ok(())
                }
                Request::AudioPlayAt(n, p) => {
                    self.audio.play_node_at(&self.tree, &self.lib, n, p);
                    Ok(())
                }
                Request::AudioStop(n) => {
                    self.audio.stop_node(n);
                    Ok(())
                }
                Request::BusVolume(b, db) => {
                    self.audio.set_bus_volume(&b, db);
                    Ok(())
                }
                Request::BusMute(b, on) => {
                    self.audio.set_bus_mute(&b, on);
                    Ok(())
                }
                Request::Impulse(n, v) => {
                    if !self.physics.apply_impulse(n, v) {
                        self.scripts.log.push("apply_impulse(): only a rigid body with a collision shape can be pushed".into());
                    }
                    Ok(())
                }
                Request::Velocity(n, v) => {
                    if !self.physics.set_velocity(n, v) {
                        self.scripts.log.push("set_linear_velocity(): only a rigid body with a collision shape has a velocity".into());
                    }
                    Ok(())
                }
                Request::Animation(n, a) => self.anims.play(&self.tree, &self.lib, n, &a, 0.0),
                Request::AnimationFade(n, a, fade) => self.anims.play(&self.tree, &self.lib, n, &a, fade),
                Request::AnimationQueue(n, a) => self.anims.queue(&self.tree, &self.lib, n, &a),
                Request::AnimationStop(n) => self.anims.stop(&self.tree, n),
                Request::MouseMode(on) => {
                    self.mouse_captured = on;
                    Ok(())
                }
                Request::ParticlesRestart(n) => {
                    self.particles.request(n, rail_scene::ParticleRequest::Restart);
                    Ok(())
                }
                Request::ParticlesBurst(n, count) => {
                    self.particles.request(n, rail_scene::ParticleRequest::Burst(count));
                    Ok(())
                }
                Request::Ragdoll(n, on) => self.ragdoll(n, on),
                Request::BoneRotation(n, bone, r) => self.anims.set_bone_extra(&mut self.tree, &self.lib, &mut self.meshes, n, &bone, Some(r), None),
                Request::BoneScale(n, bone, s) => self.anims.set_bone_extra(&mut self.tree, &self.lib, &mut self.meshes, n, &bone, None, Some(s)),
                Request::BoneScaleIndex(n, bone, s) => self.anims.set_bone_extra_at(&mut self.tree, &self.lib, &mut self.meshes, n, bone as usize, None, Some(s)),
                Request::DetachBonePart { mesh, bone, impulse, mass, layer, mask } => self.detach_part(mesh, bone, impulse, mass, layer, mask),
                Request::RagdollImpulse(n, v) => {
                    if let Some(r) = self.ragdolls.iter().find(|r| r.node == n) {
                        r.push(&mut self.physics.world, v);
                    }
                    Ok(())
                }
                Request::AnimationSeek(n, t) => self.anims.seek(&self.tree, n, t),
                Request::AnimationSpeed(n, s) => self.anims.set_speed(&mut self.tree, n, s),
                Request::TreeParam(n, p, v) => self.anims.set_param(&self.tree, n, &p, v),
                Request::TreeTravel(n, st) => self.anims.travel(&self.tree, n, &st),
                Request::UiFocus(n) => {
                    let ok = matches!(self.tree.get(n).map(|x| x.kind), Some(NodeKind::Control { widget: rail_scene::Widget::Button { .. }, .. }));
                    if ok {
                        let mut ev = Vec::new();
                        rail_ui::scene_ui::set_focus(&mut self.ui_state, Some(n), &mut ev);
                        self.push_ui_events(&ev);
                        self.scripts.bus.ui_focus = self.ui_state.focus;
                        Ok(())
                    } else {
                        Err("grab_focus(): only a Button can have the focus".into())
                    }
                }
            };
            if let Err(e) = res {
                self.last_error = Some(e);
            }
        }
    }

    /// Start (`on`) or stop a Ragdoll3D's simulation.
    fn ragdoll(&mut self, n: NodeId, on: bool) -> Result<(), String> {
        if let Some(i) = self.ragdolls.iter().position(|r| r.node == n) {
            if on {
                return Ok(());
            }
            let r = self.ragdolls.remove(i);
            r.remove(&mut self.physics.world);
            if let Some((owner, layer, mask)) = r.owner {
                self.physics.body_layers(owner, Some((layer, mask)));
            }
            return Ok(());
        }
        if !on {
            return Ok(());
        }
        let Some(NodeKind::Ragdoll { mass, thickness }) = self.tree.get(n).map(|x| x.kind) else { return Err("start_simulation(): not a Ragdoll3D".into()) };
        let mesh = self.tree.get(n).and_then(|x| x.parent()).ok_or("Ragdoll3D: put it under an animated MeshInstance3D")?;
        let (model, globals) = self.anims.bone_globals(&mut self.tree, &self.lib, &mut self.meshes, mesh).ok_or("Ragdoll3D: the node above is not an animated (skinned) MeshInstance3D")?;
        self.tree.update_transforms();
        let mesh_global = self.tree.global(mesh).unwrap_or(Mat4::IDENTITY);
        let mut r = ragdoll::build(&mut self.physics.world, n, mesh, &mesh_global, &model, &globals, mass, thickness)?;
        // The character's own body (around the model) would push the bones
        // apart: no collisions for it while the ragdoll runs.
        let mut up = self.tree.get(mesh).and_then(|x| x.parent());
        while let Some(a) = up {
            if let Some((layer, mask)) = self.physics.body_layers(a, Some((0, 0))) {
                r.owner = Some((a, layer, mask));
                break;
            }
            up = self.tree.get(a).and_then(|x| x.parent());
        }
        self.ragdolls.push(r);
        Ok(())
    }

    /// Bone poses for the plugins that watch skinned models
    /// (`bus.bones.watch(node)`): the world matrix of every bone, after
    /// animation, IK and ragdoll. Buffers are kept between frames.
    fn fill_bone_poses(&mut self) {
        let watched = self.scripts.bus.bones.watched_mut();
        if watched.is_empty() {
            return;
        }
        let mut list = std::mem::take(watched);
        list.retain(|w| self.tree.contains(w.node));
        for w in &mut list {
            if !self.anims.bone_world_into(&mut self.tree, &self.lib, &mut self.meshes, w.node, &mut w.world, &mut w.names) {
                w.world.clear();
            }
        }
        *self.scripts.bus.bones.watched_mut() = list;
    }

    /// Split off what `bone` (and the bones below it) move on the skinned
    /// model `n`: a RigidBody at the part's place with a box around it and
    /// the part's mesh, pushed by `impulse`; the bone is hidden on `n`.
    fn detach_part(&mut self, n: NodeId, bone: u16, impulse: Vec3, mass: f32, layer: u32, mask: u32) -> Result<(), String> {
        let Some(NodeKind::MeshInstance { tint, shading, material, .. }) = self.tree.get(n).map(|x| x.kind) else {
            return Err("detach: not a MeshInstance3D".into());
        };
        let mut part = self.anims.part_mesh(&mut self.tree, &self.lib, &mut self.meshes, n, bone as usize).ok_or_else(|| format!("detach: the model has no part on bone {bone}"))?;
        // The body's origin: the middle of the part's box.
        let mut lo = Vec3::splat(f32::MAX);
        let mut hi = Vec3::splat(f32::MIN);
        for v in &part.vertices {
            lo = lo.min(v.pos);
            hi = hi.max(v.pos);
        }
        let mid = (lo + hi) * 0.5;
        for v in &mut part.vertices {
            v.pos -= mid;
        }
        part.recompute_bounds();
        let half = ((hi - lo) * 0.5).max(Vec3::splat(0.03));
        let g = self.tree.global(n).unwrap_or(Mat4::IDENTITY) * Mat4::translation(mid);
        let (pos, rot, scale) = g.to_trs();
        let handle = self.meshes.add(part);
        let name = format!("{}_part{bone}", self.tree.get(n).map_or("model", |x| x.name.as_str()));
        let root = self.tree.root();
        let parent = self.tree.children(root).next().unwrap_or(root);
        let body = rail_scene::Body { layer, mask, mass: mass.max(0.05), ..rail_scene::Body::DEFAULT };
        let at = rail_scene::Transform::new(pos, rot.normalize(), scale);
        let b = self.tree.add(parent, &name, NodeKind::RigidBody { body }, at).ok_or("detach: the scene is full")?;
        self.tree.add(b, "Shape", NodeKind::CollisionShape { shape: rail_scene::Shape::Box { half }, flat: false, disabled: false }, rail_scene::Transform::default()).ok_or("detach: the scene is full")?;
        self.tree.add(b, "Mesh", NodeKind::MeshInstance { mesh: handle, tint, shading, material }, rail_scene::Transform::default()).ok_or("detach: the scene is full")?;
        self.tree.update_transforms();
        self.physics.add_missing(&self.tree, &self.meshes);
        self.physics.set_velocity(b, impulse / body.mass);
        self.fit_draw_list();
        self.anims.set_bone_extra_at(&mut self.tree, &self.lib, &mut self.meshes, n, bone as usize, None, Some(Vec3::ZERO))?;
        self.scripts.bus.detached.push((n, bone, b));
        self.scripts.bus.incoming.push((n, "part_detached".into(), vec![rail_script::v2::Val::Node(b), rail_script::v2::Val::Int(bone as i64)]));
        Ok(())
    }

    /// The bones of running ragdolls follow their bodies.
    fn follow_ragdolls(&mut self) {
        self.ragdolls.retain(|r| self.tree.contains(r.node) && self.tree.contains(r.mesh));
        for i in 0..self.ragdolls.len() {
            let mesh = self.ragdolls[i].mesh;
            let mesh_global = self.tree.global(mesh).unwrap_or(Mat4::IDENTITY);
            let g = self.ragdolls[i].bone_globals(&self.physics.world, &mesh_global);
            self.anims.set_bone_globals(&mut self.tree, &self.lib, &mut self.meshes, mesh, &g);
        }
        if !self.ragdolls.is_empty() {
            self.tree.update_transforms();
        }
    }

    /// Add the scene file `path` (`res://` = the project folder) under `parent`.
    fn spawn(&mut self, path: &str, parent: NodeId) -> Result<(), String> {
        let rel = path.trim_start_matches("res://");
        let src = Self::read_rel(&self.base, rel)?;
        let doc = SceneDoc::parse(&src, &mut self.lib.bind(&mut self.meshes)).map_err(|e| format!("spawn_scene(\"{path}\"): {e}"))?;
        let ids = doc.instantiate(&mut self.tree, parent).ok_or_else(|| format!("spawn_scene(\"{path}\"): the scene is too large"))?;
        let base = self.base.clone();
        self.scripts.attach_from_scene(&doc, &ids, &mut |f| Self::read_rel(&base, f))?;
        self.after_spawn();
        Ok(())
    }

    /// Sprite3D and Label3D nodes into the draw list (the card mesh and the
    /// font atlas are made the first time they are needed).
    fn collect_cards(&mut self, view: &Mat4) {
        let has = |k: fn(&NodeKind) -> bool| self.tree.iter().any(|(_, n)| k(&n.kind));
        if self.cards.is_none() {
            if !has(|k| matches!(k, NodeKind::Sprite3D { .. } | NodeKind::Label3D { .. } | NodeKind::Decal { .. })) {
                return;
            }
            self.cards = Some((self.meshes.add(rail_render::Mesh::card()), None));
        }
        let Some((card, mut atlas)) = self.cards else { return };
        let font = rail_ui::SdfFont::builtin();
        if atlas.is_none() && has(|k| matches!(k, NodeKind::Label3D { .. })) {
            atlas = Some(self.lib.add_texture(font.atlas_image()));
            self.cards = Some((card, atlas));
        }
        let glyph = |c: char| font.card_glyph(c);
        let cf = atlas.map(|t| rail_scene::CardFont { texture: t, em: font.em, ascent: font.ascent, line_height: font.line_height, glyph: &glyph });
        rail_scene::collect_cards(&self.tree, self.lib.texture_store(), view, card, cf.as_ref(), &mut self.list);
    }

    /// New nodes are in the tree (and their scripts attached): give them
    /// bodies, animations, particles, tiles.
    fn after_spawn(&mut self) {
        self.tree.update_transforms();
        self.physics.add_missing(&self.tree, &self.meshes);
        self.share_mesh_colliders();
        // New static bodies may change where agents can walk.
        if self.tree.iter().any(|(_, n)| matches!(n.kind, NodeKind::NavRegion { .. })) {
            self.scripts.bus.nav.rebake(&self.tree, &self.physics.mesh_colliders);
        }
        let errors = self.anims.add_missing(&self.tree, &self.lib);
        self.scripts.log.extend(errors);
        self.particles.add_missing(&self.tree);
        self.scripts.bus.sprite_frames = self.lib.all_sprite_frames();
        // New maps' cells (the ones scripts changed stay as they are).
        let have = self.scripts.bus.tile_cells.len();
        self.scripts.bus.tile_cells.extend(self.lib.all_tile_cells().iter().skip(have).cloned());
        self.physics.add_tiles(&self.tree, &self.scripts.bus.tile_cells);
        self.fit_draw_list();
        self.translate_texts();
    }

    /// Read `translations/*.csv` and pick the language: `locale:` in
    /// project.rail, else the files' first one. Errors go to the log.
    pub fn load_translations(&mut self) {
        let (mut t, errors) = rail_script::i18n::Translations::load(&self.base);
        let wanted = std::fs::read_to_string(self.base.join("project.rail")).ok().and_then(|s| rail_assets::parse_ron(&s).ok()).and_then(|v| v.get("locale").and_then(|l| l.as_str()).map(str::to_string));
        if let Some(l) = wanted.filter(|l| !l.trim().is_empty()) {
            if !t.set_locale(&l) && !t.is_empty() {
                self.scripts.log.push(format!("project.rail: no '{l}' column in translations/*.csv"));
            }
        }
        self.scripts.log.extend(errors);
        self.scripts.bus.i18n = t;
        self.scripts.bus.locale_changed = true;
    }

    /// Labels, Buttons and Label3Ds whose text is a translation key show
    /// the text in the chosen language (again after Game.set_locale). A
    /// text a script has since set is left as the script set it.
    fn translate_texts(&mut self) {
        let t = &self.scripts.bus.i18n;
        if t.is_empty() {
            return;
        }
        // Known ones: the language may have changed.
        let mut keep = Vec::with_capacity(self.tr_texts.len());
        for (id, key, shown) in std::mem::take(&mut self.tr_texts) {
            if self.tree.get(id).is_none() || self.tree.text(id) != shown {
                continue;
            }
            let now = t.tr(&key).to_string();
            self.tree.set_text(id, &now);
            keep.push((id, key, now));
        }
        self.tr_texts = keep;
        // New ones.
        let ids: Vec<NodeId> = self.tree.iter().filter(|(_, n)| matches!(n.kind, NodeKind::Control { .. } | NodeKind::Label3D { .. })).map(|(id, _)| id).collect();
        for id in ids {
            let text = self.tree.text(id);
            if text.is_empty() || !t.has_key(text) || self.tr_texts.iter().any(|x| x.0 == id) {
                continue;
            }
            let key = text.to_string();
            let now = t.tr(&key).to_string();
            self.tree.set_text(id, &now);
            self.tr_texts.push((id, key, now));
        }
    }

    /// Room in the draw list for the meshes and every particle, and what
    /// particles are drawn with.
    fn fit_draw_list(&mut self) {
        if self.dot_2d.is_none() && self.tree.iter().any(|(_, n)| matches!(n.kind, NodeKind::Particles2D { .. })) {
            self.dot_2d = Some(self.lib.particle_dot_2d());
        }
        // A Label3D draws one card per letter (room for its text to grow).
        let cards: usize = self.tree.iter().map(|(id, n)| match n.kind {
            NodeKind::Label3D { .. } => 64 + 2 * self.tree.text(id).len(),
            NodeKind::Sprite3D { .. } | NodeKind::Decal { .. } => 1,
            _ => 0,
        }).sum();
        self.list.ensure_capacity(4096 + self.particles.capacity() + cards + rail_scene::multimesh_draws(&self.tree));
        if !self.particles.is_empty() {
            self.particle_look = Some(self.lib.particle_look(&mut self.meshes));
        }
    }

    /// Play the AnimatedSprite2D animations; animation_finished (one-shot
    /// at its end) and animation_looped reach scripts next update.
    pub fn step_sprite_anims(&mut self, dt: f32) {
        if self.scripts.bus.sprite_frames.is_empty() {
            return;
        }
        rail_scene::sprite_anim::step_sprite_anims(&mut self.tree, &self.scripts.bus.sprite_frames, dt, &mut self.sprite_events);
        for &(n, e) in &self.sprite_events {
            let name = match e {
                rail_scene::SpriteEvent::Finished => "animation_finished",
                rail_scene::SpriteEvent::Looped => "animation_looped",
            };
            self.scripts.bus.incoming.push((n, name.into(), Vec::new()));
        }
    }

    /// Advance the Particles3D emitters; one-shot runs that ended say
    /// finished() at the next update.
    pub fn step_particles(&mut self, dt: f32) {
        if self.particles.is_empty() {
            return;
        }
        self.particles.update(&mut self.tree, dt);
        // A new `amount` may need more room.
        if self.list.capacity() < 4096 + self.particles.capacity() {
            self.fit_draw_list();
        }
        for &n in &self.particles.finished {
            self.scripts.bus.incoming.push((n, "finished".into(), Vec::new()));
        }
    }

    /// View/projection: the scene's current Camera, else the orbit camera.
    pub fn camera(&self, aspect: f32) -> (Mat4, Mat4, Vec3) {
        if let Some(c) = current_camera(&self.tree) {
            let eye = c.view.inverse().transform_point(Vec3::ZERO);
            return (c.view, c.proj(aspect), eye);
        }
        let (yaw, pitch, dist) = self.orbit;
        let eye = Vec3::new(yaw.sin() * pitch.cos(), -pitch.sin(), yaw.cos() * pitch.cos()) * dist;
        (Mat4::look_at_rh(eye, Vec3::ZERO, Vec3::Y), Mat4::perspective_rh(1.0, aspect, 0.1, 300.0), eye)
    }

    /// Geometry stage into `eng`.
    pub fn render_into(&mut self, eng: &mut Engine) {
        let (view, proj, eye) = self.camera(eng.aspect());
        let mut params = FrameParams {
            width: eng.fb.width(),
            height: eng.fb.height(),
            clear_color: self.clear_color,
            fog_color: Vec3::new(((self.clear_color >> 16) & 255) as f32 / 255.0, ((self.clear_color >> 8) & 255) as f32 / 255.0, (self.clear_color & 255) as f32 / 255.0),
            fog_start: self.fog.0,
            fog_end: self.fog.1,
            ..Default::default()
        };
        self.apply_sun(eng);
        rail_scene::scene_local_lights(&self.tree, eye, &mut eng.r.local_lights);
        let sky = self.apply_environment(eng, &mut params);
        let look = rail_scene::scene_look(&self.tree);
        params.tone = rail_raster::ToneCurve::for_look(&look);
        params.height_fog = look.fog;
        params.wind = look.wind;
        params.time = self.clock;
        eng.r.sky_ambient = rail_raster::sky_ambient_for(sky.as_ref(), &look);
        self.list.clear();
        self.drawn = rail_scene::collect_draws_lod_lit(&self.tree, &self.meshes, Some(self.lib.materials()), eye, Some(&self.lightmaps), &mut self.list);
        self.particles.collect(&self.tree, &view, self.particle_look, &mut self.list);
        self.collect_cards(&view);
        if eng.gpu.is_some() {
            // The same frame, described for the GPU.
            let desc = rail_render::FrameDesc {
                view,
                proj,
                clear_color: params.clear_color,
                fog_color: params.fog_color,
                fog_start: params.fog_start,
                fog_end: params.fog_end,
                visibility: None,
                dither: false,
                light: rail_render::Lighting { dir: eng.r.light_dir, color: eng.r.light_color, ambient: eng.r.ambient },
                shadow: eng.r.shadow,
                sky,
                look,
                local_lights: eng.r.local_lights,
                time: self.clock,
            };
            if eng.render_gpu(&desc, &self.meshes, &self.list, Some(self.lib.textures())) {
                return;
            }
        }
        params.sky = sky.map(|s| rail_raster::SkyDraw::new(s.kind, s.energy, &view, &proj, eng.r.light_dir, s.sun_color, s.sun_degrees));
        eng.r.light_shadows = self.light_shadows;
        eng.r.begin_frame(&view, &proj, params);
        eng.r.set_textures(Some(self.lib.textures()));
        replay(&mut eng.r, &self.meshes, &self.list);
    }

    /// Light the frame with the scene's first DirectionalLight3D (the same
    /// light the editor viewport shows), or the default light without one.
    fn apply_sun(&self, eng: &mut Engine) {
        match scene_sun(&self.tree) {
            Some(sun) => {
                eng.r.light_dir = sun.to_light;
                eng.r.light_color = sun.color;
                eng.r.ambient = Vec3::splat(DEFAULT_AMBIENT);
            }
            None => {
                eng.r.light_dir = DEFAULT_LIGHT_DIR.normalize();
                eng.r.light_color = Vec3::splat(DEFAULT_LIGHT);
                eng.r.ambient = Vec3::splat(DEFAULT_AMBIENT);
            }
        }
    }

    /// Sun shadows (a DirectionalLight3D with Shadow on) and the sky (a
    /// WorldEnvironment): set on the renderer and the frame.
    fn apply_environment(&self, eng: &mut Engine, params: &mut FrameParams) -> Option<rail_render::SkyDesc> {
        let sun = scene_sun(&self.tree);
        eng.r.shadow = sun.filter(|s| s.shadow).map(|_| rail_raster::ShadowSettings { size: shadow_map_size(eng.quality.tier), distance: 40.0 });
        let (sky, energy) = rail_scene::scene_environment(&self.tree)?;
        let (kind, sun_degrees) = match sky {
            rail_scene::Sky::Gradient { top, horizon, ground, sun_size } => {
                // Far away things fade into the horizon's color.
                params.fog_color = horizon * energy;
                (rail_render::SkyKind::Gradient { top, horizon, ground }, sun_size)
            }
            rail_scene::Sky::Panorama { texture } => (rail_render::SkyKind::Panorama(rail_render::TextureHandle(texture)), 0.0),
        };
        let sun_color = sun.map_or(Vec3::ONE, |s| (s.color * (1.0 / SUN_SCALE)).max_elem_clamp());
        let ambient = match kind {
            rail_render::SkyKind::Panorama(t) => self.panorama_ambient(t),
            k => rail_render::sky_ambient_colors(&k),
        };
        Some(rail_render::SkyDesc { kind, energy, sun_color, sun_degrees, ambient })
    }

    /// Ambient colors of a panorama sky (average of its top, middle and
    /// bottom bands), worked out once per image and kept.
    fn panorama_ambient(&self, t: rail_render::TextureHandle) -> Option<(Vec3, Vec3, Vec3)> {
        let store = self.lib.textures();
        let version = store.version(t);
        if let Some((h, v, c)) = self.pano_ambient.get() {
            if h == t.0 && v == version {
                return Some(c);
            }
        }
        let img = store.get(t)?;
        let c = rail_render::env::panorama_ambient(img);
        self.pano_ambient.set(Some((t.0, version, c)));
        Some(c)
    }

    pub fn draws(&self) -> (usize, usize) {
        self.drawn
    }
}

impl Scene for SceneRunner {
    fn name(&self) -> &'static str {
        "scene"
    }

    fn wants_cursor_grab(&self) -> bool {
        self.mouse_captured
    }

    fn app_requests(&mut self, out: &mut Vec<rail_app::AppRequest>) {
        out.append(&mut self.app_requests);
    }

    fn configure_input(&mut self, map: &mut InputMap) {
        self.input_map = *map;
    }

    fn update(&mut self, dt: f32, input: &mut ActionState) {
        self.poll_reload(dt);
        if self.debugger_holds(input) {
            return;
        }
        if !self.paused {
            if dt > 0.0 {
                let fps = 1.0 / dt;
                let b = &mut self.scripts.bus;
                b.fps = if b.fps <= 0.0 { fps } else { b.fps + (fps - b.fps) * 0.1 };
            }
            self.step_ui();
            // Game.set_paused(true): scripts get paused_update (real time),
            // the world stands still. Game.set_time_scale(): game time.
            let game_dt = dt * self.scripts.bus.time_scale;
            if self.scripts.bus.game_paused {
                self.step_scripts(dt, Some(input));
                if std::mem::take(&mut self.scripts.bus.locale_changed) {
                    self.translate_texts();
                }
                self.step_audio();
                return;
            }
            self.step_scripts(game_dt, Some(input));
            if std::mem::take(&mut self.scripts.bus.locale_changed) {
                self.translate_texts();
            }
            let dt = game_dt;
            self.clock += dt;
            rail_script::v2::api::step_timers(&self.tree, &mut self.scripts.bus, dt);
            rail_scene::update_path_follows(&mut self.tree);
            self.step_animations(dt);
            self.step_sprite_anims(dt);
            self.physics.update(dt, &mut self.tree);
            for r in &mut self.ragdolls {
                r.damp(&mut self.physics.world, dt);
            }
            self.follow_ragdolls();
            self.fill_bone_poses();
            self.share_mesh_colliders();
            self.step_particles(dt);
            self.scripts.bus.view2d.follow(&self.tree, dt);
            // Areas: body_entered / body_exited(body) reach scripts next frame.
            for (area, body, entered) in self.physics.area_events(&self.tree) {
                let name = if entered { "body_entered" } else { "body_exited" };
                self.scripts.bus.incoming.push((area, name.into(), vec![rail_script::v2::Val::Node(body)]));
            }
        }
        self.step_audio();
    }

    fn render(&mut self, eng: &mut Engine) {
        self.render_into(eng);
    }

    fn raw_input(&mut self, raw: &rail_input::RawInput) {
        self.ui_raw_input(raw);
    }

    fn render_ui(&mut self, eng: &mut Engine) {
        self.view_size = Vec2::new(eng.out_w as f32, eng.out_h as f32);
        if !self.scripts.bus.fullscreen {
            self.scripts.bus.window_size = (eng.out_w as u32, eng.out_h as u32);
        }
        let (w, h) = (eng.out_w, eng.out_h);
        // Drawn by the GPU when it shows frames itself, else into the layer.
        match eng.gpu_2d() {
            Some(list) => {
                let mut c = rail_ui::UiCanvas::recording(list, w, h);
                self.draw_ui_on(&mut c, w, h);
            }
            None => self.draw_ui(&mut eng.out, w, h),
        }
    }

    fn hud(&mut self, c: &mut Canvas) {
        self.text.clear();
        let _ = write!(self.text, "{}  NODES {}  DRAWS {}  SCRIPTS {}  RELOADS {}", self.doc.name, self.tree.len(), self.drawn.0, self.scripts.len(), self.reloads);
        c.text_shadow(8, 8, 1, 0xe0e0e0, self.text.as_str());
        if let Some(line) = self.scripts.log.last() {
            self.text.clear();
            let _ = write!(self.text, "{line}");
            c.text_shadow(8, 20, 1, 0x90c0ff, self.text.as_str());
        }
        if let Some(e) = &self.last_error {
            self.text.clear();
            let _ = write!(self.text, "ERROR {e}");
            c.text_shadow(8, 32, 1, 0xff6060, self.text.as_str());
        }
    }

    fn report(&self) -> Option<String> {
        Some(format!(
            "scene '{}': {} nodes, {} draws, {} scripts, {} log lines, {} hot reloads{}",
            self.doc.name,
            self.tree.len(),
            self.drawn.0,
            self.scripts.len(),
            self.scripts.log.len(),
            self.reloads,
            self.last_error.as_ref().map(|e| format!(", last error: {e}")).unwrap_or_default()
        ))
    }
}

/// Entry point for projects: load `project_file`, register plugins with
/// `setup`, run with the usual command-line options (`--headless`,
/// `--frames`, `--tier`, ...).
/// Makes `spawn_scene()` scenes while scripts run (see `rail_script::Spawner`).
struct RunSpawner<'r> {
    base: &'r Path,
    lib: &'r mut MeshLibrary,
    meshes: &'r mut MeshStore,
}

impl rail_script::Spawner for RunSpawner<'_> {
    fn spawn(&mut self, tree: &mut SceneTree, path: &str, parent: NodeId) -> Result<(Vec<NodeId>, SceneDoc), String> {
        let rel = path.trim_start_matches("res://");
        let src = SceneRunner::read_rel(self.base, rel)?;
        let doc = SceneDoc::parse(&src, &mut self.lib.bind(self.meshes))?;
        let ids = doc.instantiate(tree, parent).ok_or("the scene is too large")?;
        tree.update_transforms();
        Ok((ids, doc))
    }

    fn read(&mut self, path: &str) -> Result<String, String> {
        SceneRunner::read_rel(self.base, path)
    }
}

pub fn run_project(project_file: &str, setup: impl Fn(&mut ScriptHost) + 'static) {
    let mut cfg = AppConfig::parse(std::env::args().skip(1));
    let project = Project::load(cfg.arg("--project").unwrap_or(project_file)).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1)
    });
    let scene_path = project.dir.join(cfg.arg("--scene-file").unwrap_or(&project.main_scene));
    let mut runner = SceneRunner::load_with_base(&scene_path, &project.dir, setup).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1)
    });
    let window_flag = std::env::args().any(|a| a == "--window");
    if let (Some(w), false) = (project.window, window_flag) {
        cfg.window = w;
    }
    runner.clear_color = project.clear_color;
    runner.fog = project.fog;
    runner.light_shadows = project.light_shadows;
    let mut eng = cfg.engine();
    rail_app::launch(&cfg, &mut eng, &mut runner, |_, _| {});
}

/// Shadow map size for a quality tier.
fn shadow_map_size(t: rail_core::QualityTier) -> usize {
    match t {
        rail_core::QualityTier::Low => 512,
        rail_core::QualityTier::Medium => 1024,
        rail_core::QualityTier::High => 2048,
        rail_core::QualityTier::Ultra => 4096,
    }
}

/// A color scaled down so its brightest channel is at most 1.
trait Brightest {
    fn max_elem_clamp(self) -> Vec3;
}

impl Brightest for Vec3 {
    fn max_elem_clamp(self) -> Vec3 {
        let m = self.x.max(self.y).max(self.z);
        if m > 1.0 {
            self * (1.0 / m)
        } else {
            self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rail_core::QualityTier;
    use rail_platform::Headless;

    struct Grow;
    impl NodeScript for Grow {
        fn process(&mut self, ctx: &mut ScriptCtx, dt: f32) -> Result<(), String> {
            let mut t = ctx.tree.local(ctx.node).ok_or("gone")?;
            t.scale *= 1.0 + dt;
            ctx.tree.set_local(ctx.node, t);
            Ok(())
        }
    }

    fn write_project(dir: &Path, script: &str) {
        std::fs::create_dir_all(dir.join("scripts")).unwrap();
        std::fs::write(dir.join("project.rail"), "Project(name: \"t\", main_scene: \"main.rscn\", window: (1920, 1080))").unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", resources: {"box": Cuboid(half: (1, 1, 1), color: (0.8, 0.3, 0.2))},
            nodes: [
                (name: "root", kind: Node3D),
                (name: "cam", kind: Camera(fov: 1, near: 0.1, far: 100, current: true), pos: (0, 2, 10)),
                (name: "a", kind: MeshInstance(mesh: "box"), data: Script(file: "scripts/mover.rail")),
                (name: "b", kind: MeshInstance(mesh: "box"), pos: (3, 0, 0), data: Script(plugin: "Grow")),
            ])"#,
        )
        .unwrap();
        std::fs::write(dir.join("scripts/mover.rail"), script).unwrap();
    }

    #[test]
    fn project_runs_headless_with_scripts_and_hot_reload() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-{}", std::process::id()));
        write_project(&dir, "fn process(dt) { set_pos(pos() + vec3(1, 0, 0) * dt) }");
        let project = Project::load(dir.join("project.rail").to_str().unwrap()).unwrap();
        assert_eq!(project.window, Some((1920, 1080)));
        assert!(!project.light_shadows, "off unless asked");
        assert!(Project::parse("Project(main_scene: \"m.rscn\", light_shadows: true)", &dir).unwrap().light_shadows);
        let mut r = SceneRunner::load_with_base(project.dir.join(&project.main_scene), &project.dir, |h| h.register("Grow", || Box::new(Grow))).unwrap();
        let mut eng = Engine::new(QualityTier::Low, Some(0), Some((160, 90)));
        let cfg = AppConfig { headless: true, frames: 60, ..Default::default() };
        let mut p = Headless::new(60, eng.out_w, eng.out_h, |_, _| {});
        rail_app::app::run(&mut p, &mut eng, &mut r, &cfg);
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        let a = r.tree.local(r.ids[2]).unwrap();
        assert!(a.pos.x > 0.5, "script moved node a: {}", a.pos.x);
        assert!(r.tree.local(r.ids[3]).unwrap().scale.x > 1.5, "plugin scaled node b");
        assert_eq!(r.draws().0, 2);
        assert!(eng.r.stats.tris_out > 0);
        // Script hot reload: now moves along -X.
        std::fs::write(dir.join("scripts/mover.rail"), "fn process(dt) { set_pos(pos() - vec3(10, 0, 0) * dt) }").unwrap();
        let x0 = r.tree.local(r.ids[2]).unwrap().pos.x;
        let mut act = ActionState::default();
        for _ in 0..40 {
            r.update(1.0 / 60.0, &mut act);
        }
        assert!(r.reloads >= 1 && r.tree.local(r.ids[2]).unwrap().pos.x < x0, "script reloaded");
        // Scene hot reload with a syntax error keeps the scene.
        std::fs::write(dir.join("main.rscn"), "Scene(nodes: [").unwrap();
        for _ in 0..40 {
            r.update(1.0 / 60.0, &mut act);
        }
        assert!(r.last_error.is_some() && r.tree.len() > 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn instanced_scenes_run_with_their_scripts() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-inst-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("parts")).unwrap();
        std::fs::write(dir.join("mover.rail"), "fn process(dt) { set_pos(pos() + vec3(1, 0, 0) * dt) }").unwrap();
        std::fs::write(
            dir.join("parts/door.rscn"),
            r#"Scene(name: "door", resources: {"box": Cuboid(half: (1, 1, 1), color: (0.8, 0.3, 0.2))}, nodes: [
                (name: "door", kind: Node3D),
                (name: "panel", kind: MeshInstance(mesh: "box"), data: Script(file: "mover.rail")),
            ])"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node3D),
                (name: "cam", kind: Camera(fov: 1, near: 0.1, far: 100, current: true), pos: (0, 2, 20)),
                (name: "left", instance: "parts/door.rscn", pos: (-5, 0, 0)),
                (name: "right", instance: "parts/door.rscn", pos: (5, 0, 0)),
            ])"#,
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        for _ in 0..30 {
            r.update(1.0 / 60.0, &mut act);
        }
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        for side in ["root/left/panel", "root/right/panel"] {
            let p = r.tree.find_path(side).unwrap();
            assert!(r.tree.local(p).unwrap().pos.x > 0.3, "{side} runs its script");
            assert!(matches!(r.tree.get(p).unwrap().kind, NodeKind::MeshInstance { .. }));
        }
        // A missing instanced scene is an error in the game.
        std::fs::remove_file(dir.join("parts/door.rscn")).unwrap();
        assert!(SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn characters_walk_on_mesh_shapes_and_freed_meshes_go_away() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-mesh-walk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("walker.rail"), "extends KinematicBody\n\nvar vel := Vec3(0, 0, 0)\n\nfunc update(delta: float):\n    vel.x = 1.0\n    vel.y -= 9.8 * delta\n    vel = move_and_slide(vel)\n").unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", resources: {"slab": Cuboid(half: (10, 0.5, 10), color: (0.5, 0.5, 0.5))}, nodes: [
                (name: "root", kind: Node3D),
                (name: "ground", kind: StaticBody()),
                (name: "ground_shape", parent: "ground", kind: CollisionShape(shape: Mesh)),
                (name: "ground_mesh", parent: "ground", kind: MeshInstance(mesh: "slab"), pos: (0, -0.5, 0)),
                (name: "hero", kind: KinematicBody(), pos: (0, 2, 0), data: Script(file: "walker.rail")),
                (name: "hero_shape", parent: "hero", kind: CollisionShape(shape: Capsule(radius: 0.3, height: 1.8))),
            ])"#,
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        for _ in 0..90 {
            r.update(1.0 / 60.0, &mut act);
        }
        assert!(r.last_error.is_none() && r.scripts.errors.is_empty(), "{:?} {:?}", r.last_error, r.scripts.errors);
        let hero = r.ids[4];
        let p = r.tree.local(hero).unwrap().pos;
        assert!((p.y - 0.9).abs() < 0.02 && p.x > 0.5, "stands on the ground's triangles: {p:?}");
        assert_eq!(r.scripts.bus.meshes.len(), 1);
        // Freed ground: the character falls.
        r.tree.remove(r.ids[1]);
        for _ in 0..30 {
            r.update(1.0 / 60.0, &mut act);
        }
        assert!(r.scripts.bus.meshes.is_empty());
        assert!(r.tree.local(hero).unwrap().pos.y < 0.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scripts_save_and_load_in_user_folder() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("game/data")).unwrap();
        let game = dir.join("game");
        std::fs::write(game.join("project.rail"), "Project(name: \"Save Test\", main_scene: \"main.rscn\", user_dir: \"Rail Save Test\")").unwrap();
        std::fs::write(game.join("data/start.ron"), "{\"coins\": 3}").unwrap();
        std::fs::write(
            game.join("saver.rail"),
            "extends Node3D\n\nvar done := false\n\nfunc update(delta: float):\n    if done:\n        return\n    done = true\n    var data = Save.read(\"user://slots/progress.ron\", Save.read(\"res://data/start.ron\"))\n    data[\"coins\"] = data[\"coins\"] + 1\n    data[\"where\"] = Vec3(1, 2.5, 0)\n    if Save.write(\"user://slots/progress.ron\", data):\n        print(\"coins \", data[\"coins\"])\n    print(\"none \", Save.read(\"user://none.ron\", -1), \" \", Save.exists(\"user://slots/progress.ron\"))\n    print(\"list \", Save.list(\"user://slots\"))\n    Save.write(\"res://data/start.ron\", 1)\n",
        )
        .unwrap();
        std::fs::write(game.join("main.rscn"), r#"Scene(name: "main", nodes: [(name: "root", kind: Node3D, data: Script(file: "saver.rail"))])"#).unwrap();
        let p = Project::parse(&std::fs::read_to_string(game.join("project.rail")).unwrap(), &game).unwrap();
        assert_eq!(p.user_dir.as_deref(), Some("Rail Save Test"));
        assert!(p.vsync, "VSync is on unless the project says otherwise");
        assert!(!Project::parse("Project(name: \"x\", main_scene: \"m.rscn\", vsync: false)", &game).unwrap().vsync);
        if let Some(f) = p.user_folder() {
            assert!(f.ends_with("Rail Save Test"), "{}", f.display());
        }
        let user = dir.join("user");
        let run = || {
            let mut r = SceneRunner::load_with_base(game.join("main.rscn"), &game, |_| {}).unwrap();
            r.set_user_dir(Some(user.clone()));
            let mut act = ActionState::default();
            for _ in 0..3 {
                r.update(1.0 / 60.0, &mut act);
            }
            assert!(r.last_error.is_none(), "{:?}", r.last_error);
            r.scripts.log.clone()
        };
        let log = run();
        assert!(log.iter().any(|l| l.contains("coins 4")), "{log:?}");
        assert!(log.iter().any(|l| l.contains("none -1 true")), "{log:?}");
        assert!(log.iter().any(|l| l.contains("list [\"progress.ron\"]")), "{log:?}");
        assert!(log.iter().any(|l| l.contains("WARNING") && l.contains("cannot be written")), "res:// is read only: {log:?}");
        let text = std::fs::read_to_string(user.join("slots/progress.ron")).unwrap();
        assert!(text.contains("coins") && text.contains("Vec3(1, 2.5, 0)"), "{text}");
        // The next run finds the save.
        let log = run();
        assert!(log.iter().any(|l| l.contains("coins 5")), "{log:?}");
        // A broken save: a warning, and the default.
        std::fs::write(user.join("slots/progress.ron"), "{\"coins\": ").unwrap();
        let log = run();
        assert!(log.iter().any(|l| l.contains("WARNING: Save.read")) && log.iter().any(|l| l.contains("coins 4")), "{log:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Render one frame of a scene file; the pixels.
    fn render_scene(src: &str, name: &str) -> (Vec<u32>, usize, usize) {
        let dir = std::env::temp_dir().join(format!("rail-runtime-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rscn"), src).unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut eng = Engine::new(QualityTier::Medium, Some(0), Some((160, 90)));
        r.render_into(&mut eng);
        eng.r.flush(&mut eng.fb);
        let (w, h) = (eng.fb.width(), eng.fb.height());
        let px = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| eng.fb.pixel(x, y)).collect();
        let _ = std::fs::remove_dir_all(&dir);
        (px, w, h)
    }

    #[test]
    fn project_picks_a_renderer() {
        let dir = Path::new(".");
        let p = Project::parse(r#"Project(main_scene: "m.rscn")"#, dir).unwrap();
        assert_eq!(p.renderer, RendererChoice::Auto);
        let p = Project::parse(r#"Project(main_scene: "m.rscn", renderer: "software")"#, dir).unwrap();
        assert_eq!(p.renderer, RendererChoice::Software);
        let p = Project::parse(r#"Project(main_scene: "m.rscn", renderer: "GPU")"#, dir).unwrap();
        assert_eq!(p.renderer, RendererChoice::Gpu);
        // Unknown values fall back to auto instead of refusing the project.
        let p = Project::parse(r#"Project(main_scene: "m.rscn", renderer: "vulkan")"#, dir).unwrap();
        assert_eq!(p.renderer, RendererChoice::Auto);
        for c in RendererChoice::ALL {
            assert_eq!(RendererChoice::parse(c.as_str()), Some(c));
        }
    }

    #[test]
    fn renderer_choice_and_fallback() {
        fn works(w: usize, h: usize) -> Result<(Box<dyn rail_render::RenderBackend>, String), String> {
            Ok((Box::new(rail_raster::SoftBackend::new(w, h, 0)), "test card".into()))
        }
        fn fails(_: usize, _: usize) -> Result<(Box<dyn rail_render::RenderBackend>, String), String> {
            Err("no adapter".into())
        }
        let mut eng = Engine::new(QualityTier::Low, Some(0), Some((64, 36)));
        assert_eq!(pick_renderer(&mut eng, RendererChoice::Software, Some(works)), "Renderer: software");
        assert!(eng.renderer_name().is_none());
        assert_eq!(pick_renderer(&mut eng, RendererChoice::Auto, Some(works)), "Renderer: GPU, test card");
        assert!(eng.renderer_name().is_some());
        // Falling back: quietly for auto, with a warning when the GPU was asked for.
        assert_eq!(pick_renderer(&mut eng, RendererChoice::Auto, Some(fails)), "Renderer: software (no adapter)");
        assert!(eng.renderer_name().is_none(), "a failed start leaves the software renderer");
        assert!(pick_renderer(&mut eng, RendererChoice::Gpu, Some(fails)).starts_with("WARNING:"));
        assert!(pick_renderer(&mut eng, RendererChoice::Gpu, None).starts_with("WARNING:"));
    }

    #[test]
    fn a_second_renderer_draws_the_same_frame() {
        // The GPU path, with the software backend standing in for the GPU:
        // the same scene (sun shadows, sky, texture-less meshes) must come
        // out pixel for pixel the same as the direct path.
        let src = r#"Scene(name: "main", resources: {"box": Cuboid(half: (1, 1, 1), color: (0.8, 0.7, 0.6))}, nodes: [
                (name: "root", kind: Node3D),
                (name: "sun", kind: Light(color: (1, 1, 1), intensity: 1, range: 0, shadow: true), rot: (-0.5, 0.3, 0.15, 0.8)),
                (name: "env", kind: WorldEnvironment(sky: Gradient(top: (0.2, 0.4, 0.8), horizon: (0.7, 0.8, 0.9), ground: (0.3, 0.3, 0.3), sun_size: 2))),
                (name: "ground", kind: MeshInstance(mesh: "box"), scale: (20, 0.1, 20)),
                (name: "block", kind: MeshInstance(mesh: "box"), pos: (0, 2, 0)),
            ])"#;
        let dir = std::env::temp_dir().join(format!("rail-runtime-gpu-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rscn"), src).unwrap();
        let frame = |second: bool| {
            let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
            let mut eng = Engine::new(QualityTier::Medium, Some(0), Some((160, 90)));
            if second {
                let (w, h) = (eng.fb.width(), eng.fb.height());
                eng.set_gpu(Some(Box::new(rail_raster::SoftBackend::new(w, h, 0))));
            }
            r.render_into(&mut eng);
            eng.flush();
            let (w, h) = (eng.fb.width(), eng.fb.height());
            (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| eng.fb.pixel(x, y)).collect::<Vec<u32>>()
        };
        let (a, b) = (frame(false), frame(true));
        assert_eq!(a.len(), b.len());
        let differ = a.iter().zip(&b).filter(|(x, y)| x != y).count();
        assert_eq!(differ, 0, "{differ} pixels differ");
        assert!(a.iter().any(|p| *p != a[0]), "something was drawn");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn suns_cast_shadows_and_environments_draw_the_sky() {
        let scene = |shadow: bool, env: &str| {
            format!(
                r#"Scene(name: "main", resources: {{"box": Cuboid(half: (1, 1, 1), color: (0.8, 0.8, 0.8))}}, nodes: [
                (name: "root", kind: Node3D),
                (name: "sun", kind: Light(color: (1, 1, 1), intensity: 1, range: 0, shadow: {shadow}), rot: (-0.7071, 0, 0, 0.7071)),
                (name: "ground", kind: MeshInstance(mesh: "box"), scale: (20, 0.1, 20)),
                (name: "block", kind: MeshInstance(mesh: "box"), pos: (0, 3, 0), scale: (3, 0.5, 3)),
                {env}
            ])"#
            )
        };
        let lum = |c: &u32| ((c >> 16) & 255) + ((c >> 8) & 255) + (c & 255);
        let (off, w, _) = render_scene(&scene(false, ""), "sun-off");
        let (on, _, _) = render_scene(&scene(true, ""), "sun-on");
        // The block's shadow darkens part of the ground; nothing gets brighter.
        let darker = off.iter().zip(&on).filter(|(a, b)| lum(b) * 3 < lum(a) * 2).count();
        let brighter = off.iter().zip(&on).filter(|(a, b)| lum(b) > lum(a) + 3).count();
        assert!(darker > 100, "{darker} shadowed pixels");
        assert_eq!(brighter, 0);
        // The sky: the top corner (above the horizon, no geometry) is no
        // longer the clear color.
        let env = r#"(name: "env", kind: WorldEnvironment(sky: Gradient(top: (0, 0, 1), horizon: (0, 1, 0), ground: (1, 0, 0), sun_size: 0))),"#;
        let (sky, _, _) = render_scene(&scene(false, env), "sky");
        assert_eq!(off[0], 0x0020_2830, "clear color");
        assert_ne!(sky[0], off[0]);
        assert!(sky[0] & 0xff > 0 || (sky[0] >> 8) & 0xff > 0, "blue/green sky: {:06x}", sky[0]);
        assert_eq!(sky[w * 45 + 80], off[w * 45 + 80], "the ground in the middle is the same");
    }

    #[test]
    fn rigid_bodies_fall_while_the_game_runs_and_stop_when_paused() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-phys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node3D),
                (name: "floor", kind: StaticBody(), pos: (0, -0.5, 0)),
                (name: "floor_shape", parent: "floor", kind: CollisionShape(shape: Box(half: (10, 0.5, 10)))),
                (name: "ball", kind: RigidBody(), pos: (0, 3, 0)),
                (name: "ball_shape", parent: "ball", kind: CollisionShape(shape: Sphere(radius: 0.5))),
            ])"#,
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        assert_eq!(r.physics.counts(), (1, 1));
        let mut act = ActionState::default();
        let y = |r: &SceneRunner| r.tree.local(r.ids[3]).unwrap().pos.y;
        for _ in 0..20 {
            r.update(1.0 / 60.0, &mut act);
        }
        let falling = y(&r);
        assert!(falling < 3.0, "{falling}");
        r.paused = true;
        r.update(1.0 / 60.0, &mut act);
        assert_eq!(y(&r), falling, "paused: no physics");
        r.paused = false;
        for _ in 0..240 {
            r.update(1.0 / 60.0, &mut act);
        }
        assert!((y(&r) - 0.5).abs() < 0.06, "{}", y(&r));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every physics feature at once, run twice from the same files: the
    /// node transforms and the script output must be bit-for-bit equal.
    #[test]
    fn physics_scene_is_deterministic() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-det-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("scripts")).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node3D),
                (name: "floor", kind: StaticBody(friction: 0.8), pos: (0, -0.5, 0)),
                (name: "floor_shape", parent: "floor", kind: CollisionShape(shape: Box(half: (30, 0.5, 30)))),
                (name: "wall", kind: StaticBody(), pos: (12, 2, 0)),
                (name: "wall_shape", parent: "wall", kind: CollisionShape(shape: Box(half: (0.5, 2, 10)))),
                (name: "hero", kind: KinematicBody(), pos: (-4, 0.5, 0), data: Script(file: "scripts/hero.rail")),
                (name: "hero_shape", parent: "hero", kind: CollisionShape(shape: Capsule(radius: 0.4, height: 1))),
                (name: "crate1", kind: RigidBody(mass: 3, bounce: 0.2), pos: (-2, 4, 0.2)),
                (name: "crate1_shape", parent: "crate1", kind: CollisionShape(shape: Box(half: (0.5, 0.5, 0.5)))),
                (name: "crate2", kind: RigidBody(mass: 1), pos: (0, 6, -0.3)),
                (name: "crate2_shape", parent: "crate2", kind: CollisionShape(shape: Box(half: (0.4, 0.4, 0.4)))),
                (name: "ball", kind: RigidBody(bounce: 0.7), pos: (3, 8, 0)),
                (name: "ball_shape", parent: "ball", kind: CollisionShape(shape: Sphere(radius: 0.3))),
                (name: "lamp", kind: RigidBody(), pos: (6, 4, 0)),
                (name: "lamp_shape", parent: "lamp", kind: CollisionShape(shape: Sphere(radius: 0.2))),
                (name: "rope", parent: "lamp", kind: Joint(joint: Distance), pos: (1, 2, 0)),
                (name: "goal", kind: Area(half: (1, 2, 2), mask: 1), pos: (8, 1, 0)),
                (name: "box2d", kind: RigidBody2D(bounce: 0.3), pos: (200, 0, 0)),
                (name: "box2d_shape", parent: "box2d", kind: CollisionShape2D(shape: Box(half: (10, 10, 0)))),
                (name: "ground2d", kind: StaticBody2D(), pos: (200, 400, 0)),
                (name: "ground2d_shape", parent: "ground2d", kind: CollisionShape2D(shape: Box(half: (300, 10, 0)))),
            ])"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("scripts/hero.rail"),
            "var vel := Vec3(3, 0, 0)\nfunc ready():\n    get_node(\"../goal\").connect(\"body_entered\", self, \"_on_goal\")\nfunc _on_goal(body):\n    print(\"goal \" + body.name)\nfunc update(delta):\n    vel.y -= 9.8 * delta\n    vel = move_and_slide(vel)\n    if is_on_floor() and vel.x < 0.1:\n        vel.x = -3\n",
        )
        .unwrap();
        let run = || {
            let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
            let mut act = ActionState::default();
            for _ in 0..600 {
                r.update(1.0 / 60.0, &mut act);
            }
            assert!(r.last_error.is_none(), "{:?}", r.last_error);
            let poses: Vec<[u32; 7]> = r
                .ids
                .iter()
                .map(|&n| {
                    let t = r.tree.local(n).unwrap();
                    [t.pos.x.to_bits(), t.pos.y.to_bits(), t.pos.z.to_bits(), t.rot.x.to_bits(), t.rot.y.to_bits(), t.rot.z.to_bits(), t.rot.w.to_bits()]
                })
                .collect();
            (poses, r.scripts.log.clone(), r.physics.steps)
        };
        let (a, log_a, steps) = run();
        let (b, log_b, _) = run();
        assert_eq!(steps, 600);
        assert_eq!(a, b, "same files, same frames: same result");
        assert_eq!(log_a, log_b);
        assert!(log_a.iter().any(|l| l.contains("goal hero")), "the hero reached the goal: {log_a:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn game_uses_the_scenes_directional_light() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-sun-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let scene = |sun: &str| {
            format!(
                r#"Scene(name: "main", resources: {{"box": Cuboid(half: (1, 1, 1), color: (0.8, 0.3, 0.2))}},
                nodes: [
                    (name: "root", kind: Node3D),
                    (name: "cam", kind: Camera(fov: 1, near: 0.1, far: 100, current: true), pos: (0, 2, 10)),
                    (name: "a", kind: MeshInstance(mesh: "box")),
                    {sun}
                ])"#
            )
        };
        // No rotation: the light shines along -Z, so it comes from +Z.
        std::fs::write(dir.join("main.rscn"), scene(r#"(name: "sun", kind: Light(color: (1, 0, 0), intensity: 1, range: 0)),"#)).unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut eng = Engine::new(QualityTier::Low, Some(0), Some((160, 90)));
        r.render_into(&mut eng);
        assert!((eng.r.light_dir - Vec3::new(0.0, 0.0, 1.0)).length() < 1e-4, "{:?}", eng.r.light_dir);
        assert!((eng.r.light_color - Vec3::new(rail_scene::SUN_SCALE, 0.0, 0.0)).length() < 1e-4);
        // Without a sun the default light comes back.
        std::fs::write(dir.join("main.rscn"), scene("")).unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        r.render_into(&mut eng);
        assert!((eng.r.light_dir - DEFAULT_LIGHT_DIR.normalize()).length() < 1e-4);
        assert_eq!(eng.r.light_color, Vec3::splat(DEFAULT_LIGHT));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A two-bone glTF (root, tip 1 m up) skinning one triangle.
    fn skinned_gltf() -> String {
        skinned_gltf_with(false)
    }

    /// `skinned_gltf`, optionally with a 1 s clip "Idle" turning the tip 90° about Y.
    fn skinned_gltf_with(clip: bool) -> String {
        let mut bytes: Vec<u8> = Vec::new();
        let mut views = Vec::new();
        let mut accs = Vec::new();
        let mut add = |data: Vec<u8>, count: usize, ty: &str, ct: u32| {
            while bytes.len() % 4 != 0 {
                bytes.push(0);
            }
            views.push(format!(r#"{{"buffer":0,"byteOffset":{},"byteLength":{}}}"#, bytes.len(), data.len()));
            bytes.extend_from_slice(&data);
            accs.push(format!(r#"{{"bufferView":{},"componentType":{ct},"count":{count},"type":"{ty}"}}"#, views.len() - 1));
        };
        let f = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        add(f(&[1.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 2.0, 0.0]), 3, "VEC3", 5126);
        add(vec![0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0], 3, "VEC4", 5121);
        add(f(&[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]), 3, "VEC4", 5126);
        let mut ibm = Vec::new();
        for m in [Mat4::IDENTITY, Mat4::translation(Vec3::new(0.0, -1.0, 0.0))] {
            for c in m.cols {
                ibm.extend_from_slice(&[c.x, c.y, c.z, c.w]);
            }
        }
        add(f(&ibm), 2, "MAT4", 5126);
        let h = std::f32::consts::FRAC_1_SQRT_2;
        if clip {
            add(f(&[0.0, 1.0]), 2, "SCALAR", 5126);
            add(f(&[0.0, 0.0, 0.0, 1.0, 0.0, h, 0.0, h]), 2, "VEC4", 5126);
        }
        let animations = if clip { r#","animations":[{"name":"Idle","channels":[{"sampler":0,"target":{"node":1,"path":"rotation"}}],"samplers":[{"input":4,"output":5}]}]"# } else { "" };
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut b64 = String::new();
        for c in bytes.chunks(3) {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            for k in 0..4 {
                b64.push(if k <= c.len() { T[(n >> (18 - 6 * k) & 63) as usize] as char } else { '=' });
            }
        }
        format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0,2]}}],
            "nodes":[{{"name":"root","children":[1]}},{{"name":"tip","translation":[0,1,0]}},{{"mesh":0,"skin":0}}],
            "skins":[{{"joints":[0,1],"inverseBindMatrices":3}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"JOINTS_0":1,"WEIGHTS_0":2}}}}]}}],
            "buffers":[{{"uri":"data:application/octet-stream;base64,{b64}","byteLength":{}}}],
            "bufferViews":[{}],"accessors":[{}]{animations}}}"#,
            bytes.len(),
            views.join(","),
            accs.join(",")
        )
    }

    #[test]
    fn play_at_leaves_one_shot_copies_where_they_started() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-playat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let snd = rail_assets::Sound { rate: 22050, channels: 1, samples: (0..2205).map(|i| (i as f32 * 0.3).sin() * 0.5).collect() };
        std::fs::write(dir.join("hit.wav"), rail_assets::wav::encode_pcm16(&snd)).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node3D, data: Script(file: "main.rail")),
                (name: "cam", kind: Camera(fov: 1.0, near: 0.1, far: 100, current: true)),
                (name: "hit", kind: AudioSource3D(stream: "hit.wav", unit_size: 2)),
            ])"#,
        )
        .unwrap();
        std::fs::write(dir.join("main.rail"), "var go := false\nfunc update(delta):\n    if go:\n        $hit.play()\n        $hit.play_at(Vec3(5, 0, 0))\n        $hit.play_at(Vec3(-5, 0, 0))\n        go = false\n").unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        r.update(1.0 / 60.0, &mut act);
        let root = r.tree.find_path("root").unwrap();
        r.scripts.set_v2_var(root, "go", rail_script::v2::Val::Bool(true));
        r.update(1.0 / 60.0, &mut act);
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        let voices = |r: &SceneRunner| r.audio.mixer.lock().unwrap().voice_count();
        assert_eq!(voices(&r), 3, "play() and two copies, none stopping another");
        // The node's own playing list holds only play().
        assert_eq!(r.audio.playing().len(), 1);
        // A tenth of a second later they are done and forgotten.
        let mut out = vec![0.0f32; 48000];
        r.audio.mixer.lock().unwrap().render(&mut out);
        r.update(1.0 / 60.0, &mut act);
        assert_eq!(voices(&r), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scripts_turn_and_scale_bones_and_switch_cameras() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-bonepose-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hero.gltf"), skinned_gltf()).unwrap();
        // The tip bone stands 1 m above the root bone.
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", resources: {"hero.gltf": Gltf("hero.gltf")}, nodes: [
                (name: "root", kind: Node3D, data: Script(file: "main.rail")),
                (name: "hero", kind: MeshInstance(mesh: "hero.gltf")),
                (name: "tip", parent: "hero", kind: BoneAttachment(bone: "tip")),
                (name: "a", kind: Camera(fov: 1.0, near: 0.1, far: 100, current: true)),
                (name: "b", kind: Camera(fov: 1.0, near: 0.1, far: 100, current: false)),
            ])"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("main.rail"),
            "var cmd := \"\"\nvar fov := 0.0\nfunc update(delta):\n    if cmd == \"turn\":\n        $hero.set_bone_rotation(\"root\", Vec3(0, 0, deg_to_rad(90)))\n        $b.fov = 75\n        $b.near = 0.03\n        $b.current = true\n        fov = $b.fov\n    elif cmd == \"back\":\n        $hero.set_bone_rotation(\"root\", Vec3(0, 0, 0))\n        $hero.set_bone_scale(\"tip\", 0.5)\n        $a.make_current()\n    cmd = \"\"\n",
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        let tip = |r: &SceneRunner| r.tree.global(r.tree.find_path("root/hero/tip").unwrap()).unwrap();
        let cam = |r: &SceneRunner, name: &str| match r.tree.get(r.tree.find_path(&format!("root/{name}")).unwrap()).unwrap().kind {
            NodeKind::Camera { fov, near, current, .. } => (fov, near, current),
            _ => unreachable!(),
        };
        r.update(1.0 / 60.0, &mut act);
        let up = tip(&r).transform_point(Vec3::ZERO);
        assert!((up - Vec3::new(0.0, 1.0, 0.0)).length() < 1e-3, "{up:?}");
        let root = r.tree.find_path("root").unwrap();
        r.scripts.set_v2_var(root, "cmd", rail_script::v2::Val::str("turn"));
        r.update(1.0 / 60.0, &mut act);
        r.update(1.0 / 60.0, &mut act);
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        // Turned 90° about z: the tip lies over to -x, frame after frame
        // (the turn is added to the pose once per frame, not piled up).
        let p = tip(&r).transform_point(Vec3::ZERO);
        assert!((p - Vec3::new(-1.0, 0.0, 0.0)).length() < 1e-3, "{p:?}");
        let (fov, near, cur) = cam(&r, "b");
        assert!((fov.to_degrees() - 75.0).abs() < 1e-3 && (near - 0.03).abs() < 1e-6 && cur);
        assert!(!cam(&r, "a").2, "only one camera is current");
        assert!(matches!(r.scripts.v2_var(root, "fov"), Some(rail_script::v2::Val::Float(f)) if (f - 75.0).abs() < 1e-3), "fov reads back in degrees");
        r.scripts.set_v2_var(root, "cmd", rail_script::v2::Val::str("back"));
        r.update(1.0 / 60.0, &mut act);
        r.update(1.0 / 60.0, &mut act);
        let p = tip(&r);
        assert!((p.transform_point(Vec3::ZERO) - Vec3::new(0.0, 1.0, 0.0)).length() < 1e-3, "back up");
        assert!((p.transform_vector(Vec3::X).length() - 0.5).abs() < 1e-3, "the tip at half size");
        assert!(cam(&r, "a").2 && !cam(&r, "b").2);
    }

    #[test]
    fn plugins_read_watched_bone_poses_and_scale_bones_by_index() {
        use rail_script::v2::api::Request;
        let dir = std::env::temp_dir().join(format!("rail-runtime-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hero.gltf"), skinned_gltf()).unwrap();
        // Two models (one watched), 2 m up, a floor, a ragdoll on the first.
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", resources: {"hero.gltf": Gltf("hero.gltf")}, nodes: [
                (name: "root", kind: Node3D),
                (name: "floor", kind: StaticBody),
                (name: "shape", parent: "floor", kind: CollisionShape(shape: Box(half: (10, 0.5, 10))), pos: (0, -0.5, 0)),
                (name: "hero", kind: MeshInstance(mesh: "hero.gltf"), pos: (0, 2, 0)),
                (name: "rag", parent: "hero", kind: Ragdoll3D(mass: 10)),
                (name: "tip", parent: "hero", kind: BoneAttachment(bone: "tip")),
                (name: "other", kind: MeshInstance(mesh: "hero.gltf"), pos: (3, 0, 0)),
            ])"#,
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        let hero = r.tree.find_path("root/hero").unwrap();
        let other = r.tree.find_path("root/other").unwrap();
        let tip_node = r.tree.find_path("root/hero/tip").unwrap();
        assert!(r.scripts.bus.bone_pose(hero).is_none(), "not watched: nothing");
        r.scripts.bus.bones.watch(hero);
        r.update(1.0 / 60.0, &mut act);
        let tip = r.scripts.bus.bones.index(hero, "tip").expect("names are in") as usize;
        let pose = r.scripts.bus.bone_pose(hero).expect("watched: a pose");
        assert_eq!(pose.len(), 2);
        let at = pose[tip].transform_point(Vec3::ZERO);
        assert!((at - Vec3::new(0.0, 3.0, 0.0)).length() < 1e-3, "world space: {at:?}");
        assert!(r.scripts.bus.bone_pose(other).is_none(), "the other model costs nothing");
        // By index: the same as by name.
        r.scripts.bus.requests.push(Request::BoneScaleIndex(hero, tip as u16, Vec3::splat(0.5)));
        r.update(1.0 / 60.0, &mut act);
        r.update(1.0 / 60.0, &mut act);
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        let pose = r.scripts.bus.bone_pose(hero).unwrap();
        assert!((pose[tip].transform_vector(Vec3::X).length() - 0.5).abs() < 1e-3, "half size");
        r.scripts.bus.requests.push(Request::BoneScaleIndex(hero, 9, Vec3::ONE));
        r.update(1.0 / 60.0, &mut act);
        assert!(r.last_error.as_deref().is_some_and(|e| e.contains("no bone 9")), "{:?}", r.last_error);
        r.last_error = None;
        // A ragdoll: the pose follows the falling bones.
        let rag = r.tree.find_path("root/hero/rag").unwrap();
        r.scripts.bus.requests.push(Request::Ragdoll(rag, true));
        for _ in 0..90 {
            r.update(1.0 / 60.0, &mut act);
        }
        let pose = r.scripts.bus.bone_pose(hero).unwrap();
        let fell = pose[tip].transform_point(Vec3::ZERO);
        assert!(fell.y < 2.5, "the tip fell: {fell:?}");
        let attached = r.tree.global(tip_node).unwrap().transform_point(Vec3::ZERO);
        assert!((fell - attached).length() < 1e-3, "{fell:?} {attached:?}");
        r.scripts.bus.bones.unwatch(hero);
        assert!(r.scripts.bus.bone_pose(hero).is_none());
    }

    #[test]
    fn a_bone_part_splits_off_as_a_falling_body() {
        use rail_script::v2::api::Request;
        let dir = std::env::temp_dir().join(format!("rail-runtime-detach-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hero.gltf"), skinned_gltf()).unwrap();
        // The model's one triangle: a corner on the root bone, two on the tip.
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", resources: {"hero.gltf": Gltf("hero.gltf")}, nodes: [
                (name: "root", kind: Node3D),
                (name: "hero", kind: MeshInstance(mesh: "hero.gltf"), pos: (0, 5, 0)),
                (name: "tip", parent: "hero", kind: BoneAttachment(bone: "tip")),
            ])"#,
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        let hero = r.tree.find_path("root/hero").unwrap();
        r.update(1.0 / 60.0, &mut act);
        let before = r.tree.len();
        // The tip moves no whole triangle: nothing to split off.
        r.scripts.bus.requests.push(Request::DetachBonePart { mesh: hero, bone: 1, impulse: Vec3::ZERO, mass: 2.0, layer: 1, mask: 1 });
        r.update(1.0 / 60.0, &mut act);
        assert!(r.last_error.take().is_some_and(|e| e.contains("no part")));
        assert_eq!(r.tree.len(), before);
        // The root moves all of it: it splits off, pushed sideways, and falls.
        r.scripts.bus.requests.push(Request::DetachBonePart { mesh: hero, bone: 0, impulse: Vec3::new(4.0, 0.0, 0.0), mass: 2.0, layer: 1, mask: 1 });
        r.update(1.0 / 60.0, &mut act);
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        assert_eq!(r.scripts.bus.detached.len(), 1);
        let (model, bone, body) = r.scripts.bus.detached[0];
        assert_eq!((model, bone), (hero, 0));
        assert_eq!(r.tree.len(), before + 3, "a body, its box and its mesh");
        assert!(matches!(r.tree.get(body).unwrap().kind, NodeKind::RigidBody { body: b } if b.mass == 2.0));
        let shape = r.tree.find_path("root/hero_part0/Shape").expect("the box");
        assert!(matches!(r.tree.get(shape).unwrap().kind, NodeKind::CollisionShape { shape: rail_scene::Shape::Box { half }, .. } if half.y > 0.9));
        let mesh = r.tree.find_path("root/hero_part0/Mesh").unwrap();
        let NodeKind::MeshInstance { mesh: h, .. } = r.tree.get(mesh).unwrap().kind else { panic!() };
        assert_eq!(r.meshes.get(h).unwrap().indices.len(), 3);
        // Where the triangle was: its box middle at (0.5, 6, 0) in the world.
        let at = r.tree.global(body).unwrap().transform_point(Vec3::ZERO);
        assert!((at - Vec3::new(0.5, 6.0, 0.0)).length() < 0.1, "{at:?}");
        // The model hides it: the tip bone shrinks to nothing.
        let tip = r.tree.global(r.tree.find_path("root/hero/tip").unwrap()).unwrap();
        assert!(tip.transform_vector(Vec3::X).length() < 1e-3);
        r.update(1.0 / 60.0, &mut act);
        assert!(r.scripts.bus.detached.is_empty(), "listed for one frame");
        for _ in 0..30 {
            r.update(1.0 / 60.0, &mut act);
        }
        let now = r.tree.global(body).unwrap().transform_point(Vec3::ZERO);
        assert!(now.y < at.y - 0.5 && now.x > at.x + 0.5, "it fell and flew: {now:?}");
    }

    #[test]
    fn a_ragdoll_falls_and_gives_the_bones_back() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-ragdoll-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hero.gltf"), skinned_gltf()).unwrap();
        // The model stands 2 m up, leaning 30°; its tip bone 1 m above its root.
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", resources: {"hero.gltf": Gltf("hero.gltf")}, nodes: [
                (name: "root", kind: Node3D, data: Script(file: "main.rail")),
                (name: "floor", kind: StaticBody),
                (name: "shape", parent: "floor", kind: CollisionShape(shape: Box(half: (10, 0.5, 10))), pos: (0, -0.5, 0)),
                (name: "hero", kind: MeshInstance(mesh: "hero.gltf"), pos: (0, 2, 0), rot: (0, 0, 0.2588, 0.9659)),
                (name: "rag", parent: "hero", kind: Ragdoll3D(mass: 10)),
                (name: "tip", parent: "hero", kind: BoneAttachment(bone: "tip")),
                (name: "loose", kind: Ragdoll3D),
            ])"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("main.rail"),
            "var on := false\nvar cmd := \"\"\nfunc ready():\n    $hero/rag.start_simulation()\n    $hero/rag.apply_impulse(Vec3(5, 0, 0))\n    on = $hero/rag.is_simulating()\nfunc update(delta):\n    if cmd == \"stop\":\n        $hero/rag.stop_simulation()\n        on = $hero/rag.is_simulating()\n    elif cmd == \"bad\":\n        $loose.start_simulation()\n    cmd = \"\"\n",
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        let tip_y = |r: &SceneRunner| r.tree.global(r.tree.find_path("root/hero/tip").unwrap()).unwrap().transform_point(Vec3::ZERO).y;
        let ragdoll_bodies = |r: &SceneRunner| r.physics.world.bodies().filter(|(_, b)| b.layer == ragdoll::RAGDOLL_LAYER).count();
        for _ in 0..120 {
            r.update(1.0 / 60.0, &mut act);
        }
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        let root = r.tree.find_path("root").unwrap();
        assert_eq!(format!("{:?}", r.scripts.v2_var(root, "on")), "Some(Bool(true))");
        assert_eq!(ragdoll_bodies(&r), 2, "a capsule for root, a ball for the tip");
        // It fell: the tip is down near the floor, not 3 m up, and lies still.
        let y = tip_y(&r);
        assert!(y < 0.8 && y > -0.2, "{y}");
        r.update(1.0 / 60.0, &mut act);
        assert!((tip_y(&r) - y).abs() < 0.05);
        // Stopped: the bodies are gone.
        r.scripts.set_v2_var(root, "cmd", rail_script::v2::Val::str("stop"));
        r.update(1.0 / 60.0, &mut act);
        r.update(1.0 / 60.0, &mut act);
        assert_eq!(ragdoll_bodies(&r), 0);
        assert_eq!(format!("{:?}", r.scripts.v2_var(root, "on")), "Some(Bool(false))");
        // Not under a skinned model: a clear error.
        r.scripts.set_v2_var(root, "cmd", rail_script::v2::Val::str("bad"));
        r.update(1.0 / 60.0, &mut act);
        r.update(1.0 / 60.0, &mut act);
        assert!(r.last_error.as_deref().is_some_and(|e| e.contains("Ragdoll3D")), "{:?}", r.last_error);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_animator_plays_the_clips_of_its_models_file() {
        use rail_scene::NodeKind;
        let dir = std::env::temp_dir().join(format!("rail-runtime-glbclip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hero.gltf"), skinned_gltf_with(true)).unwrap();
        // What dropping the model in the editor makes: the mesh, and an
        // Animator under it that plays the file's own clips.
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", resources: {"hero.gltf": Gltf("hero.gltf")}, nodes: [
                (name: "root", kind: Node3D),
                (name: "hero", kind: MeshInstance(mesh: "hero.gltf")),
                (name: "Animator", parent: "hero", kind: Animator(animations: ["hero.gltf"], autoplay: "Idle")),
            ])"#,
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let hero = r.tree.find_path("root/hero").unwrap();
        assert!(r.tree.find_path("root/hero/Animator").is_some());
        let mut act = ActionState::default();
        // Half way through the 1 s clip: the tip has turned 45°.
        for _ in 0..30 {
            r.update(1.0 / 60.0, &mut act);
        }
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        let NodeKind::MeshInstance { mesh, .. } = r.tree.get(hero).unwrap().kind else { panic!() };
        let v = r.meshes.get(mesh).unwrap().vertices[1].pos;
        let h = std::f32::consts::FRAC_1_SQRT_2;
        assert!((v - Vec3::new(h, 2.0, -h)).length() < 0.05, "the tip turned with the file's clip: {v:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clips_of_one_model_play_on_another_skeleton() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-retarget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hero.gltf"), skinned_gltf_with(true)).unwrap();
        // Another model: other bone names (case), a longer tip bone whose
        // own axes are turned 90° about z in its rest pose.
        let bot = skinned_gltf()
            .replace(r#"{"name":"root","children":[1]},{"name":"tip","translation":[0,1,0]}"#, r#"{"name":"Root","children":[1]},{"name":"TIP","translation":[0,2,0],"rotation":[0,0,0.70710678,0.70710678]}"#);
        assert!(bot.contains("TIP"));
        std::fs::write(dir.join("bot.gltf"), bot).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", resources: {"bot.gltf": Gltf("bot.gltf"), "hero.gltf": Gltf("hero.gltf")}, nodes: [
                (name: "root", kind: Node3D),
                (name: "bot", kind: MeshInstance(mesh: "bot.gltf")),
                (name: "Animator", parent: "bot", kind: Animator(animations: ["hero.gltf"], autoplay: "Idle")),
                (name: "At", parent: "bot", kind: BoneAttachment(bone: "TIP")),
            ])"#,
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        for _ in 0..30 {
            r.update(1.0 / 60.0, &mut act);
        }
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        let g = r.tree.global(r.tree.find_path("root/bot/At").unwrap()).unwrap();
        // Half way: the hero's tip has turned 45° about y in the world; the
        // bot's tip turns the same way from its own rest pose.
        let want = rail_math::Quat::from_axis_angle(Vec3::Y, std::f32::consts::FRAC_PI_4) * rail_math::Quat::from_axis_angle(Vec3::Z, std::f32::consts::FRAC_PI_2);
        let got = rail_render::anim::rotation_of(&g);
        assert!(got.dot(want).abs() > 0.999, "{got:?} vs {want:?}");
        assert!((g.transform_point(Vec3::ZERO) - Vec3::new(0.0, 2.0, 0.0)).length() < 1e-3, "the bot keeps its own bone length");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn baked_light_is_loaded_and_drawn_for_static_meshes() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-lightmap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("level.rscn"),
            r#"Scene(name: "level", resources: {"floor": Cuboid(half: (3, 0.1, 3), color: (0.6, 0.6, 0.6)), "box": Cuboid(half: (0.5, 0.5, 0.5), color: (0.8, 0.3, 0.2))}, nodes: [
                (name: "Main", kind: Node3D),
                (name: "Sun", kind: Light(color: (1, 1, 1), intensity: 1, range: 0, shadow: true), rot: (-0.5, 0.3, 0.1, 0.8)),
                (name: "Floor", kind: MeshInstance(mesh: "floor")),
                (name: "Box", kind: MeshInstance(mesh: "box"), pos: (0, 0.6, 0)),
                (name: "Body", kind: RigidBody(), pos: (2, 2, 0)),
                (name: "Ball", parent: "Body", kind: MeshInstance(mesh: "box")),
                (name: "LightmapGI", kind: LightmapGI(texel_size: 0.2, bounces: 1, quality: 0)),
            ])"#,
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("level.rscn"), &dir, |_| {}).unwrap();
        assert!(r.lightmaps.is_empty(), "not baked yet");
        assert!(r.scripts.log.iter().any(|l| l.contains("not baked")), "{:?}", r.scripts.log);
        // Bake as the editor does, then load again.
        let meshes = rail_scene::lightmap::bake_meshes(&r.tree, r.tree.root(), &r.meshes, Some(r.lib.materials()), &|_| true);
        assert_eq!(meshes.iter().map(|m| m.path.as_str()).collect::<Vec<_>>(), vec!["Main/Floor", "Main/Box"], "the body's mesh moves: not baked");
        let light = rail_scene::lightmap::scene_light(&r.tree, r.lib.texture_store());
        let b = rail_scene::lightmap::bake(&meshes, r.lib.texture_store(), &light, rail_scene::lightmap::LightmapSettings { texel: 0.2, bounces: 1, quality: 0 }, &Default::default()).unwrap();
        rail_scene::lightmap::save(&rail_scene::lightmap::lightmap_dir(&dir.join("level.rscn")), &b).unwrap();
        r.reload().unwrap();
        assert_eq!(r.lightmaps.len(), 2);
        let mut eng = Engine::new(QualityTier::Low, Some(0), Some((160, 90)));
        r.render_into(&mut eng);
        let baked = r.list.cmds().iter().filter(|c| matches!(c, rail_render::DrawCmd::Mesh { shading: rail_render::Shading::Baked, surface, .. } if surface.texture.is_some())).count();
        assert_eq!(baked, 2, "floor and box drawn with their lightmap");
        assert!(r.list.cmds().iter().any(|c| matches!(c, rail_render::DrawCmd::Mesh { shading: rail_render::Shading::Flat, surface, .. } if surface.ambient.is_some())), "the moving one lit by the light probes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skeleton_ik_puts_the_hand_on_its_target() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-ik-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // An arm: shoulder at the origin, elbow 1 up, hand 1 above that.
        let arm = skinned_gltf()
            .replace(r#"{"name":"root","children":[1]},{"name":"tip","translation":[0,1,0]},{"mesh":0,"skin":0}"#, r#"{"name":"root","children":[1]},{"name":"elbow","translation":[0,1,0],"children":[3]},{"mesh":0,"skin":0},{"name":"hand","translation":[0,1,0]}"#)
            .replace(r#""joints":[0,1],"inverseBindMatrices":3"#, r#""joints":[0,1,3]"#);
        assert!(arm.contains(r#""joints":[0,1,3]"#));
        std::fs::write(dir.join("arm.gltf"), arm).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", resources: {"arm.gltf": Gltf("arm.gltf")}, nodes: [
                (name: "root", kind: Node3D),
                (name: "arm", pos: (5, 0, 0), kind: MeshInstance(mesh: "arm.gltf")),
                (name: "IK", parent: "arm", kind: SkeletonIK3D(tip: "hand", target: "../../Grip", pole: "../../Bend")),
                (name: "HandAt", parent: "arm", kind: BoneAttachment(bone: "hand")),
                (name: "Grip", pos: (6.2, 1, 0), kind: Node3D),
                (name: "Bend", pos: (5, 1, -3), kind: Node3D),
            ])"#,
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        r.update(1.0 / 60.0, &mut act);
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        let at = |r: &SceneRunner, p: &str| r.tree.global(r.tree.find_path(p).unwrap()).unwrap().transform_point(Vec3::ZERO);
        let hand = at(&r, "root/arm/HandAt");
        assert!((hand - Vec3::new(6.2, 1.0, 0.0)).length() < 0.01, "the hand is on the grip: {hand:?}");
        // The mesh moved with the arm.
        let NodeKind::MeshInstance { mesh, .. } = r.tree.get(r.tree.find_path("root/arm").unwrap()).unwrap().kind else { panic!() };
        let v = r.meshes.get(mesh).unwrap().vertices[1].pos;
        assert!((v - Vec3::new(2.0, 1.0, 0.0)).length() > 0.3, "the skin follows the turned elbow: {v:?}");
        // Move the grip: the hand follows next frame.
        let g = r.tree.find_path("root/Grip").unwrap();
        r.tree.set_local(g, rail_scene::Transform::from_pos(Vec3::new(5.0, 1.5, 1.0)));
        r.update(1.0 / 60.0, &mut act);
        let hand = at(&r, "root/arm/HandAt");
        assert!((hand - Vec3::new(5.0, 1.5, 1.0)).length() < 0.01, "{hand:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bone_attachments_follow_their_bone() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-boneatt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hero.gltf"), skinned_gltf_with(true)).unwrap();
        let scene = |anim: bool| {
            format!(
                r#"Scene(name: "main", resources: {{"hero.gltf": Gltf("hero.gltf")}}, nodes: [
                (name: "root", kind: Node3D),
                (name: "hero", kind: MeshInstance(mesh: "hero.gltf")),
                {}
                (name: "Hand", parent: "hero", kind: BoneAttachment(bone: "tip")),
                (name: "sword", parent: "hero/Hand", pos: (1, 0, 0), kind: Node3D),
            ])"#,
                if anim { r#"(name: "Animator", parent: "hero", kind: Animator(animations: ["hero.gltf"], autoplay: "Idle")),"# } else { "" }
            )
        };
        let sword_at = |r: &SceneRunner| {
            let id = r.tree.find_path("root/hero/Hand/sword").unwrap();
            r.tree.get(id).unwrap().global().transform_point(Vec3::ZERO)
        };
        let mut act = ActionState::default();
        // No animation: the bone's rest place (tip 1 m up).
        std::fs::write(dir.join("still.rscn"), scene(false)).unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("still.rscn"), &dir, |_| {}).unwrap();
        r.update(1.0 / 60.0, &mut act);
        assert!((sword_at(&r) - Vec3::new(1.0, 1.0, 0.0)).length() < 1e-4, "{:?}", sword_at(&r));
        // Playing: the tip turns 45° about Y in half a second, the sword with it.
        std::fs::write(dir.join("main.rscn"), scene(true)).unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        for _ in 0..30 {
            r.update(1.0 / 60.0, &mut act);
        }
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        let h = std::f32::consts::FRAC_1_SQRT_2;
        assert!((sword_at(&r) - Vec3::new(h, 1.0, -h)).length() < 0.03, "{:?}", sword_at(&r));
        // Saved and read back.
        let text = SceneDoc::load(&dir.join("main.rscn").to_string_lossy(), &mut r.lib.bind(&mut r.meshes)).unwrap().to_ron(&r.lib.bind(&mut r.meshes));
        assert!(text.contains(r#"BoneAttachment(bone: "tip")"#), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scripts_seek_and_speed_up_animations() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-seek-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("slide.ranim"), r#"Animation(length: 2, tracks: [Track(target: "box", prop: Position, keys: [(0, (0, 0, 0)), (2, (4, 0, 0))])])"#).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node3D, data: Script(file: "root.rail")),
                (name: "box", kind: Node3D),
                (name: "anim", kind: Animator(animations: ["slide.ranim"], autoplay: "slide")),
            ])"#,
        )
        .unwrap();
        // Frame by frame: report, then act at fixed frames.
        std::fs::write(
            dir.join("root.rail"),
            "var f := 0\nfunc update(delta):\n    f += 1\n    var a = get_node(\"anim\")\n    if f == 31:\n        print(\"at \" + str(a.get_position()) + \" of \" + str(a.get_length()))\n        a.seek(1.5)\n        a.set_speed(2)\n    if f == 33:\n        print(\"speed \" + str(a.get_speed()) + \" at \" + str(a.get_position()))\n",
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        for _ in 0..33 {
            r.update(1.0 / 60.0, &mut act);
        }
        assert!(r.last_error.is_none(), "{:?} {:?}", r.last_error, r.scripts.log);
        let num = |line: &str, word: &str| -> f32 { line.split(word).nth(1).unwrap().split_whitespace().next().unwrap().parse().unwrap() };
        let at = r.scripts.log.iter().find(|l| l.contains("at ") && l.contains(" of ")).unwrap_or_else(|| panic!("{:?}", r.scripts.log)).clone();
        assert!((num(&at, "at ") - 0.5).abs() < 0.05, "{at}");
        assert!((num(&at, "of ") - 2.0).abs() < 1e-4, "{at}");
        let sp = r.scripts.log.iter().find(|l| l.contains("speed ")).unwrap_or_else(|| panic!("{:?}", r.scripts.log)).clone();
        assert!((num(&sp, "speed ") - 2.0).abs() < 1e-4, "{sp}");
        // Seeked to 1.5, then a frame at double speed.
        let pos = num(&sp, "at ");
        assert!(pos > 1.5 && pos < 1.6, "{sp}");
        let b = r.tree.find_path("root/box").unwrap();
        let x = r.tree.local(b).unwrap().pos.x;
        assert!(x > 3.0 && x < 3.3, "the box went with the seek: {x}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tree_layers_know_the_models_skeleton() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-layer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hero.gltf"), skinned_gltf()).unwrap();
        // Bare bone names, as in .glb clips: bones of the tree's parent.
        std::fs::write(dir.join("rest.ranim"), r#"Animation(length: 1, loop: true, tracks: [Track(target: "tip", prop: RotationDegrees, keys: [(0, (0, 0, 0))])])"#).unwrap();
        std::fs::write(dir.join("turn.ranim"), r#"Animation(length: 1, loop: true, tracks: [Track(target: "tip", prop: RotationDegrees, keys: [(0, (0, 90, 0))])])"#).unwrap();
        // The layer lists "root": "tip" is below it, so it is covered.
        std::fs::write(
            dir.join("body.rtree"),
            r#"AnimationTree(animations: ["rest.ranim", "turn.ranim"], root: Layer(param: "aim", bones: ["root"], base: Clip("rest"), layer: Clip("turn")))"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", resources: {"hero.gltf": Gltf("hero.gltf")}, nodes: [
                (name: "root", kind: Node3D),
                (name: "hero", kind: MeshInstance(mesh: "hero.gltf")),
                (name: "tree", parent: "hero", kind: AnimationTree(tree: "body.rtree")),
            ])"#,
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let hero = r.tree.find_path("root/hero").unwrap();
        let tree_node = r.tree.find_path("root/hero/tree").unwrap();
        let tip = |r: &SceneRunner| {
            let NodeKind::MeshInstance { mesh, .. } = r.tree.get(hero).unwrap().kind else { panic!() };
            r.meshes.get(mesh).unwrap().vertices[1].pos
        };
        let mut act = ActionState::default();
        r.update(1.0 / 60.0, &mut act);
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        assert!((tip(&r) - Vec3::new(1.0, 2.0, 0.0)).length() < 0.02, "aim 0: the base {:?}", tip(&r));
        r.anims.set_param(&r.tree, tree_node, "aim", 1.0).unwrap();
        r.update(1.0 / 60.0, &mut act);
        assert!((tip(&r) - Vec3::new(0.0, 2.0, -1.0)).length() < 0.02, "aim 1: the layer on the bone below root {:?}", tip(&r));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scripts_read_the_mouse_and_capture_it() {
        use rail_app::Scene;
        use rail_input::Key;
        let dir = std::env::temp_dir().join(format!("rail-runtime-mouse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rscn"), r#"Scene(name: "main", nodes: [(name: "head", kind: Node3D, data: Script(file: "look.rail"))])"#).unwrap();
        // Mouse look and WASD as a direction: the usual first-person script.
        std::fs::write(
            dir.join("look.rail"),
            "var yaw := 0.0\nfunc ready():\n    Input.set_mouse_mode(\"captured\")\nfunc update(delta):\n    yaw -= Input.get_mouse_motion().x * 0.01\n    rotation.y = yaw\n    var dir = Input.get_vector(\"move_left\", \"move_right\", \"move_forward\", \"move_back\")\n    position += Vec3(dir.x, 0, dir.y)\n    if Input.get_mouse_wheel() > 0:\n        print(\"wheel at \" + str(Input.get_mouse_position()) + \" axis \" + str(Input.get_axis(\"move_left\", \"move_right\")) + \" captured \" + str(Input.is_mouse_captured()))\n",
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let map = InputMap::default_pc();
        r.configure_input(&mut map.clone());
        let mut act = ActionState::default();
        let mut raw = rail_input::RawInput::default();
        r.update(1.0 / 60.0, &mut act);
        assert!(r.mouse_captured && r.wants_cursor_grab(), "ready() captured the cursor");
        // Mouse 50 px right, W and D held (forward-right), wheel up.
        raw.mouse_dx = 50.0;
        raw.mouse_x = 0.25;
        raw.mouse_y = 0.5;
        raw.wheel = 1.0;
        raw.set(Key::W, true);
        raw.set(Key::D, true);
        act.update(&map, &raw);
        r.update(1.0 / 60.0, &mut act);
        assert!(r.last_error.is_none(), "{:?} {:?}", r.last_error, r.scripts.log);
        let head = r.tree.find_path("head").unwrap();
        let t = r.tree.local(head).unwrap();
        let h = std::f32::consts::FRAC_1_SQRT_2;
        assert!((t.pos - Vec3::new(h, 0.0, -h)).length() < 1e-4, "diagonal moves are length 1: {:?}", t.pos);
        // 50 px × 0.01 = 0.5 radians to the right: forward (-Z) swings toward +X.
        let fwd = t.rot.rotate(Vec3::new(0.0, 0.0, -1.0));
        assert!((fwd - Vec3::new(0.5f32.sin(), 0.0, -(0.5f32.cos()))).length() < 1e-3, "turned by the mouse: {fwd:?}");
        let line = r.scripts.log.iter().find(|l| l.contains("wheel at")).unwrap_or_else(|| panic!("{:?}", r.scripts.log)).clone();
        assert!(line.contains("(320.0, 360.0)") && line.contains("axis 1.0") && line.contains("captured true"), "{line}");
        // A wrong mode is a clear error.
        std::fs::write(dir.join("look.rail"), "func ready():\n    Input.set_mouse_mode(\"hidden\")\n").unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        r.update(1.0 / 60.0, &mut ActionState::default());
        assert!(r.scripts.log.iter().chain(r.last_error.iter()).any(|l| l.contains("\"captured\"")), "{:?} {:?}", r.scripts.log, r.last_error);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn root_motion_moves_characters_and_stops_at_walls() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-root-motion-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // "rig" walks 2 m/s forward (+Z) with a bob; "rig2" turns 90° in a second.
        std::fs::write(dir.join("walk.ranim"), r#"Animation(length: 1, loop: true, tracks: [Track(target: "rig", prop: Position, keys: [(0, (0, 0, 0)), (0.5, (0, 0.1, 1)), (1, (0, 0, 2))])])"#).unwrap();
        std::fs::write(dir.join("turn.ranim"), r#"Animation(length: 1, tracks: [Track(target: "rig2", prop: RotationDegrees, keys: [(0, (0, 0, 0)), (1, (0, 90, 0))])])"#).unwrap();
        std::fs::write(dir.join("fall.rail"), "extends KinematicBody\n\nvar vel := Vec3(0, 0, 0)\n\nfunc update(delta: float):\n    vel.y -= 9.8 * delta\n    vel = move_and_slide(vel)\n    if get_root_motion().z > 0.0:\n        print(\"root \", is_on_floor())\n").unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node3D),
                (name: "ground", kind: StaticBody(), pos: (0, -0.5, 0)),
                (name: "ground_shape", parent: "ground", kind: CollisionShape(shape: Box(half: (20, 0.5, 20)))),
                (name: "wall", kind: StaticBody(), pos: (0, 1, 3)),
                (name: "wall_shape", parent: "wall", kind: CollisionShape(shape: Box(half: (2, 1, 0.25)))),
                (name: "hero", kind: KinematicBody(), pos: (0, 0.9, 0), data: Script(file: "fall.rail")),
                (name: "hero_shape", parent: "hero", kind: CollisionShape(shape: Capsule(radius: 0.3, height: 1.8))),
                (name: "model", parent: "hero", kind: Node3D),
                (name: "rig", parent: "hero/model", kind: Node3D),
                (name: "anim", parent: "hero/model", kind: Animator(animations: ["walk.ranim"], autoplay: "walk", root_motion: "rig")),
                (name: "spinner", kind: Node3D, pos: (10, 0, 0)),
                (name: "rig2", parent: "spinner", kind: Node3D),
                (name: "anim2", parent: "spinner", kind: Animator(animations: ["turn.ranim"], autoplay: "turn", root_motion: "rig2")),
            ])"#,
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        for _ in 0..60 {
            r.update(1.0 / 60.0, &mut act);
        }
        assert!(r.last_error.is_none() && r.scripts.errors.is_empty(), "{:?} {:?} {:?}", r.last_error, r.scripts.errors, r.scripts.log);
        let at = |r: &SceneRunner, i: usize| r.tree.local(r.ids[i]).unwrap();
        let hero = at(&r, 5).pos;
        assert!((hero.z - 2.0).abs() < 0.1 && (hero.y - 0.9).abs() < 0.02, "walked 2 m in a second, on the ground: {hero:?}");
        let rig = at(&r, 8).pos;
        assert!(rig.z.abs() < 1e-4 && rig.x.abs() < 1e-4, "the bone stays in place: {rig:?}");
        assert!(r.scripts.log.iter().any(|l| l.ends_with("root true")), "scripts read it, the floor is kept: {:?}", r.scripts.log.last());
        for _ in 0..120 {
            r.update(1.0 / 60.0, &mut act);
        }
        let hero = at(&r, 5).pos;
        assert!((hero.z - 2.45).abs() < 0.02, "stopped by the wall: {hero:?}");
        // Without a body, the model itself turns (90° over the clip) and stays put.
        let spin = at(&r, 10);
        let fwd = spin.rot.rotate(Vec3::Z);
        assert!((fwd - Vec3::X).length() < 0.02 && (spin.pos - Vec3::new(10.0, 0.0, 0.0)).length() < 1e-4, "{spin:?}");
        assert!(at(&r, 11).rot.rotate(Vec3::Z).dot(Vec3::Z) > 0.999, "the turning bone stays facing ahead");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn animators_move_nodes_bones_fire_events_and_fade() {
        use rail_scene::NodeKind;
        let dir = std::env::temp_dir().join(format!("rail-runtime-anim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("animations")).unwrap();
        std::fs::write(dir.join("hero.gltf"), skinned_gltf()).unwrap();
        std::fs::write(
            dir.join("animations/open.ranim"),
            r#"Animation(length: 2, tracks: [
                Track(target: "door", prop: Position, keys: [(0, (0, 0, 0)), (1, (0, 2, 0))]),
                Track(target: "sun", prop: Intensity, keys: [(0, 1), (2, 0)]),
                Track(target: "Hero:tip", prop: RotationDegrees, keys: [(0, (0, 0, 0)), (1, (0, 90, 0))]),
            ], events: [(time: 1.0, method: "on_opened")])"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("animations/blink.ranim"),
            r#"Animation(length: 0.5, loop: true, tracks: [
                Track(target: "door", prop: Position, keys: [(0, (5, 0, 0))]),
                Track(target: "door", prop: Visible, keys: [(0, true), (0.25, false)]),
            ])"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", resources: {"hero": Gltf("hero.gltf"), "box": Cuboid()}, nodes: [
                (name: "root", kind: Node3D, data: Script(file: "root.rail")),
                (name: "door", kind: MeshInstance(mesh: "box")),
                (name: "sun", kind: Light(color: (1, 1, 1), intensity: 1, range: 0)),
                (name: "Hero", kind: MeshInstance(mesh: "hero")),
                (name: "anim", kind: Animator(animations: ["animations/open.ranim", "animations/blink.ranim"], autoplay: "open")),
            ])"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("root.rail"),
            "func ready():\n    get_node(\"anim\").connect(\"animation_finished\", self, \"_done\")\nfunc _done(name):\n    print(\"finished \" + name)\n    get_node(\"anim\").play(\"blink\", 0.5)\nfunc on_opened():\n    print(\"opened, playing \" + get_node(\"anim\").current_animation())\n",
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        let door = r.tree.find_path("root/door").unwrap();
        let hero = r.tree.find_path("root/Hero").unwrap();
        let sun = r.tree.find_path("root/sun").unwrap();
        let NodeKind::MeshInstance { mesh: shared, .. } = r.tree.get(hero).unwrap().kind else { panic!() };
        let steps = |r: &mut SceneRunner, act: &mut ActionState, n: usize| {
            for _ in 0..n {
                r.update(1.0 / 60.0, act);
            }
        };
        steps(&mut r, &mut act, 30);
        assert!((r.tree.local(door).unwrap().pos.y - 1.0).abs() < 0.05, "half way up: {:?}", r.tree.local(door).unwrap().pos);
        let NodeKind::Light { intensity, .. } = r.tree.get(sun).unwrap().kind else { panic!() };
        assert!((intensity - 0.75).abs() < 0.02, "{intensity}");
        steps(&mut r, &mut act, 32);
        assert!(r.scripts.log.iter().any(|l| l.ends_with("opened, playing open")), "{:?} {:?}", r.scripts.log, r.last_error);
        // The skinned mesh got its own copy, bent by the tip's turn.
        let NodeKind::MeshInstance { mesh: own, .. } = r.tree.get(hero).unwrap().kind else { panic!() };
        assert_ne!(own, shared);
        let v = r.meshes.get(own).unwrap().vertices[1].pos;
        assert!((v - Vec3::new(0.0, 2.0, -1.0)).length() < 0.05, "{v:?}");
        assert_eq!(r.meshes.get(shared).unwrap().vertices[1].pos, Vec3::new(1.0, 2.0, 0.0), "the shared mesh is untouched");
        // End of "open" (2 s): finished signal, then a fade to "blink".
        steps(&mut r, &mut act, 72);
        assert!(r.scripts.log.iter().any(|l| l.ends_with("finished open")), "{:?} {:?}", r.scripts.log, r.last_error);
        steps(&mut r, &mut act, 12);
        let p = r.tree.local(door).unwrap().pos;
        assert!(p.x > 0.5 && p.x < 4.5 && p.y > 0.2 && p.y < 1.8, "fading between the two: {p:?}");
        steps(&mut r, &mut act, 60);
        assert_eq!(r.tree.local(door).unwrap().pos, Vec3::new(5.0, 0.0, 0.0));
        let mut seen = (false, false);
        for _ in 0..30 {
            r.update(1.0 / 60.0, &mut act);
            let v = r.tree.get(door).unwrap().visible;
            seen = (seen.0 || v, seen.1 || !v);
        }
        assert_eq!(seen, (true, true), "blink loops");
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        assert_eq!(r.scripts.bus.playing.len(), 1);
        // Unknown names are reported.
        let anim = r.tree.find_path("root/anim").unwrap();
        let e = r.anims.play(&r.tree, &r.lib, anim, "dance", 0.0).unwrap_err();
        assert!(e.contains("open, blink"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn animation_trees_blend_switch_and_take_script_orders() {
        use rail_scene::NodeKind;
        let dir = std::env::temp_dir().join(format!("rail-runtime-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("animations")).unwrap();
        let hold = |x: f32, len: f32, looping: bool| format!("Animation(length: {len}, loop: {looping}, tracks: [Track(target: \"body\", prop: Position, keys: [(0, ({x}, 0, 0))])])");
        std::fs::write(dir.join("animations/idle.ranim"), hold(0.0, 1.0, true)).unwrap();
        std::fs::write(dir.join("animations/walk.ranim"), hold(10.0, 1.0, true)).unwrap();
        std::fs::write(dir.join("animations/jump.ranim"), hold(50.0, 0.5, false)).unwrap();
        std::fs::write(
            dir.join("hero.rtree"),
            r#"AnimationTree(
                animations: ["animations/idle.ranim", "animations/walk.ranim", "animations/jump.ranim"],
                root: StateMachine(
                    start: "move",
                    states: {"move": Blend1D(param: "speed", points: [(0, Clip("idle")), (4, Clip("walk"))]), "jump": Clip("jump")},
                    transitions: [(from: "move", to: "jump", condition: "jumping"), (from: "jump", to: "move", at_end: true)],
                ),
            )"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node3D, data: Script(file: "root.rail")),
                (name: "body", kind: Node3D),
                (name: "tree", kind: AnimationTree(tree: "hero.rtree")),
            ])"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("root.rail"),
            "var t := 0.0\nfunc ready():\n    get_node(\"tree\").connect(\"state_changed\", self, \"_state\")\n    set_param(\"speed\", 2)\nfunc _state(name):\n    print(\"state \" + name)\nfunc update(delta):\n    t += delta\n    if t > 0.5 and t < 0.52:\n        set_param(\"jumping\", true)\n    if t > 0.6 and t < 0.62:\n        set_param(\"jumping\", false)\n",
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        let body = r.tree.find_path("root/body").unwrap();
        for _ in 0..10 {
            r.update(1.0 / 60.0, &mut act);
        }
        // speed 2 is half way between idle (0) and walk (10).
        assert!((r.tree.local(body).unwrap().pos.x - 5.0).abs() < 1e-3, "{:?} {:?}", r.tree.local(body), r.last_error);
        for _ in 0..25 {
            r.update(1.0 / 60.0, &mut act);
        }
        assert_eq!(r.tree.local(body).unwrap().pos.x, 50.0, "jumping");
        assert!(r.scripts.log.iter().any(|l| l.ends_with("state jump")), "{:?}", r.scripts.log);
        assert_eq!(r.scripts.bus.tree_states.first().map(|s| &*s.1), Some("jump"));
        for _ in 0..40 {
            r.update(1.0 / 60.0, &mut act);
        }
        assert!(r.scripts.log.iter().any(|l| l.ends_with("state move")), "back after the jump ended: {:?}", r.scripts.log);
        assert!((r.tree.local(body).unwrap().pos.x - 5.0).abs() < 1e-3);
        // travel() from code, and errors.
        let tree = r.tree.find_path("root/tree").unwrap();
        r.anims.travel(&r.tree, tree, "jump").unwrap();
        r.update(1.0 / 60.0, &mut act);
        assert_eq!(r.tree.local(body).unwrap().pos.x, 50.0);
        assert!(r.anims.travel(&r.tree, tree, "swim").is_err());
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        // Switching it off freezes the nodes.
        if let Some(n) = r.tree.get_mut(tree) {
            n.kind = NodeKind::AnimationTree { graph: rail_scene::AnimGraphHandle::default(), active: false, root_motion: Default::default() };
        }
        r.update(1.0 / 60.0, &mut act);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ui_controls_draw_over_the_game_and_scale() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node3D),
                (name: "hud", kind: Control(anchor: (0, 0, 1, 1), offset: (0, 0, 0, 0))),
                (name: "bar", parent: "hud", kind: Panel(anchor: (1, 0, 1, 0), offset: (-210, 10, -10, 50), color: (1, 0, 0, 1), border_width: 0, radius: 0)),
                (name: "score", parent: "hud", kind: Label(offset: (10, 10, 300, 50), size: 32), text: "SKOR 10"),
            ])"#,
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        // 2560×1440 output: twice the 1280×720 design.
        let (w, h) = (2560usize, 1440usize);
        let mut out = vec![0u32; w * h];
        r.draw_ui(&mut out, w, h);
        assert_eq!(out[40 * w + (w - 100)], 0xff0000, "the red panel sits in the top-right, scaled ×2");
        assert_eq!(out[40 * w + (w - 10)], 0, "10 design px (20 px) from the edge");
        let lit = (20..100).flat_map(|y| (20..300).map(move |x| (x, y))).filter(|&(x, y)| out[y * w + x] != 0).count();
        assert!(lit > 500, "the label's text: {lit}");
        assert_eq!(r.ui_layout.boxes.len(), 3);
        // A wider window: the panel still hugs the right edge.
        let (w2, h2) = (1920usize, 720usize);
        let mut out2 = vec![0u32; w2 * h2];
        r.draw_ui(&mut out2, w2, h2);
        assert_eq!(out2[20 * w2 + (w2 - 100)], 0xff0000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ui_buttons_send_signals_and_scripts_change_controls() {
        use rail_input::{Key, RawInput};
        let dir = std::env::temp_dir().join(format!("rail-runtime-ui-in-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Control(anchor: (0, 0, 1, 1), offset: (0, 0, 0, 0)), data: Script(file: "menu.rail")),
                (name: "play", kind: Button(offset: (100, 100, 300, 160)), text: "Play"),
                (name: "quit", kind: Button(offset: (100, 200, 300, 260)), text: "Quit"),
                (name: "score", kind: Label(offset: (400, 100, 700, 140)), text: "0"),
                (name: "hp", kind: ProgressBar(offset: (400, 200, 700, 230), value: 100, max: 100)),
            ])"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("menu.rail"),
            "var clicks := 0\nfunc ready():\n    $play.connect(\"pressed\", self, \"_on_play\")\n    $quit.connect(\"pressed\", self, \"_on_quit\")\nfunc _on_play():\n    clicks += 1\n    $score.text = \"Clicks: \" + str(clicks)\n    $hp.value = $hp.value - 25\n    $quit.grab_focus()\nfunc _on_quit():\n    print(\"quit pressed, focus \" + str($quit.has_focus()) + \", score \" + $score.text)\n    $play.disabled = true\n    $play.size = Vec2(150, 40)\n",
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        let (w, h) = (1280usize, 720usize);
        let mut out = vec![0u32; w * h];
        let frame = |r: &mut SceneRunner, act: &mut ActionState, out: &mut Vec<u32>, raw: &RawInput| {
            r.raw_input(raw);
            r.update(1.0 / 60.0, act);
            r.draw_ui(out, w, h);
        };
        let mut raw = RawInput::default();
        frame(&mut r, &mut act, &mut out, &raw);
        // Click "play" (at 200, 130 of 1280×720).
        raw.mouse_x = 200.0 / 1280.0;
        raw.mouse_y = 130.0 / 720.0;
        frame(&mut r, &mut act, &mut out, &raw);
        raw.set(Key::MouseLeft, true);
        frame(&mut r, &mut act, &mut out, &raw);
        raw.set(Key::MouseLeft, false);
        frame(&mut r, &mut act, &mut out, &raw);
        frame(&mut r, &mut act, &mut out, &raw);
        let score = r.tree.find_path("root/score").unwrap();
        assert_eq!(r.tree.text(score), "Clicks: 1", "{:?} {:?}", r.scripts.log, r.last_error);
        let hp = r.tree.find_path("root/hp").unwrap();
        assert!(matches!(r.tree.get(hp).unwrap().kind, NodeKind::Control { widget: rail_scene::Widget::ProgressBar { value, .. }, .. } if value == 75.0));
        // grab_focus() moved the focus to "quit": Enter presses it.
        raw.set(Key::Enter, true);
        frame(&mut r, &mut act, &mut out, &raw);
        raw.set(Key::Enter, false);
        frame(&mut r, &mut act, &mut out, &raw);
        assert!(r.scripts.log.iter().any(|l| l.ends_with("quit pressed, focus true, score Clicks: 1")), "{:?} {:?}", r.scripts.log, r.last_error);
        let play = r.tree.find_path("root/play").unwrap();
        let NodeKind::Control { rect, widget: rail_scene::Widget::Button { disabled, .. } } = r.tree.get(play).unwrap().kind else { panic!() };
        assert!(disabled);
        assert_eq!(rect.offset, [100.0, 100.0, 250.0, 140.0]);
        // A disabled button can't be clicked.
        raw.set(Key::MouseLeft, true);
        frame(&mut r, &mut act, &mut out, &raw);
        raw.set(Key::MouseLeft, false);
        frame(&mut r, &mut act, &mut out, &raw);
        frame(&mut r, &mut act, &mut out, &raw);
        assert_eq!(r.tree.text(score), "Clicks: 1");
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn themes_and_their_fonts_style_the_ui() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-theme-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("fonts")).unwrap();
        // A "font" twice as wide as the built-in one.
        let mut wide = rail_ui::SdfFont::builtin().clone();
        wide.em /= 2.0;
        std::fs::write(dir.join("fonts/wide.rsdf"), wide.to_bytes()).unwrap();
        std::fs::write(dir.join("ui.rtheme"), r#"Theme(font: "fonts/wide.rsdf", Panel: (color: (1, 0, 0, 1), border_width: 0, radius: 0), Label: (size: 30))"#).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Control(anchor: (0, 0, 1, 1), offset: (0, 0, 0, 0), theme: "ui.rtheme")),
                (name: "bg", kind: Panel(offset: (0, 0, 50, 50))),
                (name: "own", kind: Panel(offset: (100, 0, 150, 50), color: (0, 0, 1, 1))),
                (name: "title", kind: Label(offset: (200, 0, 200, 0)), text: "Hi"),
            ])"#,
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let (w, h) = (1280usize, 720usize);
        let mut out = vec![0u32; w * h];
        r.draw_ui(&mut out, w, h);
        assert_eq!(out[25 * w + 25], 0xff0000, "the theme's panel color");
        assert_eq!(out[25 * w + 125], 0x0000ff, "an overridden color wins");
        let title = r.tree.find_path("root/title").unwrap();
        let b = r.ui_layout.get(title).unwrap();
        let f = rail_ui::SdfFont::builtin();
        assert!((b.h - wide.line_height(30.0)).abs() < 1e-3, "theme size 30");
        assert!((b.w - 2.0 * f.line_width("Hi", 30.0)).abs() < 1e-2, "the theme's (wide) font: {}", b.w);
        // Saved again: the panel without an override has no color of its own.
        let text = SceneDoc::capture(&mut r.tree, r.ids[0], "main").to_ron(&r.lib.bind(&mut r.meshes));
        assert!(text.contains("theme: \"ui.rtheme\""), "{text}");
        let bg_line = text.lines().find(|l| l.contains("\"bg\"")).unwrap();
        assert!(!bg_line.contains("color"), "{bg_line}");
        // A missing font is reported once; the built-in one is used.
        std::fs::write(dir.join("ui.rtheme"), r#"Theme(font: "fonts/none.rsdf")"#).unwrap();
        r.lib.reload_file(&mut r.meshes, &dir.join("ui.rtheme").to_string_lossy()).unwrap();
        r.draw_ui(&mut out, w, h);
        r.draw_ui(&mut out, w, h);
        assert_eq!(r.scripts.log.iter().filter(|l| l.contains("fonts/none.rsdf")).count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

}
#[cfg(test)]
/// A script's own variable may share a UI property's name; `self.` reaches the property.
mod ui_self_props {
    use super::*;
    #[test]
    fn self_text() {
        let dir = std::env::temp_dir().join(format!("rail-selftext-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rscn"), r#"Scene(name: "m", nodes: [(name: "l", kind: Label(), text: "a", data: Script(file: "l.rail"))])"#).unwrap();
        std::fs::write(dir.join("l.rail"), "var text := 3\nfunc ready():\n    self.text = \"hi \" + str(text)\n").unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        r.update(0.016, &mut ActionState::default());
        let l = r.tree.find_path("l").unwrap();
        assert_eq!(r.tree.text(l), "hi 3", "{:?}", r.last_error);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod audio_tests {
    use super::*;
    use rail_audio::Sound;

    fn tone_wav(secs: f32, v: f32) -> Vec<u8> {
        rail_audio::wav::encode16(&Sound { rate: 48000, channels: 1, samples: vec![v; (48000.0 * secs) as usize] })
    }

    /// Mix `frames` of the scene's sound; (left, right) average level.
    fn listen(r: &SceneRunner, frames: usize) -> (f32, f32) {
        let mut out = vec![0.0f32; frames * 2];
        r.audio.mixer.lock().unwrap().render(&mut out);
        let l: f32 = out.iter().step_by(2).map(|x| x.abs()).sum::<f32>() / frames as f32;
        let rr: f32 = out.iter().skip(1).step_by(2).map(|x| x.abs()).sum::<f32>() / frames as f32;
        (l, rr)
    }

    #[test]
    fn sources_play_follow_scripts_and_finish() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-audio-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sfx")).unwrap();
        std::fs::write(dir.join("sfx/hum.wav"), tone_wav(1.0, 0.5)).unwrap();
        std::fs::write(dir.join("sfx/beep.wav"), tone_wav(0.05, 0.25)).unwrap();
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../rail-audio/tests/data/short.ogg"), dir.join("sfx/music.ogg")).unwrap();
        std::fs::write(
            dir.join("default_bus_layout.rbus"),
            r#"BusLayout(buses: [(name: "Master"), (name: "Music", volume_db: -6.0206), (name: "SFX")])"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node, data: Script(file: "main.rail")),
                (name: "hum", kind: AudioSource(stream: "sfx/hum.wav", autoplay: true, loop: true)),
                (name: "beep", kind: AudioSource(stream: "sfx/beep.wav", bus: "SFX")),
                (name: "music", kind: AudioSource(stream: "sfx/music.ogg", bus: "Music")),
            ])"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("main.rail"),
            "var beeps := 0\nfunc ready():\n    $beep.connect(\"finished\", self, \"_on_beep\")\n    print(\"music bus \" + str(round(Audio.get_bus_volume_db(\"Music\"))))\n    Audio.set_bus_volume_db(\"SFX\", linear_to_db(1.0))\n    print(\"half \" + str(round(db_to_linear(linear_to_db(0.5)) * 100)))\nfunc _on_beep():\n    beeps += 1\n    print(\"beep done \" + str(beeps))\nfunc go():\n    $beep.play()\n    print(\"beep playing \" + str($beep.is_playing()))\nfunc quiet():\n    $hum.volume_db = -80\n    $hum.stop()\n    Audio.set_bus_mute(\"Music\", true)\n",
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        r.update(1.0 / 60.0, &mut act);
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        assert!(r.scripts.log.iter().any(|l| l.ends_with("music bus -6.0")), "{:?}", r.scripts.log);
        assert!(r.scripts.log.iter().any(|l| l.ends_with("half 50.0")), "{:?}", r.scripts.log);
        // The looping hum autoplays at 0.5.
        let (l, rr) = listen(&r, 4800);
        assert!((l - 0.5).abs() < 0.01 && (rr - 0.5).abs() < 0.01, "{l} {rr}");
        let hum = r.tree.find_path("root/hum").unwrap();
        assert_eq!(r.audio.playing(), vec![hum]);
        // play() from a script; is_playing() is true at once; finished() at the end.
        let root = r.ids[0];
        r.scripts.bus.calls.push((root, "go".into(), Vec::new()));
        r.update(1.0 / 60.0, &mut act);
        assert!(r.scripts.log.iter().any(|l| l.ends_with("beep playing true")), "{:?}", r.scripts.log);
        let (l, _) = listen(&r, 1200);
        assert!((l - 0.75).abs() < 0.01, "hum + beep: {l}");
        listen(&r, 4800); // the 0.05 s beep ends
        r.update(1.0 / 60.0, &mut act);
        r.update(1.0 / 60.0, &mut act);
        assert!(r.scripts.log.iter().any(|l| l.ends_with("beep done 1")), "{:?}", r.scripts.log);
        // Music (OGG, streamed) on the Music bus at half volume.
        let music = r.tree.find_path("root/music").unwrap();
        r.audio.play_node(&r.tree, &r.lib, music, 0.0);
        r.update(1.0 / 60.0, &mut act);
        let with_music = listen(&r, 4800).0;
        assert!(with_music > 0.5, "{with_music}");
        // Script: volume to -80 and stop the hum, mute the Music bus.
        r.scripts.bus.calls.push((root, "quiet".into(), Vec::new()));
        r.update(1.0 / 60.0, &mut act);
        listen(&r, 256);
        assert_eq!(listen(&r, 1200), (0.0, 0.0));
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        // Saved again: the sources keep their files and settings.
        let text = SceneDoc::capture(&mut r.tree, r.ids[0], "main").to_ron(&r.lib.bind(&mut r.meshes));
        assert!(text.contains(r#"AudioSource(stream: "sfx/music.ogg", bus: "Music")"#), "{text}");
        assert!(text.contains(r#"autoplay: true, loop: true"#), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn positioned_sources_pan_and_fade() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-audio3d-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hum.wav"), tone_wav(0.5, 0.5)).unwrap();
        // Camera at the origin looking down -z; the sound 10 m to its right.
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node3D),
                (name: "cam", kind: Camera(fov: 1.2, near: 0.1, far: 100, current: true)),
                (name: "hum", kind: AudioSource3D(stream: "hum.wav", autoplay: true, loop: true, unit_size: 1), pos: (10, 0, 0)),
            ])"#,
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        r.update(1.0 / 60.0, &mut act);
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        listen(&r, 512);
        let (l, rr) = listen(&r, 1000);
        assert!(l < 0.001 && (rr - 0.05).abs() < 0.002, "right, 1/10: {l} {rr}");
        // Turn the camera half round: now it is on the left.
        let cam = r.tree.find_path("root/cam").unwrap();
        let mut t = r.tree.local(cam).unwrap();
        t.rot = rail_math::Quat::from_axis_angle(Vec3::Y, std::f32::consts::PI);
        r.tree.set_local(cam, t);
        r.tree.update_transforms();
        r.update(1.0 / 60.0, &mut act);
        listen(&r, 512);
        let (l, rr) = listen(&r, 1000);
        assert!(rr < 0.001 && (l - 0.05).abs() < 0.002, "left: {l} {rr}");
        // Paused: the source holds (silence), then goes on.
        r.paused = true;
        r.update(1.0 / 60.0, &mut act);
        assert_eq!(listen(&r, 1000), (0.0, 0.0));
        r.paused = false;
        r.update(1.0 / 60.0, &mut act);
        listen(&r, 512);
        assert!(listen(&r, 1000).0 > 0.04);
        // Removed node: its sound stops.
        let hum = r.tree.find_path("root/hum").unwrap();
        r.tree.remove(hum);
        r.update(1.0 / 60.0, &mut act);
        assert_eq!(r.audio.playing(), vec![]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sources_2d_are_heard_from_the_screen_middle() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-audio2d-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hum.wav"), tone_wav(0.5, 0.5)).unwrap();
        // 400 px left of the middle (640, 360), 2 units of 200 px away.
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node2D),
                (name: "hum", kind: AudioSource2D(stream: "hum.wav", autoplay: true, loop: true), pos: (240, 360, 0)),
            ])"#,
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        r.update(1.0 / 60.0, &mut ActionState::default());
        listen(&r, 512);
        let (l, rr) = listen(&r, 1000);
        assert!(rr < 0.001 && (l - 0.25).abs() < 0.005, "left, half: {l} {rr}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_audio_sources_still_load() {
        let mut lib = MeshLibrary::new(std::env::temp_dir());
        let mut store = rail_render::MeshStore::new();
        let doc = SceneDoc::parse(r#"Scene(name: "s", nodes: [(name: "a", kind: AudioSource(sound: 3, volume: 0.5))])"#, &mut lib.bind(&mut store)).unwrap();
        let mut tree = SceneTree::new(16);
        let root = tree.root();
        let ids = doc.instantiate(&mut tree, root).unwrap();
        let Some(NodeKind::AudioSource { space, volume_db, stream, .. }) = tree.get(ids[0]).map(|n| n.kind) else { panic!() };
        assert_eq!((space, stream), (rail_scene::AudioSpace::ThreeD, u32::MAX));
        assert!((volume_db + 6.02).abs() < 0.01);
    }
}

#[cfg(test)]
mod particle_tests {
    use super::*;

    #[test]
    fn particles_are_drawn_and_one_shots_say_finished() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-particles-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node3D, data: Script(file: "main.rail")),
                (name: "cam", kind: Camera(fov: 1.0, near: 0.1, far: 100, current: true), pos: (0, 0, 6)),
                (name: "sparks", kind: Particles3D(amount: 40, lifetime: 0.3, one_shot: true, explosiveness: 1, shape: Sphere(radius: 0.6), speed_min: 0, speed_max: 0, gravity: (0, 0, 0), size: 0.6, size_end: 0.6, color: (1, 0, 0), color_end: (1, 0, 0))),
            ])"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("main.rail"),
            "func ready():\n    $sparks.connect(\"finished\", self, \"_done\")\n    print(\"amount \", $sparks.amount, \" one shot \", $sparks.one_shot)\nfunc _done():\n    print(\"sparks done\")\nfunc again():\n    $sparks.lifetime = 5.0\n    $sparks.opacity_end = 0.0\n    $sparks.color = Color(0, 1, 0)\n    $sparks.restart()\nfunc burst():\n    $sparks.emitting = false\n    $sparks.emit_burst(7)\n",
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        r.update(1.0 / 60.0, &mut act);
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        assert_eq!(r.particles.live(), 40);
        // Red squares in the middle of the picture (software renderer).
        let mut eng = Engine::new(rail_core::QualityTier::Medium, Some(0), Some((160, 90)));
        r.render_into(&mut eng);
        eng.r.flush(&mut eng.fb);
        let (w, h) = (eng.fb.width(), eng.fb.height());
        let red = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).filter(|&(x, y)| eng.fb.pixel(x, y) == 0x00ff_0000).count();
        assert!(red > 50, "{red} red pixels");
        // The shot ends: emitting turns off and the script hears finished().
        for _ in 0..40 {
            r.update(1.0 / 60.0, &mut act);
        }
        assert_eq!(r.particles.live(), 0);
        let sparks = r.tree.find_path("root/sparks").unwrap();
        assert!(matches!(r.tree.get(sparks).map(|n| n.kind), Some(NodeKind::Particles3D { params }) if !params.emitting));
        assert!(r.scripts.log.iter().any(|l| l.ends_with("sparks done")), "{:?}", r.scripts.log);
        assert!(r.scripts.log.iter().any(|l| l.ends_with("amount 40 one shot true")), "{:?}", r.scripts.log);
        // restart() turns it on again with the new settings.
        let root = r.ids[0];
        r.scripts.bus.calls.push((root, "again".into(), Vec::new()));
        r.update(1.0 / 60.0, &mut act);
        r.update(1.0 / 60.0, &mut act);
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        assert_eq!(r.particles.live(), 40);
        assert!(matches!(r.tree.get(sparks).map(|n| n.kind), Some(NodeKind::Particles3D { params }) if params.emitting && params.lifetime == 5.0 && params.opacity_end == 0.0 && params.color == Vec3::new(0.0, 1.0, 0.0)));
        // emit_burst(n) while off: those n more (as many as fit), nothing else.
        r.particles.request(sparks, rail_scene::ParticleRequest::Restart);
        r.scripts.bus.calls.push((root, "burst".into(), Vec::new()));
        r.update(1.0 / 60.0, &mut act);
        r.update(1.0 / 60.0, &mut act);
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        assert_eq!(r.particles.live(), 7);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod navigation_tests {
    use super::*;

    #[test]
    fn agents_walk_around_walls_to_their_target() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-nav-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node3D, data: Script(file: "main.rail")),
                (name: "floor", kind: StaticBody(), pos: (0, -0.5, 0)),
                (name: "s", parent: "floor", kind: CollisionShape(shape: Box(half: (10, 0.5, 10)))),
                (name: "wall", kind: StaticBody(), pos: (0, 1, -1)),
                (name: "s", parent: "wall", kind: CollisionShape(shape: Box(half: (0.3, 1, 5)))),
                (name: "nav", kind: NavigationRegion3D(size: (20, 6, 20), cell_size: 0.25, agent_radius: 0.4)),
                (name: "bot", kind: KinematicBody(), pos: (-4, 0, -3), data: Script(file: "bot.rail")),
                (name: "s", parent: "bot", kind: CollisionShape(shape: Capsule(radius: 0.3, height: 1.6)), pos: (0, 0.8, 0)),
                (name: "agent", parent: "bot", kind: NavigationAgent3D(path_desired_distance: 0.4, target_desired_distance: 0.4)),
            ])"#,
        )
        .unwrap();
        std::fs::write(dir.join("main.rail"), "func ready():\n    var p = Navigation.get_path(Vec3(-4, 0, -3), Vec3(4, 0, -3))\n    print(\"corners \", len(p))\n    var around := false\n    for c in p:\n        if c.z > 4.0 or c.z < -6.0:\n            around = true\n    print(\"around \", around)\n    print(\"closest \", Navigation.get_closest_point(Vec3(0, 3, -2)).x != 0.0)\n").unwrap();
        std::fs::write(
            dir.join("bot.rail"),
            "var vel := Vec3(0, 0, 0)\nfunc ready():\n    $agent.connect(\"navigation_finished\", self, \"_arrived\")\n    $agent.target_position = Vec3(4, 0, -3)\nfunc _arrived():\n    print(\"arrived\")\nfunc update(delta):\n    var next = $agent.get_next_path_position()\n    var d = next - global_position\n    d.y = 0\n    var v = Vec3(0, 0, 0)\n    if not $agent.is_navigation_finished() and d.length() > 0.01:\n        v = d.normalized() * 4.0\n    vel.x = v.x\n    vel.z = v.z\n    vel.y -= 9.8 * delta\n    vel = move_and_slide(vel)\n",
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        assert!(!r.scripts.bus.nav.is_empty(), "the region is baked");
        let mut act = ActionState::default();
        let bot = r.tree.find_path("root/bot").unwrap();
        let mut far = 0.0f32;
        for _ in 0..900 {
            r.update(1.0 / 60.0, &mut act);
            assert!(r.last_error.is_none(), "{:?} {:?}", r.last_error, r.scripts.log);
            let p = r.tree.global(bot).unwrap().transform_point(Vec3::ZERO);
            far = far.max(p.z - 4.0).max(-6.0 - p.z);
            if r.scripts.log.iter().any(|l| l.ends_with("arrived")) {
                break;
            }
        }
        let log = &r.scripts.log;
        assert!(log.iter().any(|l| l.ends_with("around true")), "{log:?}");
        assert!(log.iter().any(|l| l.ends_with("closest true")), "{log:?}");
        assert!(log.iter().any(|l| l.ends_with("arrived")), "{log:?}");
        let p = r.tree.global(bot).unwrap().transform_point(Vec3::ZERO);
        assert!((p.x - 4.0).abs() < 0.6 && (p.z + 3.0).abs() < 0.6, "{p:?}");
        assert!(far > -0.5, "it went around an end of the wall: {far}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scripts_call_each_other_and_spawned_scenes_come_back() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-calls-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "game", kind: Node3D, data: Script(file: "game.rail")),
                (name: "target", kind: Node3D, data: Script(file: "target.rail")),
                (name: "ui", kind: Node, data: Script(file: "ui.rail")),
            ])"#,
        )
        .unwrap();
        std::fs::write(dir.join("bullet.rscn"), r#"Scene(name: "bullet", nodes: [(name: "bullet", kind: Node3D, data: Script(file: "bullet.rail"))])"#).unwrap();
        std::fs::write(
            dir.join("target.rail"),
            "var health := 10\nvar hits := 0\nfunc take_damage(n: int) -> int:\n    health -= n\n    hits += 1\n    get_node(\"../ui\").score += n\n    return health\nfunc poke_back():\n    return get_node(\"..\").frames\n",
        )
        .unwrap();
        std::fs::write(dir.join("ui.rail"), "var score := 0\nvar label := \"\"\nfunc show(t):\n    label = t\n").unwrap();
        std::fs::write(dir.join("bullet.rail"), "var speed := 1.0\nvar readied := false\nfunc ready():\n    readied = true\nfunc setup(s):\n    speed = s\nfunc update(delta):\n    position.x += speed * delta\n").unwrap();
        std::fs::write(
            dir.join("game.rail"),
            "var frames := 0\nvar left := -1\nvar shot = null\nvar errors := 0\nfunc update(delta):\n    frames += 1\n    if frames == 1:\n        left = $target.take_damage(3)\n        $target.health -= 1\n        $ui.call(\"show\", \"hi\")\n        shot = spawn_scene(\"res://bullet.rscn\")\n        shot.position = Vec3(5, 0, 0)\n        shot.setup(60.0)\n        self.note()\nfunc note():\n    print(\"has take_damage: \", $target.has_method(\"take_damage\"), \" \", $target.has_method(\"fly\"))\n",
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        r.update(1.0 / 60.0, &mut act);
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        let node = |r: &SceneRunner, name: &str| r.tree.iter().find(|(_, n)| n.name.as_str() == name).map(|(id, _)| id).unwrap();
        let (game, target, ui) = (node(&r, "game"), node(&r, "target"), node(&r, "ui"));
        assert_eq!(format!("{:?}", r.scripts.v2_var(game, "left")), format!("{:?}", Some(rail_script::v2::Val::Int(7))));
        assert_eq!(format!("{:?}", r.scripts.v2_var(target, "health")), format!("{:?}", Some(rail_script::v2::Val::Int(6))));
        assert_eq!(format!("{:?}", r.scripts.v2_var(ui, "score")), format!("{:?}", Some(rail_script::v2::Val::Int(3))));
        assert_eq!(format!("{:?}", r.scripts.v2_var(ui, "label")), format!("{:?}", Some(rail_script::v2::Val::str("hi"))));
        assert!(r.scripts.log.iter().any(|l| l.contains("has take_damage: true false")), "{:?}", r.scripts.log);
        // The bullet was made at once: placed, set up, readied and moved
        // in the same frame.
        let bullet = node(&r, "bullet");
        assert_eq!(format!("{:?}", r.scripts.v2_var(bullet, "readied")), format!("{:?}", Some(rail_script::v2::Val::Bool(true))));
        assert_eq!(format!("{:?}", r.scripts.v2_var(bullet, "speed")), format!("{:?}", Some(rail_script::v2::Val::Float(60.0))));
        let x = r.tree.local(bullet).unwrap().pos.x;
        assert!((x - 6.0).abs() < 1e-4, "{x}");
        // A call back into a script that is running works (it reads the
        // running script's own variables).
        std::fs::write(dir.join("game.rail"), "var frames := 0\nvar back := -1\nfunc update(delta):\n    frames += 1\n    if frames == 1:\n        back = $target.poke_back()\n").unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        r.update(1.0 / 60.0, &mut act);
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        let game = node(&r, "game");
        assert_eq!(format!("{:?}", r.scripts.v2_var(game, "back")), "Some(Int(1))");
        // Typos get a suggestion.
        std::fs::write(dir.join("game.rail"), "func ready():\n    $target.take_damge(1)\n").unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        r.update(1.0 / 60.0, &mut act);
        let e = r.last_error.clone().unwrap_or_default();
        assert!(e.contains("has no function 'take_damge'") && e.contains("take_damage"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scripts_pause_slow_down_and_quit_the_game() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-pause-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rscn"), r#"Scene(name: "main", nodes: [(name: "main", kind: Node3D, data: Script(file: "main.rail"))])"#).unwrap();
        std::fs::write(
            dir.join("main.rail"),
            "var t := 0.0\nvar paused_frames := 0\nvar frames := 0\nfunc update(delta):\n    frames += 1\n    t += delta\n    if frames == 10:\n        Game.set_time_scale(0.5)\n    if frames == 20:\n        Game.set_paused(true)\nfunc paused_update(delta):\n    paused_frames += 1\n    if paused_frames == 5:\n        Game.set_paused(false)\n        Display.set_fullscreen(true)\n        Game.quit()\n",
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        for _ in 0..30 {
            r.update(0.1, &mut act);
        }
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        let n = r.tree.iter().find(|(_, x)| x.name.as_str() == "main").map(|(id, _)| id).unwrap();
        let mut f = |name: &str| format!("{:?}", r.scripts.v2_var(n, name));
        // 10 frames at 0.1 s, then half speed; 5 frames paused.
        assert_eq!(f("paused_frames"), "Some(Int(5))");
        assert_eq!(f("frames"), "Some(Int(25))");
        let t: f64 = f("t").trim_start_matches("Some(Float(").trim_end_matches("))").parse().unwrap();
        assert!((t - (1.0 + 15.0 * 0.05)).abs() < 1e-6, "{t}");
        let mut reqs = Vec::new();
        r.app_requests(&mut reqs);
        assert_eq!(reqs, vec![rail_app::AppRequest::Window(rail_app::WindowRequest::Fullscreen(true)), rail_app::AppRequest::Quit]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_follow_moves_along_its_path_from_scripts() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "main", kind: Node3D, data: Script(file: "main.rail")),
                (name: "route", kind: Path3D, text: "0 0 0\n10 0 0"),
                (name: "cart", parent: "route", kind: PathFollow3D(looping: false)),
            ])"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("main.rail"),
            "var len := 0.0\nvar ratio := 0.0\nvar count := 0\nvar mid := Vec3(0, 0, 0)\nfunc ready():\n    len = $route.get_path_length()\n    $route.add_point(Vec3(10, 0, 10))\n    count = $route.get_point_count()\n    $route.clear_points()\n    $route.add_point(Vec3(0, 0, 0))\n    $route.add_point(Vec3(10, 0, 0))\n    mid = $route.sample_path(5.0)\nfunc update(delta):\n    $route/cart.progress += 2.0 * delta\n    ratio = $route/cart.progress_ratio\n",
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        for _ in 0..20 {
            r.update(0.1, &mut act);
        }
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        let id = |r: &SceneRunner, name: &str| r.tree.iter().find(|(_, x)| x.name.as_str() == name).map(|(id, _)| id).unwrap();
        let (main, cart) = (id(&r, "main"), id(&r, "cart"));
        let mut f = |name: &str| format!("{:?}", r.scripts.v2_var(main, name));
        assert_eq!(f("len"), "Some(Float(10.0))");
        assert_eq!(f("count"), "Some(Int(3))");
        assert_eq!(f("mid"), format!("{:?}", Some(rail_script::v2::Val::Vec3(Vec3::new(5.0, 0.0, 0.0)))));
        let Some(rail_script::v2::Val::Float(ratio)) = r.scripts.v2_var(main, "ratio") else { panic!() };
        assert!((ratio - 0.4).abs() < 1e-4, "4 m of 10: {ratio}");
        r.tree.update_transforms();
        let p = r.tree.global(cart).unwrap().transform_point(Vec3::ZERO);
        assert!((p - Vec3::new(4.0, 0.0, 0.0)).length() < 0.25, "{p:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scripts_can_call_back_into_the_script_that_called_them() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-reenter-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "main", kind: Node3D, data: Script(file: "a.rail")),
                (name: "b", kind: Node3D, data: Script(file: "b.rail")),
                (name: "c", kind: Node3D, data: Script(file: "c.rail")),
            ])"#,
        )
        .unwrap();
        // A asks B; B asks A back (its counter, which A just raised) and
        // raises it again; A sees both.
        std::fs::write(
            dir.join("a.rail"),
            "var count := 0\nvar got := 0\nvar after := 0\nvar deep := \"\"\nfunc ready():\n    count = 1\n    got = $b.ask()\n    after = count\nfunc bump() -> int:\n    count += 10\n    return count\nfunc ping(n):\n    return $b.pong(n + 1)\n",
        )
        .unwrap();
        std::fs::write(dir.join("b.rail"), "func ask():\n    return get_node(\"..\").bump() + 100\nfunc pong(n):\n    return get_node(\"..\").ping(n + 1)\n").unwrap();
        std::fs::write(dir.join("c.rail"), "var go := false\nfunc update(delta):\n    if go:\n        go = false\n        get_node(\"..\").ping(0)\n").unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        r.update(0.1, &mut act);
        let id = |r: &SceneRunner, name: &str| r.tree.iter().find(|(_, x)| x.name.as_str() == name).map(|(id, _)| id).unwrap();
        let main = id(&r, "main");
        let mut f = |name: &str| format!("{:?}", r.scripts.v2_var(main, name));
        assert_eq!(f("got"), "Some(Int(111))", "B got 11 back from A: {:?} {:?} {:?}", r.scripts.errors, r.scripts.log, r.last_error);
        assert_eq!(f("count"), "Some(Int(11))");
        assert_eq!(f("after"), "Some(Int(11))", "A sees what the call back changed");
        // Back and forth for ever (c starts it): stopped at the depth
        // limit with an error, not a crash.
        let c = id(&r, "c");
        r.scripts.set_v2_var(c, "go", rail_script::v2::Val::Bool(true));
        r.update(0.1, &mut act);
        let msg = format!("{:?} {:?} {:?}", r.scripts.errors, r.scripts.log, r.last_error);
        assert!(msg.contains("levels deep"), "{msg}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn projects_leave_esc_to_the_game_unless_they_say_so() {
        let dir = Path::new(".");
        let p = Project::parse("Project(name: \"g\", main_scene: \"main.rscn\")", dir).unwrap();
        assert!(!p.esc_quits, "Esc is the game's own by default");
        let p = Project::parse("Project(name: \"g\", main_scene: \"main.rscn\", esc_quits: true)", dir).unwrap();
        assert!(p.esc_quits);
        assert!(AppConfig::default().esc_quits, "the engine's samples still quit on Esc");
    }

    #[test]
    fn translated_texts_follow_the_chosen_language() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-i18n-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("translations")).unwrap();
        std::fs::write(dir.join("translations/ui.csv"), "key,en,tr\nMENU_PLAY,Play,Oyna\nHELLO,Hello,Merhaba\n").unwrap();
        std::fs::write(dir.join("project.rail"), "Project(name: \"t\", main_scene: \"main.rscn\", locale: \"tr\")").unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "main", kind: Node3D, data: Script(file: "main.rail")),
                (name: "play", kind: Button, text: "MENU_PLAY"),
                (name: "plain", kind: Label, text: "not a key"),
                (name: "sign", kind: Label3D, text: "HELLO"),
            ])"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("main.rail"),
            "var first := \"\"\nvar after := \"\"\nvar loc := \"\"\nvar frames := 0\nfunc ready():\n    first = tr(\"HELLO\")\nfunc update(delta):\n    frames += 1\n    if frames == 2:\n        Game.set_locale(\"en\")\n        after = tr(\"HELLO\")\n        loc = Game.get_locale()\n",
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let id = |r: &SceneRunner, name: &str| r.tree.iter().find(|(_, x)| x.name.as_str() == name).map(|(id, _)| id).unwrap();
        let (main, play, plain, sign) = (id(&r, "main"), id(&r, "play"), id(&r, "plain"), id(&r, "sign"));
        assert_eq!((r.tree.text(play), r.tree.text(plain), r.tree.text(sign)), ("Oyna", "not a key", "Merhaba"));
        let mut act = ActionState::default();
        for _ in 0..3 {
            r.update(0.1, &mut act);
        }
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        let mut f = |name: &str| format!("{:?}", r.scripts.v2_var(main, name));
        assert_eq!(f("first"), "Some(Str(\"Merhaba\"))");
        assert_eq!(f("after"), "Some(Str(\"Hello\"))");
        assert_eq!(f("loc"), "Some(Str(\"en\"))");
        assert_eq!((r.tree.text(play), r.tree.text(sign)), ("Play", "Hello"), "shown again in English");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sprite_and_label_cards_go_into_the_draw_list() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-cards-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "main", kind: Node3D),
                (name: "sign", kind: Label3D(billboard: true), text: "Hi 5", pos: (0, 2, 0)),
                (name: "tree", kind: Sprite3D(pixel_size: 0.02, billboard: false)),
                (name: "hidden", kind: Label3D, text: "no", visible: false),
            ])"#,
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let view = Mat4::look_at_rh(Vec3::new(4.0, 2.0, 4.0), Vec3::ZERO, Vec3::Y);
        r.list.clear();
        r.collect_cards(&view);
        // "Hi 5": three letters with a shape (the space has none), the
        // Sprite3D without a texture draws nothing, the hidden label neither.
        assert_eq!(r.list.len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timers_tweens_and_direction_helpers() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-timers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "main", kind: Node3D, data: Script(file: "main.rail")),
                (name: "tick", kind: Timer(wait_time: 0.5, autostart: true)),
                (name: "once", kind: Timer(wait_time: 0.25, one_shot: true)),
                (name: "box", kind: Node3D, rot: (0, 0.7071068, 0, 0.7071068)),
            ])"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("main.rail"),
            "var ticks := 0\nvar onces := 0\nvar fwd := Vec3(0, 0, 0)\nvar done := \"\"\nvar mt := 0.0\nvar la := 0.0\nvar rot := Vec3(0, 0, 0)\nfunc ready():\n    $tick.connect(\"timeout\", self, \"_tick\")\n    $once.connect(\"timeout\", self, \"_once\")\n    $box.connect(\"tween_finished\", self, \"_done\")\n    $once.start()\n    tween_property($box, \"position\", Vec3(10, 0, 0), 1.0)\n    fwd = $box.get_forward()\n    rot = $box.global_rotation\n    mt = move_toward(0.0, 10.0, 3.0)\n    la = lerp_angle(3.0, -3.0, 0.5)\nfunc _tick():\n    ticks += 1\nfunc _once():\n    onces += 1\nfunc _done(p):\n    done = p\n",
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        for _ in 0..25 {
            r.update(0.1, &mut act);
        }
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        let id = |r: &SceneRunner, name: &str| r.tree.iter().find(|(_, x)| x.name.as_str() == name).map(|(id, _)| id).unwrap();
        let (main, bx) = (id(&r, "main"), id(&r, "box"));
        let mut f = |name: &str| format!("{:?}", r.scripts.v2_var(main, name));
        assert_eq!(f("ticks"), "Some(Int(4))", "every 0.5 s for 2.5 s (the last one comes next frame)");
        assert_eq!(f("onces"), "Some(Int(1))");
        assert_eq!(f("done"), "Some(Str(\"position\"))");
        assert_eq!(f("mt"), "Some(Float(3.0))");
        let la: String = f("la");
        assert!(la.contains("3.14") || la.contains("-3.14"), "the short way round: {la}");
        let fwd = f("fwd");
        assert!(fwd.contains("-1.0") || fwd.contains("-0.99"), "turned 90° left, it faces -X: {fwd}");
        let p = r.tree.local(bx).unwrap().pos;
        assert!((p.x - 10.0).abs() < 1e-4, "{p:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hinge_joints_in_scenes_hold_a_swinging_door() {
        let dir = std::env::temp_dir().join(format!("rail-runtime-hinge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "main", kind: Node3D),
                (name: "door", kind: RigidBody(), pos: (0.5, 1, 0), data: Script(source: "func ready():\n    apply_impulse(Vec3(0, 0, -2))\n")),
                (name: "shape", parent: "door", kind: CollisionShape(shape: Box(half: (0.5, 1, 0.05)))),
                (name: "hinge", parent: "door", kind: Joint(joint: Hinge), pos: (-0.5, 0, 0), rot: (-0.7071068, 0, 0, 0.7071068)),
            ])"#,
        )
        .unwrap();
        let mut r = SceneRunner::load_with_base(dir.join("main.rscn"), &dir, |_| {}).unwrap();
        let mut act = ActionState::default();
        for _ in 0..90 {
            r.update(1.0 / 60.0, &mut act);
        }
        assert!(r.last_error.is_none(), "{:?}", r.last_error);
        let door = r.tree.iter().find(|(_, x)| x.name.as_str() == "door").map(|(id, _)| id).unwrap();
        let g = r.tree.global(door).unwrap();
        let edge = g.transform_point(Vec3::new(-0.5, 0.0, 0.0));
        assert!((edge - Vec3::new(0.0, 1.0, 0.0)).length() < 0.06, "held at the hinge: {edge:?}");
        let up = g.transform_vector(Vec3::Y);
        assert!(up.y > 0.98, "not falling over: {up:?}");
        let side = g.transform_vector(Vec3::X);
        assert!(side.z.abs() > 0.2, "it swung: {side:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
