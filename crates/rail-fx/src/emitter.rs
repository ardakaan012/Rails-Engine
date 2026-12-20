//! General particle emitter (the engine's GPUParticles3D / CPUParticles3D):
//! settings (`EmitterParams`, plain data a scene node keeps) and the
//! simulation (`Emitter`, a fixed pool sized once from `amount`).
//!
//! - `amount` particles live at most; one cycle lasts `lifetime` seconds and
//!   spawns each of them once. `explosiveness` 0 spreads the spawns over the
//!   cycle, 1 spawns them all at its start.
//! - `one_shot`: one cycle, then emitting turns off by itself.
//! - Each particle starts somewhere in the emission shape, flies along
//!   `direction` (spread by up to `spread` degrees) at `speed_min..speed_max`,
//!   falls with `gravity`, slows with `damping`, and goes from `size` /
//!   `color` to `size_end` / `color_end` over its life.
//! - `local_coords`: particles move with the node; otherwise they stay where
//!   they were spawned in the world (smoke trails).
//! - `soft`: round dots with a soft (dithered) rim instead of squares;
//!   `opacity` → `opacity_end` fades them over their life (screen-door
//!   see-through, as both renderers draw it).
//!
//! No allocations after `Emitter::new` (or `fit` when `amount` changes).

use rail_math::{Mat4, Rng, Vec3};
use rail_render::{DrawCmd, DrawList, Image, IndexRange, Mesh, MeshHandle, Shading, Surface, TextureHandle};

/// Most particles one emitter can have.
pub const MAX_AMOUNT: u32 = 4096;

/// Where particles start, in the node's space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EmitShape {
    Point,
    /// Anywhere inside a ball.
    Sphere { radius: f32 },
    /// Anywhere inside a box (half extents).
    Box { half: Vec3 },
    /// On a flat ring in the node's XZ plane (fountains, portals).
    Ring { radius: f32 },
}

/// The settings of an emitter (what the Inspector and scene files hold).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EmitterParams {
    /// Spawns particles. Scripts turn it on and off; a one-shot emitter
    /// turns it off itself when its cycle ends.
    pub emitting: bool,
    pub amount: u32,
    pub lifetime: f32,
    pub one_shot: bool,
    /// 0 = spawns spread over the cycle, 1 = all at its start.
    pub explosiveness: f32,
    /// 0 = every particle lives `lifetime`; 1 = some live much shorter.
    pub randomness: f32,
    pub shape: EmitShape,
    /// The direction particles fly in (node space; need not be unit length).
    pub direction: Vec3,
    /// Degrees away from `direction` (180 = all around).
    pub spread: f32,
    pub speed_min: f32,
    pub speed_max: f32,
    /// m/s² (world space).
    pub gravity: Vec3,
    /// Speed lost per second (m/s).
    pub damping: f32,
    /// Width in meters at birth and at death.
    pub size: f32,
    pub size_end: f32,
    pub color: Vec3,
    pub color_end: Vec3,
    /// 1 = solid, 0 = invisible; at birth and at death.
    pub opacity: f32,
    pub opacity_end: f32,
    /// Round dots with a soft rim (else squares).
    pub soft: bool,
    pub local_coords: bool,
    /// Size over the particle's life: a multiplier at 0, 1/3, 2/3 and the
    /// end of its life (straight lines between). All 1 = no change.
    pub size_curve: [f32; 4],
    /// Color over life (`use_gradient`): four colors with opacity
    /// (0xAARRGGBB) at 0, 1/3, 2/3 and the end, in place of color /
    /// color_end and opacity / opacity_end.
    pub gradient: [u32; 4],
    pub use_gradient: bool,
}

/// No change in size over life.
pub const FLAT_CURVE: [f32; 4] = [1.0; 4];
/// White to transparent white.
pub const FADE_GRADIENT: [u32; 4] = [0xffff_ffff, 0xffff_ffff, 0xaaff_ffff, 0x00ff_ffff];

/// A value of a four-point curve at `t` (0..=1).
pub fn curve_at(c: &[f32; 4], t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0) * 3.0;
    let i = (x.floor() as usize).min(2);
    rail_math::lerp(c[i], c[i + 1], x - i as f32)
}

/// Color (0..=1) and opacity of a four-stop gradient at `t`.
pub fn gradient_at(g: &[u32; 4], t: f32) -> (Vec3, f32) {
    let x = t.clamp(0.0, 1.0) * 3.0;
    let i = (x.floor() as usize).min(2);
    let f = x - i as f32;
    let ch = |c: u32, s: u32| ((c >> s) & 0xff) as f32 / 255.0;
    let (a, b) = (g[i], g[i + 1]);
    let m = |s: u32| rail_math::lerp(ch(a, s), ch(b, s), f);
    (Vec3::new(m(16), m(8), m(0)), m(24))
}

impl EmitterParams {
    /// Size, color and opacity of a particle at `t` of its life.
    pub fn look_at(&self, t: f32) -> (f32, Vec3, f32) {
        let size = rail_math::lerp(self.size, self.size_end, t) * curve_at(&self.size_curve, t);
        if self.use_gradient {
            let (c, a) = gradient_at(&self.gradient, t);
            (size, c, a)
        } else {
            (size, self.color.lerp(self.color_end, t), rail_math::lerp(self.opacity, self.opacity_end, t))
        }
    }
}

impl Default for EmitterParams {
    fn default() -> Self {
        Self {
            emitting: true,
            amount: 32,
            lifetime: 1.0,
            one_shot: false,
            explosiveness: 0.0,
            randomness: 0.0,
            shape: EmitShape::Point,
            direction: Vec3::Y,
            spread: 25.0,
            speed_min: 2.0,
            speed_max: 3.0,
            gravity: Vec3::new(0.0, -9.8, 0.0),
            damping: 0.0,
            size: 0.1,
            size_end: 0.02,
            color: Vec3::ONE,
            color_end: Vec3::ONE,
            opacity: 1.0,
            opacity_end: 1.0,
            soft: true,
            local_coords: false,
            size_curve: FLAT_CURVE,
            gradient: FADE_GRADIENT,
            use_gradient: false,
        }
    }
}

impl EmitterParams {
    /// `amount` as a pool size (1..=MAX_AMOUNT).
    pub fn pool_size(&self) -> usize {
        self.amount.clamp(1, MAX_AMOUNT) as usize
    }

    /// Values a hand-written file may get wrong, put in range.
    pub fn sanitized(mut self) -> Self {
        self.amount = self.amount.clamp(1, MAX_AMOUNT);
        self.lifetime = if self.lifetime.is_finite() { self.lifetime.clamp(0.01, 600.0) } else { 1.0 };
        self.explosiveness = self.explosiveness.clamp(0.0, 1.0);
        self.randomness = self.randomness.clamp(0.0, 1.0);
        self.spread = self.spread.clamp(0.0, 180.0);
        self.speed_min = self.speed_min.max(0.0);
        self.speed_max = self.speed_max.max(self.speed_min);
        self.damping = self.damping.max(0.0);
        self.size = self.size.max(0.0);
        self.size_end = self.size_end.max(0.0);
        self.opacity = self.opacity.clamp(0.0, 1.0);
        self.opacity_end = self.opacity_end.clamp(0.0, 1.0);
        self.shape = match self.shape {
            EmitShape::Sphere { radius } => EmitShape::Sphere { radius: radius.max(0.0) },
            EmitShape::Ring { radius } => EmitShape::Ring { radius: radius.max(0.0) },
            EmitShape::Box { half } => EmitShape::Box { half: half.max(Vec3::ZERO) },
            s => s,
        };
        self
    }
}

/// A running emitter: its particles and where it is in its cycle.
pub struct Emitter {
    pos: Vec<Vec3>,
    vel: Vec<Vec3>,
    age: Vec<f32>,
    life: Vec<f32>,
    count: usize,
    /// Time into the current cycle.
    cycle_t: f32,
    /// Spawns of this cycle done so far.
    spawned: u32,
    /// The params' `emitting` as of the last update (to see it turn on).
    was_emitting: bool,
    /// A one-shot cycle ended; `update` turns emitting off and reports it
    /// finished once the last particle is gone.
    shot_done: bool,
    rng: Rng,
    /// Particles that could not spawn (pool full).
    pub dropped: u32,
}

impl Emitter {
    /// An emitter with room for `p.amount` particles. Starts its first
    /// cycle now when `p.emitting`.
    pub fn new(p: &EmitterParams, seed: u32) -> Self {
        let n = p.pool_size();
        Self {
            pos: vec![Vec3::ZERO; n],
            vel: vec![Vec3::ZERO; n],
            age: vec![0.0; n],
            life: vec![0.0; n],
            count: 0,
            cycle_t: 0.0,
            spawned: 0,
            was_emitting: false,
            shot_done: false,
            rng: Rng::new(seed | 1),
            dropped: 0,
        }
    }

    /// Room for `p.amount` particles (reallocates only when it changed;
    /// the particles alive are kept as far as they fit).
    pub fn fit(&mut self, p: &EmitterParams) {
        let n = p.pool_size();
        if n == self.pos.len() {
            return;
        }
        self.pos.resize(n, Vec3::ZERO);
        self.vel.resize(n, Vec3::ZERO);
        self.age.resize(n, 0.0);
        self.life.resize(n, 0.0);
        self.count = self.count.min(n);
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn capacity(&self) -> usize {
        self.pos.len()
    }

    /// Clear all particles and start a new cycle (when emitting).
    pub fn restart(&mut self) {
        self.count = 0;
        self.cycle_t = 0.0;
        self.spawned = 0;
        self.shot_done = false;
    }

    /// Spawn `n` particles at once (outside the cycle; as many as fit).
    pub fn burst(&mut self, p: &EmitterParams, xf: &Mat4, n: u32) {
        for _ in 0..n {
            self.spawn(p, xf, 0.0);
        }
    }

    /// `age`: how long ago it was due (it starts that far into its life).
    fn spawn(&mut self, p: &EmitterParams, xf: &Mat4, age: f32) {
        if self.count >= self.pos.len() {
            self.dropped += 1;
            return;
        }
        let r = &mut self.rng;
        let local = match p.shape {
            EmitShape::Point => Vec3::ZERO,
            EmitShape::Sphere { radius } => r.in_unit_sphere() * radius,
            EmitShape::Box { half } => Vec3::new(r.range(-half.x, half.x), r.range(-half.y, half.y), r.range(-half.z, half.z)),
            EmitShape::Ring { radius } => {
                let a = r.range(0.0, rail_math::TAU);
                Vec3::new(a.cos() * radius, 0.0, a.sin() * radius)
            }
        };
        let dir = spread_dir(r, p.direction, p.spread);
        let speed = r.range(p.speed_min, p.speed_max.max(p.speed_min));
        let life = p.lifetime * (1.0 - p.randomness * r.f32());
        let (pos, vel) = if p.local_coords { (local, dir * speed) } else { (xf.transform_point(local), xf.transform_vector(dir).normalize_or_zero() * speed) };
        let i = self.count;
        self.pos[i] = pos;
        self.vel[i] = vel;
        self.life[i] = life.max(1e-3);
        self.age[i] = age.clamp(0.0, self.life[i]);
        self.count += 1;
    }

    /// Advance by `dt`. `p.emitting` turning on starts a new cycle.
    /// Returns (emitting, finished): whether it still emits (a one-shot
    /// emitter turns itself off) and whether a one-shot run just ended
    /// (its last particle is gone).
    pub fn update(&mut self, p: &EmitterParams, xf: &Mat4, dt: f32) -> (bool, bool) {
        let mut emitting = p.emitting;
        if p.emitting && !self.was_emitting {
            // Turned on: a fresh cycle (particles alive stay).
            self.cycle_t = 0.0;
            self.spawned = 0;
            self.shot_done = false;
        }
        // Age, move and retire.
        let g = if p.local_coords { xf.inverse().transform_vector(p.gravity) } else { p.gravity };
        let mut i = 0;
        while i < self.count {
            self.age[i] += dt;
            // (A hair early, so a particle due again next cycle has room.)
            if self.age[i] >= self.life[i] - 1e-4 {
                let last = self.count - 1;
                self.pos[i] = self.pos[last];
                self.vel[i] = self.vel[last];
                self.age[i] = self.age[last];
                self.life[i] = self.life[last];
                self.count = last;
                continue;
            }
            let mut v = self.vel[i] + g * dt;
            if p.damping > 0.0 {
                let s = v.length();
                if s > 0.0 {
                    v *= (s - p.damping * dt).max(0.0) / s;
                }
            }
            self.vel[i] = v;
            self.pos[i] += v * dt;
            i += 1;
        }
        // Spawn: particle k of a cycle is due at k / amount × the spawn window.
        if emitting && !self.shot_done {
            let amount = p.pool_size() as u32;
            let window = p.lifetime * (1.0 - p.explosiveness);
            self.cycle_t += dt;
            loop {
                let due = if window <= 1e-6 { 0.0 } else { window * self.spawned as f32 / amount as f32 };
                if self.spawned >= amount || due > self.cycle_t {
                    break;
                }
                self.spawn(p, xf, self.cycle_t - due);
                self.spawned += 1;
            }
            if self.cycle_t >= p.lifetime {
                if p.one_shot {
                    self.shot_done = true;
                } else {
                    // Next cycle; time past the end carries over.
                    self.cycle_t -= p.lifetime;
                    self.spawned = 0;
                }
            }
        }
        if self.shot_done && emitting {
            emitting = false;
        }
        let finished = self.shot_done && self.count == 0;
        if finished {
            self.shot_done = false;
        }
        self.was_emitting = p.emitting;
        (emitting, finished)
    }

    /// Append one camera-facing square per particle. `xf`: the node's
    /// transform (used with `local_coords`); `right` / `up`: the camera's
    /// unit axes in the world. With a `look` (the shared square mesh and the
    /// soft dot) particles are textured, see-through and cast no shadows;
    /// without one they are plain solid quads. Returns how many were added.
    pub fn draw(&self, p: &EmitterParams, xf: &Mat4, right: Vec3, up: Vec3, look: Option<ParticleLook>, list: &mut DrawList) -> usize {
        let fwd = right.cross(up);
        for i in 0..self.count {
            let t = (self.age[i] / self.life[i]).clamp(0.0, 1.0);
            let (size, color, opacity) = p.look_at(t);
            if size <= 0.0 || opacity <= 0.0 {
                continue;
            }
            let c = if p.local_coords { xf.transform_point(self.pos[i]) } else { self.pos[i] };
            match look {
                Some(l) => {
                    let model = Mat4::from_cols((right * size).extend(0.0), (up * size).extend(0.0), fwd.extend(0.0), c.extend(1.0));
                    let surface = Surface { texture: if p.soft { l.soft_dot } else { None }, opacity, cast_shadow: false, ..Surface::PLAIN };
                    list.push(DrawCmd::Mesh { mesh: l.square, model, tint: color, shading: Shading::Unlit, surface, range: IndexRange::ALL });
                }
                None => {
                    let (r, u) = (right * (size * 0.5), up * (size * 0.5));
                    list.push(DrawCmd::Quad { p: [c - r - u, c + r - u, c + r + u, c - r + u], color, two_sided: true });
                }
            }
        }
        self.count
    }

    /// The particles as 2D sprites (`xf`: the node in y-down scene pixels;
    /// sprites are for the y-up 2D renderer), round when `tex` is given.
    pub fn sprites_2d(&self, p: &EmitterParams, xf: &Mat4, tex: Option<TextureHandle>, layer: i16, list: &mut rail_render::SpriteList) -> usize {
        let mut n = 0;
        for i in 0..self.count {
            let t = (self.age[i] / self.life[i]).clamp(0.0, 1.0);
            let (size, col, opacity) = p.look_at(t);
            let opacity = opacity.clamp(0.0, 1.0);
            if size <= 0.0 || opacity <= 0.0 {
                continue;
            }
            let c = if p.local_coords { xf.transform_point(self.pos[i]) } else { self.pos[i] };
            let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u32;
            list.push(rail_render::Sprite {
                tex: if p.soft { tex } else { None },
                src: [0, 0, 32, 32],
                pos: rail_math::Vec2::new(c.x, -c.y),
                size: rail_math::Vec2::new(size, size),
                rot: 0.0,
                color: b(opacity) << 24 | b(col.x) << 16 | b(col.y) << 8 | b(col.z),
                layer,
                flip_x: false,
            });
            n += 1;
        }
        n
    }

    /// Particle positions (world space unless `local_coords`).
    pub fn positions(&self) -> &[Vec3] {
        &self.pos[..self.count]
    }
}

/// What particles are drawn with: a 1 × 1 square mesh facing +Z (from
/// `square_mesh`, in the program's mesh store) and the soft dot texture
/// (from `soft_dot_image`, in its texture store).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParticleLook {
    pub square: MeshHandle,
    pub soft_dot: Option<TextureHandle>,
}

/// A 1 × 1 white square around the origin facing +Z (the whole image on it).
pub fn square_mesh() -> Mesh {
    let mut m = Mesh::new();
    let h = 0.5;
    m.push_quad(Vec3::new(-h, -h, 0.0), Vec3::new(h, -h, 0.0), Vec3::new(h, h, 0.0), Vec3::new(-h, h, 0.0), Vec3::ONE);
    m.finish()
}

/// A white round dot fading out smoothly to its rim (real alpha: the 2D
/// renderer blends). 32 × 32, `0xAARRGGBB`.
pub fn smooth_dot_image() -> Image {
    const N: u32 = 32;
    let mut img = Image::new(N, N, 0x00ff_ffff);
    for y in 0..N {
        for x in 0..N {
            let (dx, dy) = (x as f32 + 0.5 - N as f32 * 0.5, y as f32 + 0.5 - N as f32 * 0.5);
            let r = (dx * dx + dy * dy).sqrt() / (N as f32 * 0.5);
            let a = ((1.0 - r) * 1.8).clamp(0.0, 1.0);
            let a = (a * a * (3.0 - 2.0 * a) * 255.0).round() as u32;
            img.set(x, y, a << 24 | 0x00ff_ffff);
        }
    }
    img
}

/// A white round dot whose rim thins out (ordered dither in the alpha:
/// both renderers cut out texels under half alpha), so particles look soft
/// without blending. 32 × 32, `0xAARRGGBB`.
pub fn soft_dot_image() -> Image {
    const N: u32 = 32;
    const BAYER: [u8; 64] = [0, 32, 8, 40, 2, 34, 10, 42, 48, 16, 56, 24, 50, 18, 58, 26, 12, 44, 4, 36, 14, 46, 6, 38, 60, 28, 52, 20, 62, 30, 54, 22, 3, 35, 11, 43, 1, 33, 9, 41, 51, 19, 59, 27, 49, 17, 57, 25, 15, 47, 7, 39, 13, 45, 5, 37, 63, 31, 55, 23, 61, 29, 53, 21];
    let mut img = Image::new(N, N, 0x00ff_ffff);
    let c = (N as f32 - 1.0) * 0.5;
    for y in 0..N {
        for x in 0..N {
            let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt() / (N as f32 * 0.5);
            // Solid inside 40 % of the radius, thinning out to nothing at the edge.
            let k = ((1.0 - d) / 0.6).clamp(0.0, 1.0);
            let cover = k * k * (3.0 - 2.0 * k);
            let threshold = (BAYER[((y % 8) * 8 + x % 8) as usize] as f32 + 0.5) / 64.0;
            if cover > threshold {
                img.set(x, y, 0xffff_ffff);
            }
        }
    }
    img
}

/// A unit direction within `spread` degrees of `dir`.
fn spread_dir(r: &mut Rng, dir: Vec3, spread: f32) -> Vec3 {
    let d = dir.normalize_or_zero();
    let d = if d == Vec3::ZERO { Vec3::Y } else { d };
    if spread <= 0.0 {
        return d;
    }
    // Uniform over the cap: cos(angle) from 1 down to cos(spread).
    let cos_max = spread.to_radians().cos();
    let cz = 1.0 - r.f32() * (1.0 - cos_max);
    let sz = (1.0 - cz * cz).max(0.0).sqrt();
    let a = r.range(0.0, rail_math::TAU);
    let helper = if d.y.abs() < 0.99 { Vec3::Y } else { Vec3::X };
    let t1 = helper.cross(d).normalize();
    let t2 = d.cross(t1);
    (d * cz + t1 * (sz * a.cos()) + t2 * (sz * a.sin())).normalize_or_zero()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_and_gradients_go_through_their_points() {
        let c = [1.0, 2.0, 0.5, 0.0];
        assert_eq!(curve_at(&c, 0.0), 1.0);
        assert!((curve_at(&c, 1.0 / 3.0) - 2.0).abs() < 1e-5);
        assert!((curve_at(&c, 0.5) - 1.25).abs() < 1e-5);
        assert_eq!(curve_at(&c, 1.0), 0.0);
        let g = [0xffff_0000, 0xff00_ff00, 0x8000_00ff, 0x0000_0000];
        assert_eq!(gradient_at(&g, 0.0), (Vec3::new(1.0, 0.0, 0.0), 1.0));
        let (c2, a2) = gradient_at(&g, 2.0 / 3.0);
        assert!((c2 - Vec3::new(0.0, 0.0, 1.0)).length() < 1e-4 && (a2 - 128.0 / 255.0).abs() < 1e-3);
        let mut p = EmitterParams { size: 2.0, size_end: 2.0, size_curve: [1.0, 1.0, 1.0, 0.0], ..EmitterParams::default() };
        assert_eq!(p.look_at(1.0).0, 0.0, "the curve shrinks it away");
        p.use_gradient = true;
        p.gradient = g;
        assert_eq!(p.look_at(0.0).1, Vec3::new(1.0, 0.0, 0.0), "the gradient replaces the colors");
    }

    const DT: f32 = 1.0 / 60.0;

    #[test]
    fn steady_emitter_fills_to_amount_and_stays() {
        let p = EmitterParams { amount: 30, lifetime: 1.0, gravity: Vec3::ZERO, ..Default::default() };
        let mut e = Emitter::new(&p, 7);
        let cap = e.capacity();
        for _ in 0..30 {
            e.update(&p, &Mat4::IDENTITY, DT);
        }
        // Half a cycle: about half the particles.
        assert!((13..=17).contains(&e.len()), "{}", e.len());
        for _ in 0..240 {
            e.update(&p, &Mat4::IDENTITY, DT);
            assert!(e.len() <= 30);
        }
        assert!(e.len() >= 28, "{}", e.len());
        assert_eq!(e.capacity(), cap, "no growth");
        assert_eq!(e.dropped, 0);
    }

    #[test]
    fn explosive_one_shot_spawns_at_once_then_finishes() {
        let p = EmitterParams { amount: 20, lifetime: 0.5, one_shot: true, explosiveness: 1.0, ..Default::default() };
        let mut e = Emitter::new(&p, 3);
        let (on, fin) = e.update(&p, &Mat4::IDENTITY, DT);
        assert_eq!(e.len(), 20);
        assert!(on && !fin);
        let mut finished_at = None;
        let mut still_on = true;
        for f in 0..120 {
            let (on, fin) = e.update(&p, &Mat4::IDENTITY, DT);
            still_on = on;
            if fin {
                finished_at = Some(f);
                break;
            }
        }
        assert!(finished_at.is_some(), "a one-shot run ends");
        assert!(!still_on, "and turns emitting off");
        assert!(e.is_empty());
        // Off: nothing new spawns.
        let off = EmitterParams { emitting: false, ..p };
        for _ in 0..30 {
            e.update(&off, &Mat4::IDENTITY, DT);
        }
        assert!(e.is_empty());
        // On again: a new shot.
        e.update(&p, &Mat4::IDENTITY, DT);
        assert_eq!(e.len(), 20);
    }

    #[test]
    fn particles_fly_along_direction_and_fall() {
        let p = EmitterParams { amount: 50, spread: 0.0, speed_min: 4.0, speed_max: 4.0, direction: Vec3::X, lifetime: 2.0, explosiveness: 1.0, ..Default::default() };
        let mut e = Emitter::new(&p, 1);
        for _ in 0..30 {
            e.update(&p, &Mat4::IDENTITY, DT);
        }
        for q in e.positions() {
            assert!(q.x > 1.5 && q.y < -0.5, "{q:?}");
        }
    }

    #[test]
    fn world_space_particles_stay_behind_a_moving_node_local_ones_follow() {
        let base = EmitterParams { amount: 10, explosiveness: 1.0, spread: 0.0, speed_min: 0.0, speed_max: 0.0, gravity: Vec3::ZERO, lifetime: 5.0, ..Default::default() };
        let moved = Mat4::translation(Vec3::new(10.0, 0.0, 0.0));
        for local in [false, true] {
            let p = EmitterParams { local_coords: local, ..base };
            let mut e = Emitter::new(&p, 5);
            e.update(&p, &Mat4::IDENTITY, DT);
            e.update(&p, &moved, DT);
            let mut list = DrawList::with_capacity(16);
            e.draw(&p, &moved, Vec3::X, Vec3::Y, None, &mut list);
            let DrawCmd::Quad { p: q, .. } = list.cmds()[0] else { panic!() };
            let cx = (q[0].x + q[2].x) * 0.5;
            if local {
                assert!((cx - 10.0).abs() < 1e-3, "local follows: {cx}");
            } else {
                assert!(cx.abs() < 1e-3, "world stays: {cx}");
            }
        }
    }

    #[test]
    fn shapes_spread_and_spread_angle_is_kept() {
        let mut r = Rng::new(9);
        for _ in 0..500 {
            let d = spread_dir(&mut r, Vec3::Y, 30.0);
            assert!(d.y >= 30f32.to_radians().cos() - 1e-4, "{d:?}");
        }
        let p = EmitterParams { amount: 200, shape: EmitShape::Box { half: Vec3::new(2.0, 0.0, 1.0) }, explosiveness: 1.0, speed_min: 0.0, speed_max: 0.0, gravity: Vec3::ZERO, ..Default::default() };
        let mut e = Emitter::new(&p, 2);
        e.update(&p, &Mat4::IDENTITY, 1e-4);
        assert!(e.positions().iter().all(|q| q.x.abs() <= 2.0 && q.z.abs() <= 1.0 && q.y.abs() < 1e-6));
        assert!(e.positions().iter().any(|q| q.x > 1.0) && e.positions().iter().any(|q| q.x < -1.0));
    }

    #[test]
    fn burst_fits_the_pool_and_amount_changes_refit() {
        let p = EmitterParams { emitting: false, amount: 8, ..Default::default() };
        let mut e = Emitter::new(&p, 4);
        e.burst(&p, &Mat4::IDENTITY, 12);
        assert_eq!(e.len(), 8);
        assert_eq!(e.dropped, 4);
        let bigger = EmitterParams { amount: 64, ..p };
        e.fit(&bigger);
        assert_eq!(e.capacity(), 64);
        assert_eq!(e.len(), 8);
        assert_eq!(EmitterParams { amount: 0, ..p }.sanitized().amount, 1);
        assert_eq!(EmitterParams { amount: 1 << 20, ..p }.sanitized().amount, MAX_AMOUNT);
    }

    #[test]
    fn with_a_look_particles_are_see_through_soft_squares_without_shadows() {
        let p = EmitterParams { amount: 1, explosiveness: 1.0, lifetime: 1.0, size: 2.0, size_end: 2.0, opacity: 1.0, opacity_end: 0.0, gravity: Vec3::ZERO, speed_min: 0.0, speed_max: 0.0, ..Default::default() };
        let mut e = Emitter::new(&p, 4);
        e.update(&p, &Mat4::IDENTITY, 0.25);
        let look = ParticleLook { square: MeshHandle(7), soft_dot: Some(TextureHandle(3)) };
        let mut list = DrawList::with_capacity(4);
        e.draw(&p, &Mat4::IDENTITY, Vec3::X, Vec3::Y, Some(look), &mut list);
        let DrawCmd::Mesh { mesh, model, surface, shading, .. } = list.cmds()[0] else { panic!() };
        assert_eq!((mesh, shading), (MeshHandle(7), Shading::Unlit));
        assert_eq!(surface.texture, Some(TextureHandle(3)));
        assert!((surface.opacity - 0.75).abs() < 0.02, "{}", surface.opacity);
        assert!(!surface.cast_shadow);
        // The square's corner lands size/2 right and up of the particle.
        let corner = model.transform_point(Vec3::new(0.5, 0.5, 0.0));
        assert!((corner - Vec3::new(1.0, 1.0, 0.0)).length() < 1e-4, "{corner:?}");
        // Square particles: no texture. Faded out: not drawn.
        let mut list = DrawList::with_capacity(4);
        e.draw(&EmitterParams { soft: false, ..p }, &Mat4::IDENTITY, Vec3::X, Vec3::Y, Some(look), &mut list);
        assert!(matches!(list.cmds()[0], DrawCmd::Mesh { surface, .. } if surface.texture.is_none()));
        let mut list = DrawList::with_capacity(4);
        e.draw(&EmitterParams { opacity: 0.0, opacity_end: 0.0, ..p }, &Mat4::IDENTITY, Vec3::X, Vec3::Y, Some(look), &mut list);
        assert!(list.is_empty());
    }

    #[test]
    fn the_soft_dot_is_solid_inside_and_thins_out() {
        let img = soft_dot_image();
        let solid = |x: u32, y: u32| img.get(x, y) >> 24 == 0xff;
        assert!(solid(16, 16) && solid(15, 15) && solid(20, 16));
        assert!(!solid(0, 0) && !solid(31, 31) && !solid(0, 16));
        let ring = (0..32).filter(|&x| solid(x, 5)).count();
        assert!(ring > 0 && ring < 20, "the rim is partly cut out: {ring}");
        let m = square_mesh();
        assert_eq!((m.vertices.len(), m.indices.len()), (4, 6));
        assert!(m.vertices.iter().all(|v| v.normal == Vec3::Z));
    }

    #[test]
    fn size_and_color_change_over_life() {
        let p = EmitterParams { amount: 1, explosiveness: 1.0, lifetime: 1.0, size: 1.0, size_end: 0.0, color: Vec3::X, color_end: Vec3::Z, gravity: Vec3::ZERO, ..Default::default() };
        let mut e = Emitter::new(&p, 4);
        e.update(&p, &Mat4::IDENTITY, 0.5);
        let mut list = DrawList::with_capacity(4);
        e.draw(&p, &Mat4::IDENTITY, Vec3::X, Vec3::Y, None, &mut list);
        let DrawCmd::Quad { p: q, color, .. } = list.cmds()[0] else { panic!() };
        assert!(((q[1] - q[0]).length() - 0.5).abs() < 0.05);
        assert!((color - Vec3::new(0.5, 0.0, 0.5)).length() < 0.05, "{color:?}");
    }
}
