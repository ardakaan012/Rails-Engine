//! The editor's 3D view: an orbit camera, an off-screen render of the scene
//! with the engine's own software rasterizer, picking (which object is under
//! the mouse), and projection of 3D points for overlays (grid, gizmos).

use crate::scene::EditScene;
use rail_math::{Mat4, Vec3, Vec4};
use rail_raster::{replay, FrameParams, Framebuffer, Renderer, RendererConfig};
use rail_render::DrawList;
use rail_scene::{scene_sun, NodeId, NodeKind, Shape};

/// Godot-style editor camera: orbits around a target point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrbitCamera {
    pub target: Vec3,
    /// Turn around the vertical axis (radians).
    pub yaw: f32,
    /// Look up/down (radians, negative = looking down).
    pub pitch: f32,
    pub distance: f32,
    /// Vertical field of view (radians).
    pub fov: f32,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        OrbitCamera { target: Vec3::ZERO, yaw: 0.6, pitch: -0.45, distance: 9.0, fov: 1.0 }
    }
}

impl OrbitCamera {
    pub fn eye(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        self.target + Vec3::new(sy * cp, -sp, cy * cp) * self.distance
    }

    pub fn forward(&self) -> Vec3 {
        (self.target - self.eye()).normalize_or_zero()
    }

    pub fn view(&self) -> Mat4 {
        Mat4::look_at_rh(self.eye(), self.target, Vec3::Y)
    }

    pub fn proj(&self, aspect: f32) -> Mat4 {
        Mat4::perspective_rh(self.fov, aspect.max(0.01), 0.05, 2000.0)
    }

    /// Orbit by a mouse drag of (dx, dy) pixels.
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx * 0.008;
        self.pitch = (self.pitch - dy * 0.008).clamp(-1.55, 1.55);
    }

    /// Slide the view by a mouse drag of (dx, dy) pixels in a view `height` px tall.
    pub fn pan(&mut self, dx: f32, dy: f32, height: f32) {
        let per_px = self.distance * 2.0 * (self.fov * 0.5).tan() / height.max(1.0);
        let fwd = self.forward();
        let right = fwd.cross(Vec3::Y).normalize_or_zero();
        let up = right.cross(fwd).normalize_or_zero();
        self.target += (right * -dx + up * dy) * per_px;
    }

    /// Zoom in (positive steps) or out (negative).
    pub fn zoom(&mut self, steps: f32) {
        self.distance = (self.distance * 0.88f32.powf(steps)).clamp(0.2, 5000.0);
    }

    /// Right / up (world) / forward unit vectors of the view, for flying.
    pub fn axes(&self) -> (Vec3, Vec3, Vec3) {
        let fwd = self.forward();
        let right = fwd.cross(Vec3::Y).normalize_or_zero();
        (right, Vec3::Y, fwd)
    }

    /// Fly-mode look (right mouse held): turn the view by a mouse move of
    /// (dx, dy) points, around the camera itself (the eye stays put).
    pub fn look(&mut self, dx: f32, dy: f32) {
        let eye = self.eye();
        self.yaw -= dx * LOOK_SPEED;
        self.pitch = (self.pitch - dy * LOOK_SPEED).clamp(-1.55, 1.55);
        // Keep the eye: the point looked at moves instead.
        self.target = eye + self.forward_dir() * self.distance;
    }

    /// Fly-mode move: `local` = (right, up, forward) in metres. Up is the
    /// world's up (Q / E), like Unity and Godot.
    pub fn fly(&mut self, local: Vec3) {
        let (right, up, fwd) = self.axes();
        self.target += right * local.x + up * local.y + fwd * local.z;
    }

    /// Orbit around `pivot` (Alt + left drag around the selection): the
    /// camera stays where it is and from then on turns around the pivot.
    pub fn orbit_around(&mut self, pivot: Vec3, dx: f32, dy: f32) {
        if (self.target - pivot).length() > 1e-4 {
            self.set_eye_target(self.eye(), pivot);
        }
        self.orbit(dx, dy);
    }

    /// Place the camera at `eye`, looking at `target`.
    pub fn set_eye_target(&mut self, eye: Vec3, target: Vec3) {
        let off = eye - target;
        let d = off.length();
        if d < 1e-4 {
            self.target = target;
            return;
        }
        self.target = target;
        self.distance = d.clamp(0.2, 5000.0);
        self.pitch = (-off.y / d).clamp(-1.0, 1.0).asin().clamp(-1.55, 1.55);
        self.yaw = off.x.atan2(off.z);
    }

    /// Forward from yaw/pitch alone (no target needed).
    fn forward_dir(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        -Vec3::new(sy * cp, -sp, cy * cp)
    }

    /// Look at a point from a distance that shows `radius` around it.
    pub fn focus(&mut self, center: Vec3, radius: f32) {
        self.target = center;
        self.distance = (radius.max(0.25) * 3.0).clamp(1.5, 5000.0);
    }

    /// Ray through a point of the view. `(u, v)` in pixels from the top-left
    /// of a `w`×`h` view. Returns (origin, unit direction).
    pub fn ray(&self, u: f32, v: f32, w: f32, h: f32) -> (Vec3, Vec3) {
        let inv = (self.proj(w / h.max(1.0)) * self.view()).inverse();
        let nx = u / w.max(1.0) * 2.0 - 1.0;
        let ny = 1.0 - v / h.max(1.0) * 2.0;
        let unproject = |z: f32| {
            let p = inv.mul_vec4(Vec4::new(nx, ny, z, 1.0));
            Vec3::new(p.x, p.y, p.z) * (1.0 / p.w)
        };
        let a = unproject(0.0);
        let b = unproject(1.0);
        (self.eye(), (b - a).normalize_or_zero())
    }

    /// Where something dropped at pixel (u, v) lands: the ground (y = 0)
    /// under the mouse, or the point the camera looks at when the mouse is
    /// over the sky or the ground is very far away.
    pub fn drop_point(&self, u: f32, v: f32, w: f32, h: f32) -> Vec3 {
        let (o, d) = self.ray(u, v, w, h);
        if d.y < -1e-4 {
            let t = -o.y / d.y;
            if t > 0.0 && t <= (self.distance * 20.0).max(100.0) {
                return o + d * t;
            }
        }
        self.target
    }
}

/// Radians per point of mouse movement when looking around (fly mode).
pub const LOOK_SPEED: f32 = 0.005;
/// Default fly speed (metres per second) and its limits.
pub const FLY_SPEED: f32 = 5.0;
pub const FLY_SPEED_RANGE: (f32, f32) = (0.1, 500.0);
/// Shift while flying: this much faster.
pub const FLY_FAST: f32 = 4.0;

/// The fly speed after `steps` wheel notches (up: faster), 20% per notch.
pub fn fly_speed_step(speed: f32, steps: f32) -> f32 {
    (speed * 1.2f32.powf(steps)).clamp(FLY_SPEED_RANGE.0, FLY_SPEED_RANGE.1)
}

/// Projects world points into a view's pixel coordinates.
#[derive(Clone, Copy, Debug)]
pub struct Projector {
    pub view_proj: Mat4,
    pub w: f32,
    pub h: f32,
}

/// Nodes of a 3D scene whose origin is inside the screen rectangle
/// (x0, y0)-(x1, y1) of a view (box selection); the root and 2D nodes and
/// UI controls are left out, and each instanced scene counts once.
pub fn nodes_in_box(scene: &crate::scene::EditScene, pr: &Projector, a: (f32, f32), b: (f32, f32)) -> Vec<rail_scene::NodeId> {
    let (x0, x1) = (a.0.min(b.0), a.0.max(b.0));
    let (y0, y1) = (a.1.min(b.1), a.1.max(b.1));
    let mut out = Vec::new();
    for n in scene.subtree(scene.root) {
        if n == scene.root || scene.kind_of(n).is_none_or(|k| crate::nodes::is_2d(&k) || matches!(k, rail_scene::NodeKind::Control { .. })) {
            continue;
        }
        if !scene.tree.get(n).is_some_and(|x| x.visible_in_tree()) {
            continue;
        }
        let Some((x, y)) = pr.point(scene.global(n).transform_point(Vec3::ZERO)) else { continue };
        if x >= x0 && x <= x1 && y >= y0 && y <= y1 {
            let t = scene.pick_target(n);
            if !out.contains(&t) {
                out.push(t);
            }
        }
    }
    out
}

impl Projector {
    pub fn new(cam: &OrbitCamera, w: f32, h: f32) -> Projector {
        Projector { view_proj: cam.proj(w / h.max(1.0)) * cam.view(), w, h }
    }

    fn clip(&self, p: Vec3) -> Vec4 {
        self.view_proj.mul_vec4(Vec4::new(p.x, p.y, p.z, 1.0))
    }

    fn screen_of(&self, c: Vec4) -> (f32, f32) {
        let inv = 1.0 / c.w;
        ((c.x * inv * 0.5 + 0.5) * self.w, (1.0 - (c.y * inv * 0.5 + 0.5)) * self.h)
    }

    /// Pixel position of a point, or None when it is behind the camera.
    pub fn point(&self, p: Vec3) -> Option<(f32, f32)> {
        let c = self.clip(p);
        (c.w > 0.05).then(|| self.screen_of(c))
    }

    /// A 3D line segment in pixels, cut where it goes behind the camera.
    pub fn segment(&self, a: Vec3, b: Vec3) -> Option<((f32, f32), (f32, f32))> {
        let (mut ca, mut cb) = (self.clip(a), self.clip(b));
        const NEAR: f32 = 0.05;
        if ca.w < NEAR && cb.w < NEAR {
            return None;
        }
        let lerp = |p: Vec4, q: Vec4, t: f32| p + (q - p) * t;
        if ca.w < NEAR {
            ca = lerp(ca, cb, (NEAR - ca.w) / (cb.w - ca.w));
        } else if cb.w < NEAR {
            cb = lerp(cb, ca, (NEAR - cb.w) / (ca.w - cb.w));
        }
        Some((self.screen_of(ca), self.screen_of(cb)))
    }
}

/// Off-screen renderer for the editor's view of a scene.
pub struct SceneView {
    fb: Framebuffer,
    r: Renderer,
    list: DrawList,
    xmap: Vec<u32>,
    /// Last rendered image, 0x00RRGGBB, `width * height`.
    pub pixels: Vec<u32>,
    pub width: usize,
    pub height: usize,
    /// Clear color, 0x00RRGGBB (the editor sets it from the theme).
    pub background: u32,
    /// Draw on the GPU (the game's look: soft shadows, SSAO, bloom, ...)
    /// when the editor gives one; the software renderer otherwise.
    pub gpu: Option<Box<dyn rail_render::RenderBackend>>,
    /// When the view was made: wind sways with the time since.
    started: std::time::Instant,
}

impl Default for SceneView {
    fn default() -> Self {
        Self::new()
    }
}

/// Default clear color (Rail Black's viewport background).
pub const BACKGROUND: u32 = 0x0016171a;

impl SceneView {
    pub fn new() -> SceneView {
        SceneView { fb: Framebuffer::new(64, 64, 1), r: Renderer::new(RendererConfig::default()), list: DrawList::with_capacity(4096), xmap: Vec::new(), pixels: Vec::new(), width: 0, height: 0, background: BACKGROUND, gpu: None, started: std::time::Instant::now() }
    }

    /// Render `scene` as seen from `view`/`proj` into `pixels` (w×h).
    pub fn render(&mut self, scene: &EditScene, view: &Mat4, proj: &Mat4, w: usize, h: usize) {
        let (w, h) = (w.clamp(4, 4096), h.clamp(4, 4096));
        let (mw, mh) = self.fb.max_size();
        if w > mw || h > mh {
            self.fb = Framebuffer::new(w.max(mw), h.max(mh), 1);
        }
        self.fb.set_size(w, h);
        self.apply_lights(scene);
        rail_scene::scene_local_lights(&scene.tree, view.inverse().transform_point(Vec3::ZERO), &mut self.r.local_lights);
        let mut params = FrameParams { width: w, height: h, clear_color: self.background, fog_start: 400.0, fog_end: 2000.0, ..Default::default() };
        params.sky = scene_sky(scene, view, proj);
        // The scene's look, as far as the software renderer draws it:
        // the filmic tone curve and ambient light from the sky.
        let look = rail_scene::scene_look(&scene.tree);
        params.tone = rail_raster::ToneCurve::for_look(&look);
        params.height_fog = look.fog;
        params.wind = look.wind;
        params.time = self.started.elapsed().as_secs_f32();
        self.r.sky_ambient = scene_sky_ambient(scene).and_then(|desc| rail_raster::sky_ambient_for(Some(&desc), &look));
        self.r.begin_frame(view, proj, params);
        self.list.clear();
        self.list.ensure_capacity(4096 + rail_scene::multimesh_draws(&scene.tree));
        rail_scene::collect_draws_meshes_lit(&scene.tree, &scene.meshes, Some(scene.lib.materials()), scene.shown_lightmaps(), &mut self.list);
        if !scene.particles.is_empty() {
            self.list.ensure_capacity(4096 + scene.particles.capacity());
            scene.particles.collect(&scene.tree, view, scene.particle_look, &mut self.list);
        }
        if let Some((card, atlas)) = scene.cards {
            let font = rail_ui::SdfFont::builtin();
            let glyph = |c: char| font.card_glyph(c);
            let cf = atlas.map(|t| rail_scene::CardFont { texture: t, em: font.em, ascent: font.ascent, line_height: font.line_height, glyph: &glyph });
            let n: usize = scene.tree.iter().map(|(id, n)| match n.kind {
                NodeKind::Label3D { .. } => scene.tree.text(id).chars().count(),
                NodeKind::Sprite3D { .. } | NodeKind::Decal { .. } => 1,
                _ => 0,
            }).sum();
            self.list.ensure_capacity(self.list.len() + n + 64);
            rail_scene::collect_cards(&scene.tree, scene.lib.texture_store(), view, card, cf.as_ref(), &mut self.list);
        }
        self.width = w;
        self.height = h;
        if self.render_gpu(scene, view, proj, look, params.clear_color) {
            return;
        }
        self.r.set_textures(Some(scene.lib.textures()));
        replay(&mut self.r, &scene.meshes, &self.list);
        self.r.flush(&mut self.fb);
        self.pixels.resize(w * h, 0);
        self.xmap.resize(w, 0);
        self.fb.blit_scaled(&mut self.pixels, w, h, &mut self.xmap);
        self.width = w;
        self.height = h;
    }

    /// The same frame on the GPU, read back into `pixels` (false: no GPU,
    /// or it could not; the software renderer draws it then).
    fn render_gpu(&mut self, scene: &EditScene, view: &Mat4, proj: &Mat4, look: rail_render::Look, clear: u32) -> bool {
        let (w, h) = (self.width, self.height);
        let Some(g) = self.gpu.as_mut() else { return false };
        let mut sky = scene_sky_ambient(scene);
        if let (Some(s), Some(sun)) = (sky.as_mut(), scene_sun(&scene.tree)) {
            let c = sun.color * (1.0 / rail_scene::SUN_SCALE);
            s.sun_color = c * (1.0 / c.x.max(c.y).max(c.z).max(1.0));
            s.sun_degrees = match rail_scene::scene_environment(&scene.tree) {
                Some((rail_scene::Sky::Gradient { sun_size, .. }, _)) => sun_size,
                _ => 0.0,
            };
        }
        let desc = rail_render::FrameDesc {
            view: *view,
            proj: *proj,
            clear_color: clear,
            fog_color: Vec3::new(((clear >> 16) & 255) as f32 / 255.0, ((clear >> 8) & 255) as f32 / 255.0, (clear & 255) as f32 / 255.0),
            fog_start: 400.0,
            fog_end: 2000.0,
            visibility: None,
            dither: false,
            light: rail_render::Lighting { dir: self.r.light_dir, color: self.r.light_color, ambient: self.r.ambient },
            shadow: self.r.shadow,
            sky,
            look,
            local_lights: self.r.local_lights,
            time: self.started.elapsed().as_secs_f32(),
        };
        g.set_textures(Some(scene.lib.textures()));
        if g.size() != (w, h) {
            g.resize(w, h);
        }
        g.render(&desc, &scene.meshes, &self.list);
        self.pixels.resize(w * h, 0);
        if g.read_pixels(&mut self.pixels, w, h) {
            return true;
        }
        // It cannot read back: software from now on.
        self.gpu = None;
        false
    }

    /// Light the view with the scene's first DirectionalLight3D (the same
    /// light the game uses), or with a default editor light when it has none.
    fn apply_lights(&mut self, scene: &EditScene) {
        let sun = scene_sun(&scene.tree);
        // Shadows as in the game (medium quality).
        self.r.shadow = sun.filter(|s| s.shadow).map(|_| rail_raster::ShadowSettings { size: 1024, distance: 40.0 });
        match sun {
            Some(sun) => {
                self.r.light_dir = sun.to_light;
                self.r.light_color = sun.color;
                self.r.ambient = Vec3::splat(0.25);
            }
            None => {
                self.r.light_dir = Vec3::new(0.4, 0.8, 0.3).normalize();
                self.r.light_color = Vec3::splat(0.85);
                self.r.ambient = Vec3::splat(0.3);
            }
        }
    }
}

/// The scene's sky (its first WorldEnvironment), as the game draws it.
fn scene_sky(scene: &EditScene, view: &Mat4, proj: &Mat4) -> Option<rail_raster::SkyDraw> {
    let (sky, energy) = rail_scene::scene_environment(&scene.tree)?;
    let (kind, sun_size) = match sky {
        rail_scene::Sky::Gradient { top, horizon, ground, sun_size } => (rail_raster::SkyKind::Gradient { top, horizon, ground }, sun_size),
        rail_scene::Sky::Panorama { texture } => (rail_raster::SkyKind::Panorama(rail_render::TextureHandle(texture)), 0.0),
    };
    let (dir, color) = match scene_sun(&scene.tree) {
        Some(s) => {
            let c = s.color * (1.0 / rail_scene::SUN_SCALE);
            let m = c.x.max(c.y).max(c.z).max(1.0);
            (s.to_light, c * (1.0 / m))
        }
        None => (Vec3::new(0.4, 0.8, 0.3).normalize(), Vec3::ONE),
    };
    Some(rail_raster::SkyDraw::new(kind, energy, view, proj, dir, color, sun_size))
}

/// The scene's sky as a renderer description (for its ambient colors).
fn scene_sky_ambient(scene: &EditScene) -> Option<rail_render::SkyDesc> {
    let (sky, energy) = rail_scene::scene_environment(&scene.tree)?;
    let kind = match sky {
        rail_scene::Sky::Gradient { top, horizon, ground, .. } => rail_render::SkyKind::Gradient { top, horizon, ground },
        rail_scene::Sky::Panorama { texture } => rail_render::SkyKind::Panorama(rail_render::TextureHandle(texture)),
    };
    let ambient = match kind {
        rail_render::SkyKind::Panorama(t) => scene.lib.textures().get(t).map(rail_render::env::panorama_ambient),
        k => rail_render::sky_ambient_colors(&k),
    };
    Some(rail_render::SkyDesc { kind, energy, sun_color: Vec3::ONE, sun_degrees: 0.0, ambient })
}

/// What a Camera3D node sees: (view, projection) for an image of `aspect`
/// (width / height). `None` when the node is not a camera.
pub fn camera_preview(scene: &EditScene, n: NodeId, aspect: f32) -> Option<(Mat4, Mat4)> {
    match scene.kind_of(n)? {
        NodeKind::Camera { fov, near, far, .. } => {
            let view = scene.global(n).inverse();
            let near = near.max(0.001);
            Some((view, Mat4::perspective_rh(fov.clamp(0.05, 3.0), aspect.max(0.01), near, far.max(near + 0.01))))
        }
        _ => None,
    }
}

/// Ray vs triangle (Möller–Trumbore); distance along the ray.
fn ray_tri(o: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let e1 = b - a;
    let e2 = c - a;
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-9 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - a;
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (t > 1e-5).then_some(t)
}

/// Ray vs box (-half..half); distance along the ray.
fn ray_box(o: Vec3, d: Vec3, half: Vec3) -> Option<f32> {
    let (mut t0, mut t1) = (0.0f32, f32::INFINITY);
    for i in 0..3 {
        let (oi, di, hi) = (o.get(i), d.get(i), half.get(i));
        if di.abs() < 1e-9 {
            if oi < -hi || oi > hi {
                return None;
            }
        } else {
            let (a, b) = ((-hi - oi) / di, (hi - oi) / di);
            t0 = t0.max(a.min(b));
            t1 = t1.min(a.max(b));
            if t0 > t1 {
                return None;
            }
        }
    }
    Some(t0)
}

/// The nearest visible mesh or area hit by a world-space ray.
pub fn pick(scene: &EditScene, origin: Vec3, dir: Vec3) -> Option<(NodeId, f32)> {
    let mut best: Option<(NodeId, f32)> = None;
    for n in scene.subtree(scene.root) {
        let Some(node) = scene.tree.get(n) else { continue };
        if !node.visible_in_tree() {
            continue;
        }
        let g = scene.global(n);
        let inv = g.inverse();
        let lo = inv.transform_point(origin);
        let ld = inv.transform_vector(dir);
        let local_hit = match node.kind {
            NodeKind::MeshInstance { mesh, .. } => {
                let Some(m) = scene.meshes.get(mesh) else { continue };
                // Quick reject with the bounding sphere.
                let oc = lo - m.bounds_center;
                let ldn = ld.normalize_or_zero();
                let b = oc.dot(ldn);
                if oc.dot(oc) - b * b > m.bounds_radius * m.bounds_radius + 1e-4 && oc.length() > m.bounds_radius {
                    continue;
                }
                let mut hit: Option<f32> = None;
                for tri in m.indices.chunks_exact(3) {
                    let v = |i: u32| m.vertices[i as usize].pos;
                    if let Some(t) = ray_tri(lo, ld, v(tri[0]), v(tri[1]), v(tri[2])) {
                        hit = Some(hit.map_or(t, |h: f32| h.min(t)));
                    }
                }
                hit
            }
            NodeKind::Area { half, .. } => ray_box(lo, ld, half),
            NodeKind::CollisionShape { shape, flat: false, .. } => shape.bounds().and_then(|(a, b)| ray_box(lo - (a + b) * 0.5, ld, (b - a) * 0.5)),
            _ => None,
        };
        if let Some(t) = local_hit {
            let world = g.transform_point(lo + ld * t);
            let dist = (world - origin).length();
            if best.is_none_or(|(_, d)| dist < d) {
                best = Some((n, dist));
            }
        }
    }
    best
}

/// World-space box around a node (for focusing and the selection outline):
/// the 8 corners of its local bounds, transformed.
pub fn node_box(scene: &EditScene, n: NodeId) -> Option<[Vec3; 8]> {
    let (lo, hi) = match scene.kind_of(n)? {
        NodeKind::MeshInstance { mesh, .. } => {
            let m = scene.meshes.get(mesh)?;
            let mut lo = Vec3::splat(f32::INFINITY);
            let mut hi = Vec3::splat(f32::NEG_INFINITY);
            for v in &m.vertices {
                lo = Vec3::new(lo.x.min(v.pos.x), lo.y.min(v.pos.y), lo.z.min(v.pos.z));
                hi = Vec3::new(hi.x.max(v.pos.x), hi.y.max(v.pos.y), hi.z.max(v.pos.z));
            }
            if m.vertices.is_empty() {
                return None;
            }
            (lo, hi)
        }
        NodeKind::Area { half, .. } => (-half, half),
        NodeKind::CollisionShape { shape, .. } => shape.bounds()?,
        _ => return None,
    };
    let g = scene.global(n);
    let mut out = [Vec3::ZERO; 8];
    for (i, o) in out.iter_mut().enumerate() {
        let p = Vec3::new(if i & 1 == 0 { lo.x } else { hi.x }, if i & 2 == 0 { lo.y } else { hi.y }, if i & 4 == 0 { lo.z } else { hi.z });
        *o = g.transform_point(p);
    }
    Some(out)
}

/// Wireframe of a collision shape in its node's local space (3D: boxes,
/// three circles for a sphere, rings and side lines for a capsule; 2D: the
/// outline in the XY plane). Mesh shapes have no wireframe of their own.
pub fn shape_wire(shape: &Shape, flat: bool) -> Vec<(Vec3, Vec3)> {
    const SEG: usize = 32;
    let mut out = Vec::new();
    let circle = |out: &mut Vec<(Vec3, Vec3)>, c: Vec3, r: f32, a: Vec3, b: Vec3, from: f32, to: f32| {
        let n = ((to - from).abs() / std::f32::consts::TAU * SEG as f32).ceil().max(2.0) as usize;
        let p = |t: f32| c + a * (r * t.cos()) + b * (r * t.sin());
        for i in 0..n {
            let t0 = from + (to - from) * i as f32 / n as f32;
            let t1 = from + (to - from) * (i + 1) as f32 / n as f32;
            out.push((p(t0), p(t1)));
        }
    };
    let (x, y, z) = (Vec3::X, Vec3::Y, Vec3::Z);
    let tau = std::f32::consts::TAU;
    let pi = std::f32::consts::PI;
    match *shape {
        Shape::Box { half } => {
            if flat {
                let c = [Vec3::new(-half.x, -half.y, 0.0), Vec3::new(half.x, -half.y, 0.0), Vec3::new(half.x, half.y, 0.0), Vec3::new(-half.x, half.y, 0.0)];
                for i in 0..4 {
                    out.push((c[i], c[(i + 1) % 4]));
                }
            } else {
                let corner = |i: usize| Vec3::new(if i & 1 == 0 { -half.x } else { half.x }, if i & 2 == 0 { -half.y } else { half.y }, if i & 4 == 0 { -half.z } else { half.z });
                for (a, b) in BOX_EDGES {
                    out.push((corner(a), corner(b)));
                }
            }
        }
        Shape::Sphere { radius } => {
            circle(&mut out, Vec3::ZERO, radius, x, y, 0.0, tau);
            if !flat {
                circle(&mut out, Vec3::ZERO, radius, x, z, 0.0, tau);
                circle(&mut out, Vec3::ZERO, radius, y, z, 0.0, tau);
            }
        }
        Shape::Capsule { radius, height } => {
            let h = (height * 0.5 - radius).max(0.0);
            let (top, bottom) = (y * h, y * -h);
            // Round ends (half circles) and the straight sides.
            circle(&mut out, top, radius, x, y, 0.0, pi);
            circle(&mut out, bottom, radius, x, y, pi, tau);
            out.push((top + x * radius, bottom + x * radius));
            out.push((top - x * radius, bottom - x * radius));
            if !flat {
                circle(&mut out, top, radius, z, y, 0.0, pi);
                circle(&mut out, bottom, radius, z, y, pi, tau);
                circle(&mut out, top, radius, x, z, 0.0, tau);
                circle(&mut out, bottom, radius, x, z, 0.0, tau);
                out.push((top + z * radius, bottom + z * radius));
                out.push((top - z * radius, bottom - z * radius));
            }
        }
        Shape::Mesh => {}
    }
    out
}

/// The 12 edges of a box from `node_box`, as corner index pairs.
/// Wireframe of where a Particles3D node's particles start (its node's
/// local space): the emission shape (a small cross for a point) and an
/// arrow along the direction they fly in.
pub fn emission_wire(p: &rail_scene::EmitterParams) -> Vec<(Vec3, Vec3)> {
    use rail_scene::EmitShape;
    let mut out = match p.shape {
        EmitShape::Point => {
            let s = 0.1;
            vec![(Vec3::new(-s, 0.0, 0.0), Vec3::new(s, 0.0, 0.0)), (Vec3::new(0.0, -s, 0.0), Vec3::new(0.0, s, 0.0)), (Vec3::new(0.0, 0.0, -s), Vec3::new(0.0, 0.0, s))]
        }
        EmitShape::Sphere { radius } => shape_wire(&Shape::Sphere { radius }, false),
        EmitShape::Box { half } => shape_wire(&Shape::Box { half }, false),
        EmitShape::Ring { radius } => {
            const SEG: usize = 32;
            let at = |i: usize| {
                let a = std::f32::consts::TAU * i as f32 / SEG as f32;
                Vec3::new(a.cos() * radius, 0.0, a.sin() * radius)
            };
            (0..SEG).map(|i| (at(i), at(i + 1))).collect()
        }
    };
    let d = p.direction.normalize_or_zero();
    if d != Vec3::ZERO {
        let tip = d * 0.8;
        let side = if d.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
        let w = d.cross(side).normalize_or_zero() * 0.08;
        out.push((Vec3::ZERO, tip));
        out.push((tip, tip - d * 0.15 + w));
        out.push((tip, tip - d * 0.15 - w));
    }
    out
}

pub const BOX_EDGES: [(usize, usize); 12] = [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)];

/// Center and rough size of a node, for "Focus" (F).
pub fn node_focus(scene: &EditScene, n: NodeId) -> (Vec3, f32) {
    match node_box(scene, n) {
        Some(c) => {
            let mut lo = c[0];
            let mut hi = c[0];
            for p in c {
                lo = Vec3::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
                hi = Vec3::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
            }
            ((lo + hi) * 0.5, (hi - lo).length() * 0.5)
        }
        None => (scene.global(n).transform_point(Vec3::ZERO), 1.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1e-3
    }

    #[test]
    fn fly_camera_looks_moves_and_orbits() {
        let mut c = OrbitCamera::default();
        let eye = c.eye();
        // Looking around keeps the eye where it is.
        c.look(120.0, -40.0);
        assert!(close(c.eye(), eye), "look turns around the camera itself");
        assert!(!close(c.forward(), OrbitCamera::default().forward()));
        // Mouse right: the view turns right.
        let mut r = OrbitCamera { yaw: 0.0, pitch: 0.0, ..OrbitCamera::default() };
        let (right, _, _) = r.axes();
        let f0 = r.forward();
        r.look(50.0, 0.0);
        assert!(r.forward().dot(right) > 0.0 && f0.dot(right).abs() < 1e-5);
        // Mouse down: the view turns down.
        r.look(0.0, 30.0);
        assert!(r.forward().y < 0.0);

        // W moves forward, D right, E up (the world's up), all by the metres given.
        let mut m = OrbitCamera { yaw: 0.0, pitch: -0.3, ..OrbitCamera::default() };
        let (e0, (rt, _, fw)) = (m.eye(), m.axes());
        m.fly(Vec3::new(0.0, 0.0, 2.0));
        assert!(close(m.eye(), e0 + fw * 2.0));
        m.fly(Vec3::new(1.0, 3.0, 0.0));
        assert!(close(m.eye(), e0 + fw * 2.0 + rt + Vec3::new(0.0, 3.0, 0.0)));
        assert!((m.eye() - m.target).length() - m.distance < 1e-3, "the view's distance is kept");

        // Alt + drag: turns around the pivot, starting from where it is.
        let mut o = OrbitCamera::default();
        let pivot = Vec3::new(3.0, 1.0, -2.0);
        let start = o.eye();
        o.orbit_around(pivot, 0.0, 0.0);
        assert!(close(o.eye(), start), "no jump when the orbit starts");
        assert!(close(o.target, pivot));
        let d = (o.eye() - pivot).length();
        o.orbit_around(pivot, 80.0, 20.0);
        assert!(((o.eye() - pivot).length() - d).abs() < 1e-3, "same distance from the pivot");
        assert!(!close(o.eye(), start));

        // The wheel speeds flying up and down, within limits.
        assert!(fly_speed_step(FLY_SPEED, 1.0) > FLY_SPEED && fly_speed_step(FLY_SPEED, -1.0) < FLY_SPEED);
        assert_eq!(fly_speed_step(400.0, 10.0), FLY_SPEED_RANGE.1);
        assert_eq!(fly_speed_step(0.2, -10.0), FLY_SPEED_RANGE.0);
    }
    use crate::nodes::{NewNode, Primitive};
    use crate::scene::SceneTemplate;

    #[test]
    fn navigation_regions_are_baked_for_the_view() {
        let dir = std::env::temp_dir();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        // A floor body (it comes with a 1 m box shape): make it 10 × 1 × 10.
        let floor = s.add_node(s.root, NewNode::StaticBody3D).unwrap();
        let shape = s.subtree(floor).into_iter().find(|n| matches!(s.kind_of(*n), Some(NodeKind::CollisionShape { .. }))).unwrap();
        let key = s.fresh_key();
        s.set_kind(shape, NodeKind::CollisionShape { shape: Shape::Box { half: Vec3::new(5.0, 0.5, 5.0) }, flat: false, disabled: false }, key);
        s.end_change();
        let reg = s.add_node(s.root, NewNode::NavigationRegion3D).unwrap();
        let key = s.fresh_key();
        s.set_kind(reg, NodeKind::NavRegion { nav: rail_scene::NavSettings { size: Vec3::new(10.0, 4.0, 10.0), ..Default::default() } }, key);
        s.end_change();
        let agent = s.add_node(floor, NewNode::NavigationAgent3D).unwrap();
        assert_eq!(crate::nodes::type_name(&s.kind_of(agent).unwrap(), None), "NavigationAgent3D");
        let (count, lines) = {
            let (m, outline) = s.nav_preview(reg).unwrap();
            (m.walkable_count(), outline.len())
        };
        assert!(count > 1000, "{count} walkable cells");
        assert!(lines > 0);
        // Cached until the scene changes; not a region: nothing.
        let rev = s.revision;
        assert!(s.nav_preview(reg).is_some());
        assert_eq!(s.revision, rev);
        assert!(s.nav_preview(floor).is_none());
    }

    #[test]
    fn particles_play_in_the_view_without_changing_the_scene() {
        let dir = std::env::temp_dir();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let n = s.add_node(s.root, NewNode::Particles3D).unwrap();
        let red = rail_scene::EmitterParams { amount: 60, explosiveness: 1.0, shape: rail_scene::EmitShape::Sphere { radius: 0.5 }, speed_min: 0.0, speed_max: 0.0, gravity: Vec3::ZERO, size: 0.4, size_end: 0.4, color: Vec3::X, color_end: Vec3::X, ..Default::default() };
        let key = s.fresh_key();
        s.set_kind(n, NodeKind::Particles3D { params: red }, key);
        s.end_change();
        let rev = s.revision;
        assert!(s.step_particle_preview(1.0 / 60.0));
        assert_eq!(s.revision, rev, "a preview step is not an edit");
        let mut cam = OrbitCamera::default();
        cam.focus(Vec3::ZERO, 1.0);
        let (w, h) = (160usize, 120usize);
        let mut view = SceneView::new();
        view.render(&s, &cam.view(), &cam.proj(w as f32 / h as f32), w, h);
        assert!(view.pixels.iter().filter(|p| **p == 0x00ff_0000).count() > 50, "red particles are drawn");
        // Preview off: they are gone.
        s.particle_preview = false;
        assert!(s.step_particle_preview(1.0 / 60.0));
        view.render(&s, &cam.view(), &cam.proj(w as f32 / h as f32), w, h);
        assert_eq!(view.pixels.iter().filter(|p| **p == 0x00ff_0000).count(), 0);
        assert!(!s.step_particle_preview(1.0 / 60.0), "nothing to redraw");
    }

    #[test]
    fn renders_and_picks_a_cube() {
        let dir = std::env::temp_dir();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let cube = s.add_node(s.root, NewNode::MeshInstance3D(Primitive::Box)).unwrap();
        let mut cam = OrbitCamera::default();
        cam.focus(Vec3::ZERO, 1.0);
        let (w, h) = (160usize, 120usize);
        let mut view = SceneView::new();
        view.render(&s, &cam.view(), &cam.proj(w as f32 / h as f32), w, h);
        assert_eq!(view.pixels.len(), w * h);
        assert_ne!(view.pixels[(h / 2) * w + w / 2], BACKGROUND, "cube covers the center");
        assert_eq!(view.pixels[0], BACKGROUND, "corner shows the background");

        // The center ray hits the cube; a corner ray misses.
        let (o, d) = cam.ray(w as f32 / 2.0, h as f32 / 2.0, w as f32, h as f32);
        assert_eq!(pick(&s, o, d).map(|p| p.0), Some(cube));
        let (o, d) = cam.ray(1.0, 1.0, w as f32, h as f32);
        assert_eq!(pick(&s, o, d), None);

        // Projection agrees with the ray: the target lands in the middle.
        let pr = Projector::new(&cam, w as f32, h as f32);
        let (x, y) = pr.point(Vec3::ZERO).unwrap();
        assert!((x - 80.0).abs() < 0.5 && (y - 60.0).abs() < 0.5, "{x} {y}");

        // Drops land on the ground under the mouse, or at the target over the sky.
        let p = cam.drop_point(80.0, 60.0, 160.0, 120.0);
        assert!(p.length() < 1e-3, "{p:?}");
        let p = cam.drop_point(80.0, 110.0, 160.0, 120.0);
        assert!(p.y.abs() < 1e-4 && p.length() > 0.1, "lower in the view: nearer ground {p:?}");
        let mut up = cam;
        up.pitch = 0.3;
        up.target = Vec3::new(1.0, 2.0, 3.0);
        assert_eq!(up.drop_point(80.0, 5.0, 160.0, 120.0), up.target, "sky: the target");
        // A point behind the camera is not drawn; a segment through it is cut.
        let behind = cam.eye() - cam.forward() * 5.0;
        assert!(pr.point(behind).is_none());
        assert!(pr.segment(behind, Vec3::ZERO).is_some());

        // Moving the cube moves the pick result away from the center.
        let mut t = s.local(cube);
        t.pos.x = 50.0;
        s.set_local(cube, t, 1);
        let (o, d) = cam.ray(w as f32 / 2.0, h as f32 / 2.0, w as f32, h as f32);
        assert_eq!(pick(&s, o, d), None);
        let (c, r) = node_focus(&s, cube);
        assert!((c - Vec3::new(50.0, 0.0, 0.0)).length() < 1e-3 && r > 0.8);
    }

    #[test]
    fn camera_controls() {
        let mut c = OrbitCamera::default();
        let d0 = c.distance;
        c.zoom(2.0);
        assert!(c.distance < d0);
        c.zoom(-2.0);
        assert!((c.distance - d0).abs() < 1e-3);
        let t0 = c.target;
        c.pan(100.0, 0.0, 500.0);
        assert!((c.target - t0).length() > 0.1);
        c.orbit(0.0, 10_000.0);
        assert!(c.pitch >= -1.55 && c.pitch <= 1.55);
        c.focus(Vec3::new(1.0, 2.0, 3.0), 0.5);
        assert_eq!(c.target, Vec3::new(1.0, 2.0, 3.0));
    }

    #[test]
    fn collision_shapes_have_wires_boxes_and_can_be_picked() {
        let w = shape_wire(&Shape::Box { half: Vec3::ONE }, false);
        assert_eq!(w.len(), 12);
        assert_eq!(shape_wire(&Shape::Box { half: Vec3::ONE }, true).len(), 4);
        // Every point of a sphere / capsule wire lies on the shape.
        for (a, b) in shape_wire(&Shape::Sphere { radius: 2.0 }, false) {
            assert!((a.length() - 2.0).abs() < 1e-4 && (b.length() - 2.0).abs() < 1e-4);
        }
        // Emission shapes: a ring lies in XZ at its radius, plus the arrow.
        let ring = emission_wire(&rail_scene::EmitterParams { shape: rail_scene::EmitShape::Ring { radius: 2.0 }, direction: Vec3::Y, ..Default::default() });
        assert_eq!(ring.len(), 32 + 3);
        assert!(ring[..32].iter().all(|(a, _)| (a.length() - 2.0).abs() < 1e-4 && a.y == 0.0));
        assert!(ring[32].1.y > 0.5, "the arrow points up");
        let cap = shape_wire(&Shape::Capsule { radius: 0.5, height: 3.0 }, false);
        assert!(cap.iter().all(|(a, _)| a.y.abs() <= 1.5 + 1e-4 && a.y.abs() >= -1e-4));
        assert!(cap.iter().any(|(a, _)| (a.y - 1.5).abs() < 1e-3), "reaches the top");
        assert!(shape_wire(&Shape::Mesh, false).is_empty());

        let dir = std::env::temp_dir();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let body = s.add_node(s.root, NewNode::StaticBody3D).unwrap();
        let shape = s.tree.children(body).next().expect("a body comes with a shape");
        assert!(matches!(s.kind_of(shape), Some(NodeKind::CollisionShape { flat: false, .. })));
        assert_eq!(s.selected, Some(body));
        assert!(node_box(&s, shape).is_some());
        let (hit, _) = pick(&s, Vec3::new(0.0, 0.0, 5.0), Vec3::new(0.0, 0.0, -1.0)).unwrap();
        assert_eq!(hit, shape);
    }

    #[test]
    fn camera_preview_sees_what_the_camera_sees() {
        let dir = std::env::temp_dir();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let cube = s.add_node(s.root, NewNode::MeshInstance3D(Primitive::Box)).unwrap();
        assert!(camera_preview(&s, cube, 1.0).is_none());
        let cam = s.add_node(s.root, NewNode::Camera3D).unwrap();
        let mut v = SceneView::new();
        // Camera 5 m behind the cube, looking at it (-Z): the cube fills the middle.
        let mut t = s.local(cam);
        t.pos = Vec3::new(0.0, 0.0, 5.0);
        t.rot = rail_math::Quat::IDENTITY;
        s.set_local(cam, t, 1);
        let (view, proj) = camera_preview(&s, cam, 16.0 / 9.0).unwrap();
        v.render(&s, &view, &proj, 64, 36);
        let mid = v.pixels[18 * 64 + 32];
        assert_ne!(mid, v.background, "cube in the middle of the preview");
        // Turned around: the cube is behind the camera.
        t.rot = rail_math::Quat::from_axis_angle(Vec3::new(0.0, 1.0, 0.0), std::f32::consts::PI);
        s.set_local(cam, t, 1);
        let (view, proj) = camera_preview(&s, cam, 16.0 / 9.0).unwrap();
        v.render(&s, &view, &proj, 64, 36);
        assert_eq!(v.pixels[18 * 64 + 32], v.background);
    }

    #[test]
    fn directional_light_changes_shading() {
        let dir = std::env::temp_dir();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        s.add_node(s.root, NewNode::MeshInstance3D(Primitive::Box)).unwrap();
        let cam = OrbitCamera { distance: 3.0, ..Default::default() };
        let mut v = SceneView::new();
        v.render(&s, &cam.view(), &cam.proj(1.0), 64, 64);
        let before = v.pixels[32 * 64 + 32];
        let sun = s.add_node(s.root, NewNode::DirectionalLight3D).unwrap();
        if let Some(NodeKind::Light { range, .. }) = s.kind_of(sun) {
            s.set_kind(sun, NodeKind::Light { color: Vec3::new(1.0, 0.2, 0.2), intensity: 1.0, range, shadow: false }, 7);
        }
        v.render(&s, &cam.view(), &cam.proj(1.0), 64, 64);
        assert_ne!(v.pixels[32 * 64 + 32], before);
    }

    #[test]
    fn box_selection_picks_nodes_whose_origin_is_inside() {
        use crate::nodes::{NewNode, Primitive};
        let mut s = EditScene::new(crate::scene::SceneTemplate::ThreeD, std::env::temp_dir());
        let a = s.add_node(s.root, NewNode::MeshInstance3D(Primitive::Box)).unwrap();
        let b = s.add_node(s.root, NewNode::MeshInstance3D(Primitive::Box)).unwrap();
        let mut t = s.local(b);
        t.pos = Vec3::new(30.0, 0.0, 0.0);
        s.set_local(b, t, 1);
        let cam = OrbitCamera::default();
        let pr = Projector::new(&cam, 800.0, 600.0);
        let (x, y) = pr.point(Vec3::ZERO).unwrap();
        let found = nodes_in_box(&s, &pr, (x - 20.0, y - 20.0), (x + 20.0, y + 20.0));
        assert_eq!(found, vec![a], "only the box at the origin");
        s.select_set(&found, false);
        assert_eq!(s.selection(), vec![a]);
        s.select_set(&[b], true);
        assert_eq!(s.selection(), vec![a, b], "Shift adds");
        s.select_set(&[b], false);
        assert_eq!(s.selection(), vec![b]);
    }
}
