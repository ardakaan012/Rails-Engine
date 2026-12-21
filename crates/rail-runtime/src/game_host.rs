//! Playing a scene as a game: `GameHost` is a `SceneRunner` plus what a
//! game window needs (the project's Input Map, Sprite2D drawing, script
//! output). `rail-run` shows it in its own window; `PlaySession` drives it
//! one frame at a time so the editor can show it inside its Game tab.

use crate::{Project, SceneRunner};
use rail_app::{Engine, Scene};
use rail_core::QualityTier;
use rail_input::{ActionState, InputMap, Key, RawInput};
use rail_math::Vec2;
use rail_render::{Camera2D, Frame2D, SpriteList};
use rail_ui::Canvas;
use std::path::Path;

/// 2D scenes are laid out like Godot: pixels, origin at the top-left of a
/// 1280×720 game area, y pointing down. The view scales that area to fit.
pub const DESIGN_2D: (f32, f32) = (1280.0, 720.0);

/// `input: [("jump", ["Space"]), ...]` from the project's project.rail.
pub fn read_input_map(base: &Path) -> Vec<(String, Vec<String>)> {
    let Ok(src) = std::fs::read_to_string(base.join("project.rail")) else { return Vec::new() };
    let Ok(v) = rail_assets::parse_ron(&src) else { return Vec::new() };
    let Some(rail_assets::Value::List(items)) = v.get("input") else { return Vec::new() };
    items
        .iter()
        .filter_map(|it| match it {
            rail_assets::Value::Tuple(_, p) => Some((p.first()?.as_str()?.to_string(), match p.get(1) {
                Some(rail_assets::Value::List(k)) => k.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
                _ => Vec::new(),
            })),
            _ => None,
        })
        .collect()
}

/// A scene running as a game (3D scene + Sprite2D nodes + project input).
pub struct GameHost {
    pub runner: SceneRunner,
    /// Draw the stats line (nodes, draws, script messages) over the game.
    pub stats: bool,
    /// Debug > Visible Collision Shapes: wireframes over the game.
    pub collisions: bool,
    /// Input actions from the project file.
    pub input: Vec<(String, Vec<String>)>,
    sprites: SpriteList,
}

impl GameHost {
    pub fn new(runner: SceneRunner, base: &Path) -> GameHost {
        GameHost { runner, stats: false, collisions: false, input: read_input_map(base), sprites: SpriteList::with_capacity(16384) }
    }

    /// Load `scene`; resource and script paths are relative to `base`.
    pub fn load(scene: &Path, base: &Path) -> Result<GameHost, String> {
        Self::load_with(scene, base, |_| {})
    }

    /// `load`, registering Rust plugins (`NodeScript`s) with `setup`.
    pub fn load_with(scene: &Path, base: &Path, setup: impl Fn(&mut crate::ScriptHost) + 'static) -> Result<GameHost, String> {
        Ok(GameHost::new(SceneRunner::load_with_base(scene, base, setup)?, base))
    }

    /// Clear color and fog from the project settings.
    pub fn apply_project(&mut self, p: &Project) {
        self.runner.clear_color = p.clear_color;
        self.runner.fog = p.fog;
    }
}

impl Scene for GameHost {
    fn name(&self) -> &'static str {
        "game"
    }
    fn configure_input(&mut self, map: &mut InputMap) {
        // The project's Input Map (Project Settings) adds or rebinds actions.
        for (action, keys) in &self.input {
            let name: &'static str = match map.find(action) {
                Some(a) => map.name(a),
                None => Box::leak(action.clone().into_boxed_str()),
            };
            let a = map.register(name);
            let keys: Vec<Key> = keys.iter().filter_map(|k| Key::from_name(k)).collect();
            if !keys.is_empty() {
                map.unbind(a);
                for k in keys {
                    map.bind(a, k);
                }
            }
        }
        self.runner.configure_input(map);
    }
    fn raw_input(&mut self, raw: &RawInput) {
        self.runner.raw_input(raw);
    }
    fn wants_cursor_grab(&self) -> bool {
        self.runner.mouse_captured
    }
    fn app_requests(&mut self, out: &mut Vec<rail_app::AppRequest>) {
        self.runner.app_requests(out);
    }
    fn update(&mut self, dt: f32, input: &mut ActionState) {
        self.runner.update(dt, input);
    }
    fn render(&mut self, eng: &mut Engine) {
        self.runner.render(eng);
    }
    fn render_ui(&mut self, eng: &mut Engine) {
        self.runner.render_ui(eng);
        if self.collisions {
            let (w, h) = (eng.out_w, eng.out_h);
            let (view, proj, _) = self.runner.camera(eng.aspect());
            // The same 2D view as Sprite2D nodes (the Camera2D's).
            let v2 = self.runner.scripts.bus.view2d;
            let zoom = v2.scale(w as f32, h as f32);
            let origin = v2.screen_to_world(Vec2::new(0.0, 0.0), w as f32, h as f32);
            let v = crate::debug_shapes::View { view_proj: proj * view, origin_2d: origin, zoom_2d: zoom, w: w as f32, h: h as f32 };
            crate::debug_shapes::draw(&self.runner.tree, &self.runner.physics.mesh_colliders, &v, &mut eng.out, w, h);
        }
    }
    fn render_2d(&mut self, eng: &mut Engine) {
        self.runner.render_2d(eng);
        // Sprite2D nodes (y-down pixels), with the scene's images.
        self.sprites.clear();
        rail_scene::collect_sprites(&self.runner.tree, self.runner.lib.texture_store(), &mut self.sprites);
        let (w, h) = (eng.fb.width() as f32, eng.fb.height() as f32);
        // The active Camera2D's view (renderer: y up).
        let v2 = self.runner.scripts.bus.view2d;
        let view = (v2.screen_to_world(Vec2::new(0.0, 0.0), w, h), v2.screen_to_world(Vec2::new(w, h), w, h));
        rail_scene::tilemap::collect_tiles(&self.runner.tree, &self.runner.scripts.bus.tile_cells, self.runner.lib.texture_store(), Some(view), &mut self.sprites);
        self.runner.particles.collect_2d(&self.runner.tree, self.runner.dot_2d, &mut self.sprites);
        if self.sprites.is_empty() {
            return;
        }
        // The GPU draws them at the window's size when it shows frames itself.
        let (ow, oh) = (eng.out_w as f32, eng.out_h as f32);
        if let Some(list) = eng.gpu_2d() {
            let camera = Camera2D { center: Vec2::new(v2.center.x, -v2.center.y), zoom: v2.scale(ow, oh) };
            self.sprites.sort();
            list.add_sprites(&Frame2D { camera, clear: None }, self.runner.lib.texture_store(), &self.sprites);
            return;
        }
        let camera = Camera2D { center: Vec2::new(v2.center.x, -v2.center.y), zoom: v2.scale(w, h) };
        self.sprites.sort();
        rail_raster::draw_sprites(&mut eng.fb, &Frame2D { camera, clear: None }, self.runner.lib.texture_store(), &self.sprites);
    }
    fn hud(&mut self, c: &mut Canvas) {
        if self.stats {
            self.runner.hud(c);
        }
    }
    fn report(&self) -> Option<String> {
        self.runner.report()
    }
}

/// Turns new script prints and errors into output lines, once each.
/// Errors are `ERROR: first line` followed by `ERROR| more lines`.
#[derive(Default)]
pub struct OutputTap {
    printed_log: usize,
    printed_error: Option<String>,
}

impl OutputTap {
    pub fn take(&mut self, runner: &SceneRunner, out: &mut Vec<String>) {
        let log = &runner.scripts.log;
        if log.len() < self.printed_log {
            self.printed_log = 0;
        }
        out.extend(log[self.printed_log..].iter().cloned());
        self.printed_log = log.len();
        if runner.last_error != self.printed_error {
            if let Some(e) = &runner.last_error {
                for (i, line) in e.lines().enumerate() {
                    out.push(format!("{}{line}", if i == 0 { "ERROR: " } else { "ERROR| " }));
                }
            }
            self.printed_error = runner.last_error.clone();
        }
    }
}

/// Frame time, draws, culled objects and nodes, four times a second:
/// `STATS <ms> <draws> <culled> <nodes>` (read by the editor's Profiler).
#[derive(Default)]
pub struct StatsTicker {
    time: f32,
    frames: u32,
}

impl StatsTicker {
    pub fn tick(&mut self, dt: f32, runner: &SceneRunner) -> Option<String> {
        self.time += dt;
        self.frames += 1;
        if self.time < 0.25 {
            return None;
        }
        let (draws, culled) = runner.draws();
        let line = format!("STATS {:.3} {draws} {culled} {}", self.time * 1000.0 / self.frames as f32, runner.tree.len());
        self.time = 0.0;
        self.frames = 0;
        Some(line)
    }
}

/// A game played one frame at a time by a host (the editor's Game tab):
/// the host passes input and the frame time, then shows `image()`.
pub struct PlaySession {
    pub host: GameHost,
    pub eng: Engine,
    map: InputMap,
    actions: ActionState,
    tap: OutputTap,
    ticker: StatsTicker,
    /// The project's renderer setting (Auto without a project file). The
    /// session starts on the software renderer; see [`crate::pick_renderer`].
    pub renderer: crate::RendererChoice,
}

impl PlaySession {
    /// Output size: the same 1280×720 game area as the game window.
    pub const SIZE: (usize, usize) = (1280, 720);

    /// Load `scene` (paths relative to the project folder `base`) and read
    /// the project's settings from `base/project.rail` when it exists.
    /// `workers`: extra raster threads (`None` = the tier's choice).
    pub fn start(scene: &Path, base: &Path, tier: QualityTier, workers: Option<usize>) -> Result<PlaySession, String> {
        let mut host = GameHost::load(scene, base)?;
        let mut renderer = crate::RendererChoice::Auto;
        if let Ok(p) = Project::load(&base.join("project.rail").to_string_lossy()) {
            host.apply_project(&p);
            renderer = p.renderer;
        }
        let eng = Engine::with_output(tier, workers, None, Self::SIZE);
        let mut map = InputMap::default_pc();
        host.configure_input(&mut map);
        Ok(PlaySession { host, eng, map, actions: ActionState::default(), tap: OutputTap::default(), ticker: StatsTicker::default(), renderer })
    }

    /// `start` with the quality tier picked for this PC (as the game window does).
    pub fn start_auto(scene: &Path, base: &Path) -> Result<PlaySession, String> {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let tier = QualityTier::detect(rail_app::app::probe_ms(), cores);
        Self::start(scene, base, tier, None)
    }

    /// Run one frame: input, scripts (unless paused), drawing. New output
    /// lines (prints, errors, STATS) are appended to `out`.
    pub fn frame(&mut self, raw: &RawInput, dt: f32, out: &mut Vec<String>) {
        let dt = dt.clamp(0.0, 0.1);
        self.actions.update(&self.map, raw);
        self.host.raw_input(raw);
        self.host.update(dt, &mut self.actions);
        rail_app::draw_frame(&mut self.eng, &mut self.host);
        self.tap.take(&self.host.runner, out);
        if let Some(line) = self.ticker.tick(dt, &self.host.runner) {
            out.push(line);
        }
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.host.runner.paused = paused;
    }

    pub fn paused(&self) -> bool {
        self.host.runner.paused
    }

    /// The last frame: 0xRRGGBB pixels, width, height.
    pub fn image(&self) -> (&[u32], usize, usize) {
        (&self.eng.out, self.eng.out_w, self.eng.out_h)
    }

    /// Stop: scripts get their exit() call; its output goes to `out`.
    pub fn stop(mut self, out: &mut Vec<String>) {
        let r = &mut self.host.runner;
        r.scripts.shutdown(&mut r.tree);
        r.last_error = r.scripts.errors.pop().or(r.last_error.take());
        self.tap.take(&self.host.runner, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sprites_show_their_image_frame_steered_by_scripts() {
        let dir = std::env::temp_dir().join(format!("rail-play-sprites-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A sheet of 4 frames (8 x 8 each): red, green, blue, and white with a
        // black right half (to see the flip).
        let (w, h) = (32usize, 8usize);
        let px: Vec<u32> = (0..w * h)
            .map(|i| match (i % w) / 8 {
                0 => 0xffff_0000,
                1 => 0xff00_ff00,
                2 => 0xff00_00ff,
                _ if (i % w) % 8 < 4 => 0xffff_ffff,
                _ => 0xff00_0000,
            })
            .collect();
        std::fs::write(dir.join("sheet.png"), rail_assets::png::encode(&px, w, h)).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node2D, data: Script(file: "main.rail")),
                (name: "hero", kind: Sprite2D(texture: "sheet.png", size: (1, 1), color: (1, 1, 1), hframes: 4, frame: 1), pos: (640, 360, 0), scale: (40, 40, 1)),
            ])"#,
        )
        .unwrap();
        std::fs::write(dir.join("main.rail"), "func ready():\n    print(\"frame \", $hero.frame, \" of \", $hero.hframes)\nfunc blue():\n    $hero.frame += 1\nfunc turn():\n    $hero.frame = 7\n    $hero.flip_h = true\n").unwrap();
        let mut s = PlaySession::start(&dir.join("main.rscn"), &dir, QualityTier::Low, Some(0)).unwrap();
        let mut out = Vec::new();
        let look = |s: &mut PlaySession, out: &mut Vec<String>| {
            out.clear();
            s.frame(&RawInput::default(), 1.0 / 60.0, out);
            let (px, w, h) = s.image();
            let n = |c: u32| px.iter().filter(|&&p| p & 0xffffff == c).count();
            // Left and right of the middle row: which half is white.
            let at = |dx: i32| px[((h / 2) * w) + (w as i32 / 2 + dx) as usize] & 0xffffff;
            (n(0xff0000), n(0x00ff00), n(0x0000ff), at(-20), at(20))
        };
        let (r, g, b, _, _) = look(&mut s, &mut out);
        assert!(out.iter().any(|l| l.ends_with("frame 1 of 4")), "{out:?}");
        assert!(g > 2000 && r == 0 && b == 0, "frame 1 is green: {r} {g} {b}");
        let root = s.host.runner.ids[0];
        s.host.runner.scripts.bus.calls.push((root, "blue".into(), Vec::new()));
        let (r, g, b, _, _) = look(&mut s, &mut out);
        assert!(b > 2000 && r == 0 && g == 0, "frame 2 is blue: {r} {g} {b}");
        // frame = 7 wraps to 3; flipped, its black half is on the left.
        let root = s.host.runner.ids[0];
        s.host.runner.scripts.bus.calls.push((root, "turn".into(), Vec::new()));
        let (_, _, _, left, right) = look(&mut s, &mut out);
        assert_eq!((left, right), (0x000000, 0xffffff), "flipped frame 3");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn animated_sprites_play_their_animations_from_scripts() {
        let dir = std::env::temp_dir().join(format!("rail-play-anim-sprites-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (w, h) = (32usize, 8usize);
        let px: Vec<u32> = (0..w * h).map(|i| [0xffff_0000, 0xff00_ff00, 0xff00_00ff, 0xffff_ffff][(i % w) / 8]).collect();
        std::fs::write(dir.join("sheet.png"), rail_assets::png::encode(&px, w, h)).unwrap();
        std::fs::write(dir.join("bot.rframes"), "SpriteFrames(animations: [(name: \"spin\", frames: [0, 1], fps: 10, loop: true), (name: \"pop\", frames: [2, 3], fps: 10, loop: false)])").unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node2D, data: Script(file: "main.rail")),
                (name: "bot", kind: AnimatedSprite2D(texture: "sheet.png", size: (1, 1), color: (1, 1, 1), hframes: 4, frames: "bot.rframes", autoplay: "spin"), pos: (640, 360, 0), scale: (40, 40, 1)),
            ])"#,
        )
        .unwrap();
        std::fs::write(dir.join("main.rail"), "func ready():\n    $bot.connect(\"animation_finished\", self, \"_done\")\nfunc pop():\n    $bot.play(\"pop\")\n    print(\"now \", $bot.animation, \" \", $bot.is_playing())\nfunc _done():\n    print(\"done \", $bot.frame)\n").unwrap();
        let mut s = PlaySession::start(&dir.join("main.rscn"), &dir, QualityTier::Low, Some(0)).unwrap();
        let mut out = Vec::new();
        let count = |s: &PlaySession, c: u32| s.image().0.iter().filter(|&&p| p & 0xffffff == c).count();
        s.frame(&RawInput::default(), 1.0 / 60.0, &mut out);
        assert!(count(&s, 0xff0000) > 2000, "autoplay spin starts on red");
        for _ in 0..6 {
            s.frame(&RawInput::default(), 1.0 / 60.0, &mut out);
        }
        assert!(count(&s, 0x00ff00) > 2000, "0.1 s later: green");
        let root = s.host.runner.ids[0];
        s.host.runner.scripts.bus.calls.push((root, "pop".into(), Vec::new()));
        for _ in 0..30 {
            s.frame(&RawInput::default(), 1.0 / 60.0, &mut out);
        }
        assert!(out.iter().any(|l| l.ends_with("now pop true")), "{out:?}");
        assert!(out.iter().any(|l| l.ends_with("done 1")), "the one-shot ended on its last frame: {out:?}");
        assert!(count(&s, 0xffffff) > 2000, "and stays on it (white)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_camera_2d_follows_its_node_inside_its_limits() {
        let dir = std::env::temp_dir().join(format!("rail-play-cam2d-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node2D, data: Script(file: "main.rail")),
                (name: "box", kind: Sprite2D(size: (40, 40), color: (1, 0, 0)), pos: (2000, 300, 0)),
                (name: "cam", kind: Camera2D(zoom: 2, limit_right: 2400), parent: 1),
            ])"#,
        )
        .unwrap();
        std::fs::write(dir.join("main.rail"), "func ready():\n    print(\"center \", $box/cam.get_screen_center_position())\nfunc right():\n    $box.position = Vec2(2390, 300)\n").unwrap();
        let mut s = PlaySession::start(&dir.join("main.rscn"), &dir, QualityTier::Low, Some(0)).unwrap();
        let mut out = Vec::new();
        s.frame(&RawInput::default(), 1.0 / 60.0, &mut out);
        assert!(out.iter().any(|l| l.contains("center (2000.0, 300.0)")), "{out:?}");
        let (px, w, h) = s.image();
        let red = |x: usize, y: usize| px[y * w + x] & 0xffffff == 0xff0000;
        assert!(red(w / 2, h / 2), "the box is in the middle of the screen");
        let n = px.iter().filter(|&&p| p & 0xffffff == 0xff0000).count();
        // zoom 2: the 40 px box covers 80 x 80 design pixels, scaled to the window.
        let scale = (w as f32 / 1280.0).min(h as f32 / 720.0);
        let expect = (80.0 * scale) * (80.0 * scale);
        assert!((n as f32 - expect).abs() < expect * 0.15, "{n} vs {expect}");
        let root = s.host.runner.ids[0];
        s.host.runner.scripts.bus.calls.push((root, "right".into(), Vec::new()));
        s.frame(&RawInput::default(), 1.0 / 60.0, &mut out);
        s.frame(&RawInput::default(), 1.0 / 60.0, &mut out);
        let c = s.host.runner.scripts.bus.view2d.center;
        assert_eq!(c.x, 2400.0 - 320.0, "the view stops at limit_right");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tile_maps_draw_collide_and_change_from_scripts() {
        let dir = std::env::temp_dir().join(format!("rail-play-tiles-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Tileset 2 x 1 of 8 px tiles: 0 red, 1 blue.
        let px: Vec<u32> = (0..16 * 8).map(|i| if i % 16 < 8 { 0xffff_0000 } else { 0xff00_00ff }).collect();
        std::fs::write(dir.join("tiles.png"), rail_assets::png::encode(&px, 16, 8)).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node2D, data: Script(file: "main.rail")),
                (name: "map", kind: TileMap2D(texture: "tiles.png", tile_size: 8, solid: [0], origin: (0, 50), rows: ["0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 1 1 1 1"]), scale: (4, 4, 1)),
                (name: "box", kind: RigidBody2D(), pos: (100, 0, 0)),
                (name: "box_shape", parent: "box", kind: CollisionShape2D(shape: Box(half: (10, 10, 0)))),
                (name: "box2", kind: RigidBody2D(), pos: (700, 0, 0)),
                (name: "box2_shape", parent: "box2", kind: CollisionShape2D(shape: Box(half: (10, 10, 0)))),
            ])"#,
        )
        .unwrap();
        std::fs::write(dir.join("main.rail"), "func ready():\n    print(\"cell \", $map.get_cell(Vec2(3, 50)), \" \", $map.get_cell(Vec2(3, 49)), \" \", $map.local_to_map(Vec2(20, 404)))\nfunc dig():\n    $map.erase_cell(Vec2(2, 50))\n    $map.erase_cell(Vec2(3, 50))\n    $map.set_cell(Vec2(1, 49), 1)\n").unwrap();
        let mut s = PlaySession::start(&dir.join("main.rscn"), &dir, QualityTier::Low, Some(0)).unwrap();
        let mut out = Vec::new();
        for _ in 0..200 {
            s.frame(&RawInput::default(), 1.0 / 60.0, &mut out);
        }
        assert!(out.iter().any(|l| l.ends_with("cell 0 -1 (2.0, 50.0)")), "{out:?}");
        let y = |s: &PlaySession, name: &str| {
            let r = &s.host.runner;
            let id = r.tree.get_node(r.ids[0], name).unwrap();
            r.tree.local(id).unwrap().pos.y
        };
        // The floor's top is at 50 * 8 * 4 = 1600 px; the box rests on it.
        assert!((y(&s, "box") - 1590.0).abs() < 2.0, "{}", y(&s, "box"));
        assert!(y(&s, "box2") > 1700.0, "blue tiles are not solid: it fell through ({})", y(&s, "box2"));
        let (px, _, _) = s.image();
        assert!(px.iter().all(|p| p & 0xffffff != 0xff0000), "the floor is out of view (the window shows 0..720)");
        let root = s.host.runner.ids[0];
        s.host.runner.scripts.bus.calls.push((root, "dig".into(), Vec::new()));
        for _ in 0..60 {
            s.frame(&RawInput::default(), 1.0 / 60.0, &mut out);
        }
        assert!(y(&s, "box") > 1700.0, "the cell under it was dug out: it falls ({})", y(&s, "box"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn particles_2d_burst_from_scripts_and_draw() {
        let dir = std::env::temp_dir().join(format!("rail-play-particles2d-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node2D, data: Script(file: "main.rail")),
                (name: "pop", kind: CPUParticles2D(emitting: false, amount: 50, one_shot: true, lifetime: 1, speed_min: 0, speed_max: 0, gravity: (0, 0, 0), size: 30, size_end: 30, opacity_end: 1, soft: true, color: (0, 1, 0), color_end: (0, 1, 0)), pos: (640, 360, 0)),
            ])"#,
        )
        .unwrap();
        std::fs::write(dir.join("main.rail"), "func go():\n    $pop.emit_burst(10)\n    print(\"amount \", $pop.amount)\n").unwrap();
        let mut s = PlaySession::start(&dir.join("main.rscn"), &dir, QualityTier::Low, Some(0)).unwrap();
        let mut out = Vec::new();
        let green = |s: &PlaySession| s.image().0.iter().filter(|&&p| (p >> 8) & 0xff > 200 && (p >> 16) & 0xff < 60 && p & 0xff < 60).count();
        s.frame(&RawInput::default(), 1.0 / 60.0, &mut out);
        assert_eq!(green(&s), 0, "not emitting");
        let root = s.host.runner.ids[0];
        s.host.runner.scripts.bus.calls.push((root, "go".into(), Vec::new()));
        s.frame(&RawInput::default(), 1.0 / 60.0, &mut out);
        s.frame(&RawInput::default(), 1.0 / 60.0, &mut out);
        assert!(out.iter().any(|l| l.ends_with("amount 50")), "{out:?}");
        let (_, w, h) = s.image();
        let side = 30.0 * (w as f32 / 1280.0).min(h as f32 / 720.0);
        let g = green(&s) as f32;
        assert!(g > side * side * 0.3 && g < side * side, "a 30 px round green particle in the middle: {g} vs {}", side * side);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_debugger_stops_steps_and_shows_variables() {
        use rail_script::v2::debug::{self, Step};
        let dir = std::env::temp_dir().join(format!("rail-play-debug-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rscn"), r#"Scene(name: "main", nodes: [(name: "root", kind: Node2D, data: Script(file: "main.rail"))])"#).unwrap();
        std::fs::write(dir.join("main.rail"), "var n := 0\nfunc update(delta):\n    var a := 1\n    a = add(a)\n    n += a\nfunc add(x):\n    var y := x + 1\n    return y\n").unwrap();
        debug::reset();
        debug::set_breakpoints(vec![("main.rail".into(), 4)]);
        let mut s = PlaySession::start(&dir.join("main.rscn"), &dir, QualityTier::Low, Some(0)).unwrap();
        let mut out = Vec::new();
        let raw = RawInput::default();
        s.frame(&raw, 1.0 / 60.0, &mut out);
        let p = debug::paused().expect("stopped at the breakpoint");
        assert_eq!((p.file.as_str(), p.line, p.at_breakpoint), ("main.rail", 4, true));
        assert_eq!(p.locals[0].0, "delta", "parameters first");
        assert_eq!(p.locals[1], ("a".to_string(), "1".to_string()));
        assert_eq!(p.members, vec![("n".to_string(), "0".to_string())]);
        assert_eq!(p.stack.len(), 1);
        // The game waits while stopped.
        s.frame(&raw, 1.0 / 60.0, &mut out);
        assert_eq!(debug::paused().map(|p| p.line), Some(4));
        debug::request(Step::Into);
        s.frame(&raw, 1.0 / 60.0, &mut out);
        let p = debug::paused().unwrap();
        assert_eq!((p.line, p.stack.len(), p.at_breakpoint), (7, 2, false), "into add()");
        assert_eq!(p.locals, vec![("x".to_string(), "1".to_string())]);
        assert_eq!(p.stack[0].0, "update");
        debug::request(Step::Out);
        s.frame(&raw, 1.0 / 60.0, &mut out);
        let p = debug::paused().unwrap();
        assert_eq!((p.line, p.stack.len()), (4, 1), "back in update, finishing the line that called add()");
        debug::request(Step::Over);
        s.frame(&raw, 1.0 / 60.0, &mut out);
        let p = debug::paused().unwrap();
        assert_eq!(p.line, 5);
        assert_eq!(p.locals[1], ("a".to_string(), "2".to_string()));
        debug::set_breakpoints(Vec::new());
        debug::request(Step::Continue);
        s.frame(&raw, 1.0 / 60.0, &mut out);
        assert!(debug::paused().is_none());
        let root = s.host.runner.ids[0];
        let n = s.host.runner.scripts.v2_var(root, "n");
        assert!(matches!(n, Some(rail_script::v2::Val::Int(k)) if k >= 2), "{n:?}");
        debug::reset();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_game_is_debugged_from_another_program_over_the_link() {
        use rail_script::v2::debug::{self, Step};
        use rail_script::v2::debug_link::{EditorLink, GameLink};
        let dir = std::env::temp_dir().join(format!("rail-play-remote-debug-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rscn"), r#"Scene(name: "main", nodes: [(name: "root", kind: Node2D, data: Script(file: "main.rail"))])"#).unwrap();
        std::fs::write(dir.join("main.rail"), "var n := 0\nfunc update(delta):\n    var a := 1\n    a += 1\n    n += a\n").unwrap();
        let mut ed = EditorLink::listen(rail_script::v2::debug_link::DEFAULT_PORT + 80).unwrap();
        ed.set_breakpoints(&[("main.rail".into(), 4)]);
        let addr = ed.address();
        // The "game program" runs on its own thread, like rail-run.
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let game_dir = dir.clone();
        let game = std::thread::spawn(move || {
            debug::reset();
            let mut link = GameLink::connect(&addr, "Remote").unwrap();
            let mut s = PlaySession::start(&game_dir.join("main.rscn"), &game_dir, QualityTier::Low, Some(0)).unwrap();
            let mut out = Vec::new();
            while stop_rx.try_recv().is_err() {
                link.pump();
                s.frame(&RawInput::default(), 1.0 / 60.0, &mut out);
                link.pump();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let root = s.host.runner.ids[0];
            match s.host.runner.scripts.v2_var(root, "n") {
                Some(rail_script::v2::Val::Int(k)) => k,
                _ => -1,
            }
        });
        let wait = |ed: &mut EditorLink, want: &dyn Fn(&EditorLink) -> bool| {
            for _ in 0..2000 {
                ed.poll();
                if want(ed) {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            false
        };
        assert!(wait(&mut ed, &|e| e.paused.is_some()), "stopped at the breakpoint in the other program");
        let p = ed.paused.clone().unwrap();
        assert_eq!((p.file.as_str(), p.line, p.at_breakpoint), ("main.rail", 4, true));
        assert_eq!(p.locals[1], ("a".to_string(), "1".to_string()));
        assert_eq!(p.members, vec![("n".to_string(), "0".to_string())]);
        ed.step(Step::Over);
        assert!(wait(&mut ed, &|e| e.paused.as_ref().is_some_and(|p| p.line == 5)), "stepped to line 5");
        assert_eq!(ed.paused.as_ref().unwrap().locals[1], ("a".to_string(), "2".to_string()));
        ed.set_breakpoints(&[]);
        ed.step(Step::Continue);
        assert!(wait(&mut ed, &|e| e.paused.is_none()));
        std::thread::sleep(std::time::Duration::from_millis(50));
        stop_tx.send(()).unwrap();
        let n = game.join().unwrap();
        assert!(n >= 4, "the game ran on: {n}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn visible_collision_shapes_draw_over_the_game() {
        let dir = std::env::temp_dir().join(format!("rail-play-shapes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", nodes: [
                (name: "root", kind: Node3D),
                (name: "cam", kind: Camera(fov: 1, near: 0.1, far: 100, current: true), pos: (0, 1, 8)),
                (name: "ground", kind: StaticBody()),
                (name: "ground_shape", parent: "ground", kind: CollisionShape(shape: Box(half: (2, 0.5, 2)))),
                (name: "ball", kind: RigidBody(gravity_scale: 0), pos: (0, 2, 0)),
                (name: "ball_shape", parent: "ball", kind: CollisionShape(shape: Sphere(radius: 0.5))),
                (name: "zone", kind: Area(half: (0.5, 0.5, 0.5)), pos: (2, 2, 0)),
            ])"#,
        )
        .unwrap();
        let count = |collisions: bool| {
            let mut s = PlaySession::start(&dir.join("main.rscn"), &dir, QualityTier::Low, Some(0)).unwrap();
            s.host.collisions = collisions;
            let mut out = Vec::new();
            s.frame(&RawInput::default(), 1.0 / 60.0, &mut out);
            let (px, _, _) = s.image();
            let n = |c: u32| px.iter().filter(|&&p| p & 0xffffff == c).count();
            (n(crate::debug_shapes::BODY_COLOR), n(crate::debug_shapes::AREA_COLOR))
        };
        assert_eq!(count(false), (0, 0));
        let (body, area) = count(true);
        assert!(body > 500 && area > 100, "wireframes drawn: {body} {area}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn play_session_runs_scripts_draws_and_reports_output() {
        let dir = std::env::temp_dir().join(format!("rail-play-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("scripts")).unwrap();
        std::fs::write(dir.join("project.rail"), "Project(name: \"t\", main_scene: \"main.rscn\", clear_color: 0x112233, input: [(\"fire\", [\"F\"])])").unwrap();
        std::fs::write(
            dir.join("main.rscn"),
            r#"Scene(name: "main", resources: {"box": Cuboid(half: (1, 1, 1), color: (0.8, 0.3, 0.2))},
            nodes: [
                (name: "root", kind: Node3D),
                (name: "cam", kind: Camera(fov: 1, near: 0.1, far: 100, current: true), pos: (0, 2, 10)),
                (name: "a", kind: MeshInstance(mesh: "box"), data: Script(file: "scripts/mover.rail")),
            ])"#,
        )
        .unwrap();
        std::fs::write(dir.join("scripts/mover.rail"), "fn ready() { println!(\"hello\") }\nfn process(dt) { set_pos(pos() + vec3(1, 0, 0) * dt) }").unwrap();
        let mut s = PlaySession::start(&dir.join("main.rscn"), &dir, QualityTier::Low, Some(0)).unwrap();
        assert_eq!(s.host.runner.clear_color, 0x112233, "project settings applied");
        assert!(s.map.find("fire").is_some(), "project input map applied");
        let raw = RawInput::default();
        let mut out = Vec::new();
        for _ in 0..30 {
            s.frame(&raw, 1.0 / 60.0, &mut out);
        }
        assert!(out.iter().any(|l| l.ends_with("hello")), "{out:?}");
        assert!(out.iter().any(|l| l.starts_with("STATS ")), "{out:?}");
        assert!(!out.iter().any(|l| l.starts_with("ERROR")), "{out:?}");
        let x = s.host.runner.tree.local(s.host.runner.ids[2]).unwrap().pos.x;
        assert!(x > 0.3, "script ran: {x}");
        let (px, w, h) = s.image();
        assert_eq!((w, h), PlaySession::SIZE);
        assert!(px.iter().any(|&p| p & 0xffffff != 0x112233), "something was drawn");
        // Paused: the script stops moving the node, the frame still draws.
        s.set_paused(true);
        s.frame(&raw, 1.0 / 60.0, &mut out);
        let x2 = s.host.runner.tree.local(s.host.runner.ids[2]).unwrap().pos.x;
        s.frame(&raw, 1.0 / 60.0, &mut out);
        assert_eq!(x2, s.host.runner.tree.local(s.host.runner.ids[2]).unwrap().pos.x);
        s.stop(&mut out);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
