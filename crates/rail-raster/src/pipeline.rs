//! Geometry stage: transform, light, cull, clip, project into a fixed-capacity
//! screen-triangle buffer. The raster stage (see `raster.rs`) consumes it per band.

use crate::framebuffer::{lock_band, Framebuffer};
pub use rail_render::{Mesh, Shading, VisibilityMask};
use crate::palette::Palette;
use crate::raster::raster_band;
use crate::light_shadow::{CubeShadow, MAX_LIGHT_SHADOWS};
use crate::shadow::{ShadowMap, ShadowSettings};
use rail_math::{Mat4, Vec2, Vec3, Vec4};
use rail_render::{IndexRange, Surface, TextureHandle, TextureStore};
use std::sync::Arc;

/// One projected vertex. Color, world-xz and texture coordinates are
/// pre-multiplied by `iw` (1/w) for perspective-correct interpolation.
#[derive(Clone, Copy, Debug, Default)]
pub struct ScreenVert {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub iw: f32,
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub wx: f32,
    pub wz: f32,
    pub u: f32,
    pub v: f32,
    /// Height fog amount (× 1/w).
    pub f: f32,
}

/// `ScreenTri::tex` of an untextured triangle.
pub const NO_TEXTURE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, Default)]
pub struct ScreenTri {
    pub v: [ScreenVert; 3],
    pub miny: f32,
    pub maxy: f32,
    /// Texture (index into the frame's texture store) or `NO_TEXTURE`.
    pub tex: u32,
    /// Opacity 0..255; below 255 the triangle is drawn with a dither
    /// pattern of holes (`TRI_DOOR`).
    pub alpha: u8,
    /// Per-triangle shading classification (see `TRI_*`), computed once in
    /// the geometry stage so the per-pixel loop can skip work.
    pub flags: u8,
    /// With `TRI_SHADOW`: its `ShadowTri` in `FrameData::shadow_tris`.
    pub shadow: u32,
    /// With `TRI_BUMP`: its `BumpTri` in `FrameData::bump_tris`.
    pub bump: u32,
    /// Height fog color (0x00RRGGBB, the fog looking at the triangle), or
    /// `NO_FOG`: no height fog on it.
    pub hfog: u32,
}

/// `ScreenTri::hfog` without height fog.
pub const NO_FOG: u32 = u32::MAX;

/// A normal-mapped triangle (`TRI_BUMP`): the normal map and the light in
/// the triangle's tangent space. A pixel's color is × (`k0` + `k1` ×
/// max(normal · `light`, 0)), which is 1 for the flat normal: the cheap
/// software normal map (no per-pixel lighting otherwise).
#[derive(Clone, Copy, Debug, Default)]
pub struct BumpTri {
    pub tex: u32,
    pub light: [f32; 3],
    pub k0: f32,
    pub k1: f32,
}

/// Shadow-map position and shadow color scale of a shadowed triangle's
/// corners: (x, y, depth, scale), each × 1/w like the other attributes.
/// In full sun shadow a pixel's color is multiplied by the scale (the part
/// of its light that is not the sun). Then, per light with a shadow cube
/// (`FrameData::light_maps`): the corner relative to the light (x, y, z)
/// and the share of the color that light gives.
#[derive(Clone, Copy, Debug, Default)]
pub struct ShadowTri {
    pub v: [[f32; SHADOW_ATTRS]; 3],
}

/// Attributes per shadowed corner: the sun's 4, then 4 per light cube.
pub const SHADOW_ATTRS: usize = 4 + 4 * MAX_LIGHT_SHADOWS;

/// Some pixel may be past `fog_start`.
pub const TRI_FOG: u8 = 1;
/// Straddles the vision cone edge: test per pixel.
pub const TRI_VIS_PIXEL: u8 = 2;
/// Entirely outside the vision cone: dim the whole triangle.
pub const TRI_DIMMED: u8 = 4;
/// Textured: color × texel; texels with alpha < 50 % are holes (cut out).
pub const TRI_TEX: u8 = 8;
/// See-through (opacity < 1): screen-door holes by an ordered dither.
pub const TRI_DOOR: u8 = 16;
/// May be in the sun's shadow: test the shadow map per pixel.
pub const TRI_SHADOW: u8 = 32;
/// Lightmapped (`Shading::Baked`): the texture is the lit color, its alpha
/// the share of the light kept in sun shadow.
pub const TRI_BAKED: u8 = 64;
/// Normal-mapped (see `BumpTri`).
pub const TRI_BUMP: u8 = 128;

#[derive(Clone, Copy, Debug, Default)]
pub struct ScreenPoint {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub half: f32,
    pub color: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct FrameParams {
    pub width: usize,
    pub height: usize,
    pub clear_color: u32,
    pub fog_color: Vec3,
    pub fog_start: f32,
    pub fog_end: f32,
    pub visibility: Option<VisibilityMask>,
    pub dither: bool,
    /// Drawn where no geometry is (None: the clear color).
    pub sky: Option<crate::sky::SkyDraw>,
    /// Applied to every finished pixel (the filmic look; None: as drawn).
    pub tone: Option<ToneCurve>,
    /// Height fog (per vertex on meshes, per pixel on the sky).
    pub height_fog: rail_render::HeightFog,
    /// Wind for swaying materials, and the game time it sways with.
    pub wind: rail_render::Wind,
    pub time: f32,
    /// The camera's position (set by `begin_frame`).
    pub eye: Vec3,
}

/// A tone curve for finished 8-bit pixels: the filmic look (`Look::filmic`)
/// as near as an 8-bit image allows: sRGB → linear → exposure → ACES →
/// sRGB, per channel; then the color grading the software renderer does
/// (`GradeTable`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToneCurve {
    pub lut: [u8; 256],
    pub grade: Option<GradeTable>,
}

/// Color grading on finished pixels (`rail_render::ColorGrade`): contrast
/// and tints as a table per channel, then saturation, then the vignette.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradeTable {
    pub chan: [[u8; 256]; 3],
    pub saturation: f32,
    pub vignette: f32,
}

impl ToneCurve {
    pub fn filmic(exposure: f32) -> ToneCurve {
        let mut lut = [0u8; 256];
        for (i, v) in lut.iter_mut().enumerate() {
            let lin = rail_render::srgb_to_linear(i as f32 / 255.0) * exposure * FILMIC_GAIN;
            *v = (rail_render::linear_to_srgb(rail_render::aces(lin)) * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        ToneCurve { lut, grade: None }
    }

    /// The curve for a look: filmic and/or its color grading (None when
    /// neither: pixels stay as drawn).
    pub fn for_look(look: &rail_render::Look) -> Option<ToneCurve> {
        let g = &look.grade;
        let graded = g.saturation != 1.0 || g.contrast != 1.0 || g.vignette > 0.0 || (g.tint_strength > 0.0 && (g.shadows != Vec3::ONE || g.midtones != Vec3::ONE || g.highlights != Vec3::ONE));
        if !look.filmic && !graded {
            return None;
        }
        let mut t = if look.filmic { ToneCurve::filmic(look.exposure) } else { ToneCurve { lut: std::array::from_fn(|i| i as u8), grade: None } };
        if graded {
            let chan = std::array::from_fn(|c| std::array::from_fn(|i| (g.apply_channel(i as f32 / 255.0, c) * 255.0).round().clamp(0.0, 255.0) as u8));
            t.grade = Some(GradeTable { chan, saturation: g.saturation, vignette: g.vignette });
        }
        Some(t)
    }

    #[inline]
    fn map(&self, c: u32) -> u32 {
        let l = &self.lut;
        let (r, g, b) = (l[(c >> 16 & 255) as usize], l[(c >> 8 & 255) as usize], l[(c & 255) as usize]);
        match &self.grade {
            None => (r as u32) << 16 | (g as u32) << 8 | b as u32,
            Some(gt) => {
                let (r, g, b) = (gt.chan[0][r as usize] as f32, gt.chan[1][g as usize] as f32, gt.chan[2][b as usize] as f32);
                let (r, g, b) = if gt.saturation != 1.0 {
                    let l = r * 0.2126 + g * 0.7152 + b * 0.0722;
                    (l + (r - l) * gt.saturation, l + (g - l) * gt.saturation, l + (b - l) * gt.saturation)
                } else {
                    (r, g, b)
                };
                let q = |v: f32| v.clamp(0.0, 255.0) as u32;
                q(r) << 16 | q(g) << 8 | q(b)
            }
        }
    }

    /// Map pixels (no vignette).
    pub fn apply(&self, px: &mut [u32]) {
        for p in px {
            *p = self.map(*p);
        }
    }

    /// Map the rows of a band (`px`: rows of `w` pixels starting at row
    /// `y0` of a `width × height` picture), with the vignette.
    pub fn apply_rows(&self, px: &mut [u32], w: usize, y0: usize, width: usize, height: usize) {
        let vig = self.grade.map_or(0.0, |g| g.vignette);
        if vig <= 0.0 {
            self.apply(px);
            return;
        }
        let aspect = width as f32 / height.max(1) as f32;
        for (k, row) in px.chunks_mut(w.max(1)).enumerate() {
            let v = (y0 + k) as f32 / height.max(1) as f32;
            for (x, p) in row.iter_mut().enumerate() {
                let c = self.map(*p);
                let f = rail_render::env::vignette(vig, x as f32 / width.max(1) as f32, v, aspect);
                let s = |c: u32| ((c & 255) as f32 * f) as u32;
                *p = s(c >> 16) << 16 | s(c >> 8) << 8 | s(c);
            }
        }
    }
}

/// Light scale before ACES (both renderers). At 1, a sunlit mid-tone stays
/// about where the classic look puts it and lit white lands near 0.86,
/// so the filmic look rolls off highlights instead of changing the whole
/// picture's brightness.
pub const FILMIC_GAIN: f32 = 1.0;

impl Default for FrameParams {
    fn default() -> Self {
        Self {
            width: 1,
            height: 1,
            clear_color: 0x0010_1418,
            fog_color: Vec3::new(0.06, 0.08, 0.09),
            fog_start: 20.0,
            fog_end: 60.0,
            visibility: None,
            dither: false,
            sky: None,
            tone: None,
            height_fog: rail_render::HeightFog::OFF,
            wind: rail_render::Wind::CALM,
            time: 0.0,
            eye: Vec3::ZERO,
        }
    }
}

/// Everything the raster stage needs for one frame. Fixed capacity.
pub struct FrameData {
    pub tris: Vec<ScreenTri>,
    pub points: Vec<ScreenPoint>,
    pub params: FrameParams,
    /// Images textured triangles sample (shared with the program, no copy).
    pub textures: Option<Arc<TextureStore>>,
    /// Shadow map of this frame and the shadowed triangles' map positions.
    pub shadow: ShadowMap,
    pub shadow_tris: Vec<ShadowTri>,
    /// Normal-mapped triangles' light (fixed room: past it, flat).
    pub bump_tris: Vec<BumpTri>,
    /// Shadow cubes of the nearest omni/spot lights with Shadow on (with
    /// `Renderer::light_shadows`). Kept from frame to frame.
    pub light_maps: [CubeShadow; MAX_LIGHT_SHADOWS],
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RenderStats {
    pub meshes: u32,
    pub meshes_culled: u32,
    pub tris_in: u32,
    pub tris_backface: u32,
    pub tris_clipped: u32,
    pub tris_out: u32,
    pub tris_dropped: u32,
    pub points: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct RendererConfig {
    pub max_tris: usize,
    pub max_points: usize,
    pub max_mesh_verts: usize,
}

impl Default for RendererConfig {
    fn default() -> Self {
        Self { max_tris: 32 * 1024, max_points: 4096, max_mesh_verts: 16 * 1024 }
    }
}

#[derive(Clone, Copy, Default)]
struct ClipVert {
    pos: Vec4,
    col: Vec3,
    world: Vec3,
    uv: Vec2,
    /// Shadow color scale (see `ShadowTri`); 1 = the sun adds nothing.
    sk: f32,
    /// Share of the color from each light with a shadow cube.
    lk: [f32; MAX_LIGHT_SHADOWS],
    /// Height fog amount.
    fog: f32,
}

impl ClipVert {
    #[inline]
    fn lerp(a: &ClipVert, b: &ClipVert, t: f32) -> ClipVert {
        ClipVert {
            pos: a.pos.lerp(b.pos, t),
            col: a.col.lerp(b.col, t),
            world: a.world.lerp(b.world, t),
            uv: a.uv + (b.uv - a.uv) * t,
            sk: a.sk + (b.sk - a.sk) * t,
            fog: a.fog + (b.fog - a.fog) * t,
            lk: std::array::from_fn(|i| a.lk[i] + (b.lk[i] - a.lk[i]) * t),
        }
    }
}

/// Guard band: geometry is only clipped against the sides beyond this many
/// screen widths; inside it the rasterizer's bbox clamp handles it.
const GUARD: f32 = 2.0;

pub struct Renderer {
    pub frame: FrameData,
    pub stats: RenderStats,
    pub light_dir: Vec3,
    pub light_color: Vec3,
    pub ambient: Vec3,
    pub cull_backfaces: bool,
    pub palette: Option<Palette>,
    /// Debug/reference: disable per-triangle classification (always shade per pixel).
    pub reference_shading: bool,
    clip: Vec<ClipVert>,
    view_proj: Mat4,
    planes: [Vec4; 6],
    proj_y: f32,
    cfg: RendererConfig,
    textures: Option<Arc<TextureStore>>,
    /// Texture and opacity (0..255) of the mesh being submitted.
    current_tex: u32,
    current_alpha: u8,
    /// The mesh being submitted is lightmapped (`Shading::Baked`).
    current_baked: bool,
    /// The triangle being emitted is normal-mapped.
    tri_bump: Option<BumpTri>,
    /// The triangle being emitted: its height fog color (or `NO_FOG`).
    tri_fog: u32,
    /// Camera position (for highlights), from the view matrix.
    eye: Vec3,
    /// Sun shadows (None: off). Set before `begin_frame`.
    pub shadow: Option<ShadowSettings>,
    /// Ambient light from the sky instead of `ambient`: the colors from
    /// above, at the horizon and from below (already scaled), blended by
    /// which way a surface faces (`Look::sky_ambient`).
    pub sky_ambient: Option<(Vec3, Vec3, Vec3)>,
    /// Shadow-map positions of the mesh being submitted.
    shadow_scratch: Vec<Vec3>,
    /// Omni and spot lights of the frame (set before submitting meshes).
    pub local_lights: rail_render::LocalLights,
    /// The ones reaching the mesh being submitted.
    mesh_lights: rail_render::LocalLights,
    /// Shadows of omni and spot lights with Shadow on: the nearest
    /// `MAX_LIGHT_SHADOWS`, each cube redrawn every second frame. Off by
    /// default (they cost the most of all shadows).
    pub light_shadows: bool,
    light_frame: u32,
    /// Where each cube's light is this frame, and whether it is redrawn.
    light_slots: [Option<Vec3>; MAX_LIGHT_SHADOWS],
    light_refresh: [bool; MAX_LIGHT_SHADOWS],
    /// World positions of the mesh being drawn into the cubes.
    world_scratch: Vec<Vec3>,
}

impl Renderer {
    pub fn new(cfg: RendererConfig) -> Self {
        Self {
            frame: FrameData {
                tris: Vec::with_capacity(cfg.max_tris),
                points: Vec::with_capacity(cfg.max_points),
                params: FrameParams::default(),
                textures: None,
                shadow: ShadowMap::default(),
                shadow_tris: Vec::with_capacity(cfg.max_tris),
                bump_tris: Vec::with_capacity(cfg.max_tris / 2),
                light_maps: Default::default(),
            },
            stats: RenderStats::default(),
            light_dir: rail_render::Lighting::DEFAULT.dir,
            light_color: rail_render::Lighting::DEFAULT.color,
            ambient: rail_render::Lighting::DEFAULT.ambient,
            cull_backfaces: true,
            palette: None,
            reference_shading: false,
            clip: Vec::with_capacity(cfg.max_mesh_verts),
            view_proj: Mat4::IDENTITY,
            planes: [Vec4::ZERO; 6],
            proj_y: 1.0,
            cfg,
            textures: None,
            current_tex: NO_TEXTURE,
            current_alpha: 255,
            tri_bump: None,
            tri_fog: NO_FOG,
            current_baked: false,
            eye: Vec3::ZERO,
            shadow: None,
            sky_ambient: None,
            shadow_scratch: Vec::with_capacity(cfg.max_mesh_verts),
            local_lights: rail_render::LocalLights::default(),
            mesh_lights: rail_render::LocalLights::default(),
            light_shadows: false,
            light_frame: 0,
            light_slots: [None; MAX_LIGHT_SHADOWS],
            light_refresh: [false; MAX_LIGHT_SHADOWS],
            world_scratch: Vec::with_capacity(cfg.max_mesh_verts),
        }
    }

    /// Images for textured meshes (`draw_mesh_textured`). Set when they
    /// change, not every frame; frames share them without copying.
    pub fn set_textures(&mut self, textures: Option<Arc<TextureStore>>) {
        self.textures = textures;
    }

    pub fn config(&self) -> RendererConfig {
        self.cfg
    }

    /// Start a frame. `params.width/height` must match the framebuffer's active size.
    pub fn begin_frame(&mut self, view: &Mat4, proj: &Mat4, params: FrameParams) {
        self.frame.tris.clear();
        self.frame.points.clear();
        self.frame.params = params;
        self.frame.textures.clone_from(&self.textures);
        self.frame.shadow_tris.clear();
        self.frame.bump_tris.clear();
        match self.shadow {
            Some(st) => self.frame.shadow.setup(view, proj, self.light_dir, &st),
            None => self.frame.shadow.active = false,
        }
        self.stats = RenderStats::default();
        self.view_proj = *proj * *view;
        self.eye = view.inverse().transform_point(Vec3::ZERO);
        self.frame.params.eye = self.eye;
        self.setup_light_maps();
        self.proj_y = proj.at(1, 1);
        let m = &self.view_proj;
        let (r0, r1, r2, r3) = (m.row(0), m.row(1), m.row(2), m.row(3));
        let raw = [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r2, r3 - r2];
        for (p, r) in self.planes.iter_mut().zip(raw) {
            let l = r.xyz().length().max(1e-8);
            *p = r * (1.0 / l);
        }
    }

    #[inline]
    fn sphere_visible(&self, c: Vec3, r: f32) -> bool {
        self.planes.iter().all(|p| p.xyz().dot(c) + p.w >= -r)
    }

    /// Submit a mesh. `tint` multiplies vertex colors.
    pub fn draw_mesh(&mut self, mesh: &Mesh, model: &Mat4, tint: Vec3, shading: Shading) {
        self.draw_mesh_surface(mesh, model, tint, shading, &Surface::PLAIN);
    }

    /// Submit a mesh with a texture from the store given to `set_textures`:
    /// lit color × texel; transparent texels (alpha < 50 %) are not drawn.
    pub fn draw_mesh_textured(&mut self, mesh: &Mesh, model: &Mat4, tint: Vec3, shading: Shading, tex: Option<TextureHandle>) {
        self.draw_mesh_surface(mesh, model, tint, shading, &Surface { texture: tex, ..Surface::PLAIN });
    }

    /// Submit a mesh with a material's surface: texture (× lit color),
    /// emission (added after lighting), opacity (screen-door: a dither
    /// pattern of holes, no sorting needed) and a highlight from roughness /
    /// metallic (per vertex or per face, like the lighting).
    pub fn draw_mesh_surface(&mut self, mesh: &Mesh, model: &Mat4, tint: Vec3, shading: Shading, surface: &Surface) {
        self.draw_mesh_range(mesh, model, tint, shading, surface, IndexRange::ALL);
    }

    /// `draw_mesh_surface` for some of the mesh's triangles (one surface of
    /// a model with several materials).
    pub fn draw_mesh_range(&mut self, mesh: &Mesh, model: &Mat4, tint: Vec3, shading: Shading, surface: &Surface, range: IndexRange) {
        if surface.opacity <= 0.0 {
            return;
        }
        self.current_tex = match surface.texture {
            Some(t) if self.textures.as_ref().is_some_and(|s| s.get(t).is_some_and(|i| i.w > 0 && i.h > 0)) => t.0,
            _ => NO_TEXTURE,
        };
        self.current_alpha = (surface.opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
        // A lightmap without its texture is drawn plain.
        self.current_baked = shading == Shading::Baked && self.current_tex != NO_TEXTURE;
        // A decal's card is drawn as a card here (the GPU projects it).
        let shading = if (shading == Shading::Baked && !self.current_baked) || shading == Shading::Decal { Shading::Flat } else { shading };
        let range = range.clamp(mesh.indices.len());
        self.submit_mesh(mesh, model, tint, shading, surface, range);
        self.current_tex = NO_TEXTURE;
        self.current_alpha = 255;
        self.current_baked = false;
    }

    fn submit_mesh(&mut self, mesh: &Mesh, model: &Mat4, tint: Vec3, shading: Shading, surface: &Surface, range: std::ops::Range<usize>) {
        let indices = &mesh.indices[range];
        self.stats.meshes += 1;
        let scale = model.cols[0]
            .xyz()
            .length()
            .max(model.cols[1].xyz().length())
            .max(model.cols[2].xyz().length());
        let c = model.transform_point(mesh.bounds_center);
        // Shadow casters: everything near the view, seen or not.
        if surface.cast_shadow && self.frame.shadow.active && mesh.vertices.len() <= self.shadow_scratch.capacity() && self.frame.shadow.touches(c, mesh.bounds_radius * scale) {
            let map = &mut self.frame.shadow;
            self.shadow_scratch.clear();
            self.shadow_scratch.extend(mesh.vertices.iter().map(|v| map.project(model.transform_point(v.pos))));
            for t in indices.chunks_exact(3) {
                let s = &self.shadow_scratch;
                map.raster(s[t[0] as usize], s[t[1] as usize], s[t[2] as usize]);
            }
        }
        // Casters into the omni/spot shadow cubes being redrawn.
        if surface.cast_shadow && mesh.vertices.len() <= self.world_scratch.capacity() {
            let r = mesh.bounds_radius * scale;
            let into: [bool; MAX_LIGHT_SHADOWS] = std::array::from_fn(|i| self.light_refresh[i] && self.frame.light_maps[i].touches(c, r));
            if into.iter().any(|&x| x) {
                self.world_scratch.clear();
                self.world_scratch.extend(mesh.vertices.iter().map(|v| model.transform_point(v.pos)));
                let w = &self.world_scratch;
                for (_, map) in self.frame.light_maps.iter_mut().enumerate().filter(|(i, _)| into[*i]) {
                    for t in indices.chunks_exact(3) {
                        map.raster(w[t[0] as usize], w[t[1] as usize], w[t[2] as usize]);
                    }
                }
            }
        }
        if !self.sphere_visible(c, mesh.bounds_radius * scale) {
            self.stats.meshes_culled += 1;
            return;
        }
        self.local_lights.touching(c, mesh.bounds_radius * scale, &mut self.mesh_lights);
        if mesh.vertices.len() > self.clip.capacity() {
            // Fixed budget: refuse instead of growing.
            self.stats.tris_dropped += (indices.len() / 3) as u32;
            return;
        }
        let nmat = if shading == Shading::Vertex { model.inverse().transpose() } else { Mat4::IDENTITY };
        let vp = self.view_proj;
        let emission = surface.emission;
        let (uv_scale, uv_offset) = (surface.uv_scale, surface.uv_offset);
        // Highlight: none for matte surfaces (the default), so plain meshes
        // cost nothing extra.
        let smooth = 1.0 - surface.roughness.clamp(0.0, 1.0);
        let spec_k = smooth * smooth;
        let lit = shading != Shading::Unlit && shading != Shading::Baked;
        let spec = lit && spec_k > 0.001;
        let shininess = 4.0 + spec_k * 124.0;
        let metal = surface.metallic.clamp(0.0, 1.0);
        let diffuse_k = 1.0 - 0.7 * metal;
        let (eye, light_dir, light_color, flat_ambient, sky) = (self.eye, self.light_dir, self.light_color, self.ambient, self.sky_ambient);
        let locals = self.mesh_lights;
        let has_locals = lit && locals.count > 0;
        let hfog = self.frame.params.height_fog;
        // Light probes (a moving mesh in a LightmapGI scene) or the frame's.
        let sky = surface.ambient.map(|a| (a[0], a[1], a[2])).or(sky);
        let ambient_of = move |n: Vec3| match sky {
            Some(s) => hemisphere(s, n),
            None => flat_ambient,
        };
        let shadowing = self.frame.shadow.active && lit;
        // The mesh's lights that have a shadow cube.
        let slots = self.light_slots;
        let cubed: [Option<rail_render::LocalLight>; MAX_LIGHT_SHADOWS] = std::array::from_fn(|i| {
            let p = slots[i]?;
            locals.as_slice().iter().find(|l| l.shadow && l.pos == p).copied().filter(|_| has_locals)
        });
        // Lit color of a point: albedo × (ambient + diffuse) + highlight +
        // emission; and (with shadows) the share of it without the sun.
        let shade = move |albedo: Vec3, n: Vec3, p: Vec3| -> (Vec3, f32, [f32; MAX_LIGHT_SHADOWS]) {
            let mut ambient = ambient_of(n);
            if has_locals {
                // Omni and spot lights: not the sun, so shadows keep them.
                ambient += locals.diffuse(p, n) * diffuse_k;
            }
            let mut col = albedo.mul_elem(ambient + light_color * (n.dot(light_dir).max(0.0) * diffuse_k));
            if spec {
                let h = (light_dir + (eye - p).normalize_or_zero()).normalize_or_zero();
                let s = n.dot(h).max(0.0).powf(shininess) * spec_k;
                col += light_color.mul_elem(Vec3::ONE.lerp(albedo, metal)) * s;
            }
            let col = col + emission;
            let sk = if shadowing { sun_share(albedo.mul_elem(ambient) + emission, col) } else { 1.0 };
            let lk = cubed.map(|l| l.map_or(0.0, |l| sun_share(albedo.mul_elem(l.diffuse(p, n) * diffuse_k), col)));
            (col, sk, lk)
        };
        // Wind: only materials that sway, and only with wind.
        let (wind, time) = (self.frame.params.wind, self.frame.params.time);
        let sways = surface.wind > 0.0 && wind.strength > 0.0;
        let origin = model.transform_point(Vec3::ZERO);
        self.clip.clear();
        for v in &mesh.vertices {
            let mut world = model.transform_point(v.pos);
            if sways {
                world += wind.sway(origin, (world.y - origin.y) * surface.wind, time);
            }
            let mut col = v.color.mul_elem(tint);
            let mut sk = 1.0;
            let mut lk = [0.0; MAX_LIGHT_SHADOWS];
            if shading == Shading::Vertex {
                let n = nmat.transform_vector(v.normal).normalize_or_zero();
                (col, sk, lk) = shade(col, n, world);
            } else if shading == Shading::Unlit {
                col += emission;
            } else if shading == Shading::Baked {
                // The texture holds the lit color / 2; its alpha the share
                // that stays in sun shadow (read per pixel: `TRI_BAKED`).
                col = Vec3::splat(2.0) + emission;
                sk = 0.0;
            }
            let uv = Vec2::new(v.uv.x * uv_scale.x + uv_offset.x, v.uv.y * uv_scale.y + uv_offset.y);
            let fog = if hfog.is_on() { hfog.amount(eye, world) } else { 0.0 };
            self.clip.push(ClipVert { pos: vp.mul_vec4(world.extend(1.0)), col, world, uv, sk, lk, fog });
        }
        // Normal map: only with a color texture (its coordinates are what the
        // pixels step), lit, and a sun.
        let bump_tex = match surface.normal_texture {
            Some(t) if lit && self.current_tex != NO_TEXTURE && surface.normal_scale > 0.0 && self.textures.as_ref().is_some_and(|s| s.get(t).is_some_and(|i| i.w > 0 && i.h > 0)) => Some(t.0),
            _ => None,
        };
        let sun_lum = (light_color.x + light_color.y + light_color.z) * (1.0 / 3.0) * diffuse_k;
        let bump_scale = surface.normal_scale;
        let clip = std::mem::take(&mut self.clip);
        for t in indices.chunks_exact(3) {
            self.stats.tris_in += 1;
            let mut a = clip[t[0] as usize];
            let mut b = clip[t[1] as usize];
            let mut c = clip[t[2] as usize];
            self.tri_bump = bump_tex.and_then(|tex| {
                let (e1, e2) = (b.world - a.world, c.world - a.world);
                let (du1, dv1, du2, dv2) = (b.uv.x - a.uv.x, b.uv.y - a.uv.y, c.uv.x - a.uv.x, c.uv.y - a.uv.y);
                let det = du1 * dv2 - du2 * dv1;
                if det.abs() < 1e-12 {
                    return None;
                }
                let n = e1.cross(e2).normalize_or_zero();
                let n = if n.dot(eye - a.world) < 0.0 { -n } else { n };
                let tu = ((e1 * dv2 - e2 * dv1) * (1.0 / det)).normalize_or_zero();
                // Up in the image (green): against +v.
                let tv = -((e2 * du1 - e1 * du2) * (1.0 / det)).normalize_or_zero();
                let l = light_dir;
                let lt = [l.dot(tu) * bump_scale, l.dot(tv) * bump_scale, l.dot(n)];
                let amb = ambient_of(n);
                let a_lum = (amb.x + amb.y + amb.z) * (1.0 / 3.0);
                let den = a_lum + sun_lum * lt[2].max(0.0);
                (den > 1e-4).then(|| BumpTri { tex, light: lt, k0: a_lum / den, k1: sun_lum / den })
            });
            if shading == Shading::Flat {
                let n = (b.world - a.world).cross(c.world - a.world).normalize_or_zero();
                if spec || emission != Vec3::ZERO || diffuse_k < 1.0 || has_locals {
                    let center = (a.world + b.world + c.world) * (1.0 / 3.0);
                    for v in [&mut a, &mut b, &mut c] {
                        (v.col, v.sk, v.lk) = shade(v.col, n, center);
                    }
                } else {
                    let amb = ambient_of(n);
                    let l = amb + self.light_color * n.dot(self.light_dir).max(0.0);
                    a.col = a.col.mul_elem(l);
                    b.col = b.col.mul_elem(l);
                    c.col = c.col.mul_elem(l);
                    let sk = if shadowing { sun_share(amb, l) } else { 1.0 };
                    a.sk = sk;
                    b.sk = sk;
                    c.sk = sk;
                }
            }
            self.emit_tri(&a, &b, &c, self.cull_backfaces && !surface.double_sided);
        }
        self.tri_bump = None;
        self.clip = clip;
    }

    /// Unlit world-space quad (decals, effects). Optionally two-sided.
    pub fn draw_quad(&mut self, p: [Vec3; 4], color: Vec3, two_sided: bool) {
        let vp = self.view_proj;
        let (hf, eye) = (self.frame.params.height_fog, self.eye);
        let cv = |w: Vec3| ClipVert { pos: vp.mul_vec4(w.extend(1.0)), col: color, world: w, uv: Vec2::ZERO, sk: 1.0, lk: [0.0; MAX_LIGHT_SHADOWS], fog: hf.amount(eye, w) };
        let (a, b, c, d) = (cv(p[0]), cv(p[1]), cv(p[2]), cv(p[3]));
        self.stats.tris_in += 2;
        self.emit_tri(&a, &b, &c, !two_sided);
        self.emit_tri(&a, &c, &d, !two_sided);
    }

    /// Screen-aligned square particle of `world_size` meters.
    pub fn draw_point(&mut self, p: Vec3, world_size: f32, color: Vec3) {
        if self.frame.points.len() >= self.frame.points.capacity() {
            return;
        }
        let c = self.view_proj.mul_vec4(p.extend(1.0));
        if c.w < 0.05 || c.z < 0.0 || c.z > c.w || c.x.abs() > c.w || c.y.abs() > c.w {
            return;
        }
        let iw = 1.0 / c.w;
        let fw = self.frame.params.width as f32;
        let fh = self.frame.params.height as f32;
        let half = (world_size * self.proj_y * fh * 0.25 * iw).clamp(0.5, 6.0);
        self.frame.points.push(ScreenPoint {
            x: (c.x * iw * 0.5 + 0.5) * fw,
            y: (0.5 - c.y * iw * 0.5) * fh,
            z: c.z * iw,
            half,
            color: pack_rgb(color),
        });
        self.stats.points += 1;
    }

    fn emit_tri(&mut self, a: &ClipVert, b: &ClipVert, c: &ClipVert, cull: bool) {
        // Height fog: its color toward the triangle (a little brighter
        // toward the sun), when any corner is in fog.
        let hf = &self.frame.params.height_fog;
        self.tri_fog = if hf.is_on() && (a.fog > 0.002 || b.fog > 0.002 || c.fog > 0.002) {
            let dir = ((a.world + b.world + c.world) * (1.0 / 3.0) - self.eye).normalize_or_zero();
            pack_rgb(hf.color_toward(dir, self.light_dir, self.light_color))
        } else {
            NO_FOG
        };
        let oa = outcode(&a.pos);
        let ob = outcode(&b.pos);
        let oc = outcode(&c.pos);
        if oa & ob & oc & FRUSTUM_BITS != 0 {
            return; // fully outside one frustum plane
        }
        // Shadowed: its corners' places in the shadow map.
        let shadowed = self.frame.shadow.active && (a.sk < 0.999 || b.sk < 0.999 || c.sk < 0.999) || [a, b, c].iter().any(|v| v.lk.iter().any(|&k| k > 0.001));
        if (oa | ob | oc) & NEEDS_CLIP == 0 {
            let sa = self.project(a);
            let sb = self.project(b);
            let sc = self.project(c);
            let sh = shadowed.then(|| [self.shadow_corner(a), self.shadow_corner(b), self.shadow_corner(c)]);
            self.push_screen_tri(sa, sb, sc, cull, sh);
            return;
        }
        // Sutherland-Hodgman against near + guard-band sides, fixed arrays.
        self.stats.tris_clipped += 1;
        let mut buf_a = [ClipVert::default(); 9];
        let mut buf_b = [ClipVert::default(); 9];
        buf_a[0] = *a;
        buf_a[1] = *b;
        buf_a[2] = *c;
        let mut n = 3;
        for plane in 0..5 {
            n = clip_poly(&buf_a, n, &mut buf_b, plane);
            if n < 3 {
                return;
            }
            buf_a[..n].copy_from_slice(&buf_b[..n]);
        }
        let s0 = self.project(&buf_a[0]);
        let h0 = self.shadow_corner(&buf_a[0]);
        let mut prev = self.project(&buf_a[1]);
        let mut hprev = self.shadow_corner(&buf_a[1]);
        for v in buf_a.iter().take(n).skip(2) {
            let cur = self.project(v);
            let hcur = self.shadow_corner(v);
            self.push_screen_tri(s0, prev, cur, cull, shadowed.then_some([h0, hprev, hcur]));
            prev = cur;
            hprev = hcur;
        }
    }

    /// A corner's shadow attributes (see `ShadowTri`, not yet × 1/w).
    #[inline]
    fn shadow_corner(&self, v: &ClipVert) -> [f32; SHADOW_ATTRS] {
        let mut out = [0.0; SHADOW_ATTRS];
        out[3] = 1.0;
        if self.frame.shadow.active {
            let m = self.frame.shadow.project(v.world);
            out[..4].copy_from_slice(&[m.x, m.y, m.z, v.sk]);
        }
        for (i, map) in self.frame.light_maps.iter().enumerate() {
            if map.active && v.lk[i] > 0.0 {
                let q = v.world - map.pos;
                out[4 + 4 * i..8 + 4 * i].copy_from_slice(&[q.x, q.y, q.z, v.lk[i]]);
            }
        }
        out
    }

    #[inline]
    fn project(&self, v: &ClipVert) -> ScreenVert {
        let iw = 1.0 / v.pos.w;
        let fw = self.frame.params.width as f32;
        let fh = self.frame.params.height as f32;
        ScreenVert {
            x: (v.pos.x * iw * 0.5 + 0.5) * fw,
            y: (0.5 - v.pos.y * iw * 0.5) * fh,
            z: v.pos.z * iw,
            iw,
            r: v.col.x * iw,
            g: v.col.y * iw,
            b: v.col.z * iw,
            wx: v.world.x * iw,
            wz: v.world.z * iw,
            u: v.uv.x * iw,
            v: v.uv.y * iw,
            f: v.fog * iw,
        }
    }

    #[inline]
    fn push_screen_tri(&mut self, a: ScreenVert, b: ScreenVert, c: ScreenVert, cull: bool, sh: Option<[[f32; SHADOW_ATTRS]; 3]>) {
        // With y pointing down, counter-clockwise (front) faces have negative area.
        let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
        if area.abs() < 1e-6 {
            return;
        }
        let (v, order) = if area < 0.0 {
            ([a, c, b], [0, 2, 1])
        } else {
            if cull {
                self.stats.tris_backface += 1;
                return;
            }
            ([a, b, c], [0, 1, 2])
        };
        if self.frame.tris.len() >= self.frame.tris.capacity() {
            self.stats.tris_dropped += 1;
            return;
        }
        let miny = a.y.min(b.y).min(c.y);
        let maxy = a.y.max(b.y).max(c.y);
        let tex = self.current_tex;
        let alpha = self.current_alpha;
        let flags = self.classify(&v) | if tex != NO_TEXTURE { TRI_TEX } else { 0 } | if alpha < 255 { TRI_DOOR } else { 0 } | if self.current_baked { TRI_BAKED } else { 0 };
        let mut bump = u32::MAX;
        let mut flags = flags;
        if let Some(b) = self.tri_bump {
            if tex != NO_TEXTURE && self.frame.bump_tris.len() < self.frame.bump_tris.capacity() {
                bump = self.frame.bump_tris.len() as u32;
                self.frame.bump_tris.push(b);
                flags |= TRI_BUMP;
            }
        }
        let mut v = v;
        if flags & TRI_DIMMED != 0 {
            // Fold the dimming into the vertex colors: free per pixel.
            let d = self.frame.params.visibility.map_or(1.0, |m| m.dim);
            for sv in &mut v {
                sv.r *= d;
                sv.g *= d;
                sv.b *= d;
            }
        }
        let mut shadow = u32::MAX;
        if let Some(h) = sh {
            if self.frame.shadow_tris.len() < self.frame.shadow_tris.capacity() {
                let pre = |k: usize| {
                    let (c, iw) = (h[order[k]], v[k].iw);
                    c.map(|x| x * iw)
                };
                shadow = self.frame.shadow_tris.len() as u32;
                self.frame.shadow_tris.push(ShadowTri { v: [pre(0), pre(1), pre(2)] });
                flags |= TRI_SHADOW;
            }
        }
        self.frame.tris.push(ScreenTri { v, miny, maxy, tex, alpha, flags, shadow, bump, hfog: self.tri_fog });
        self.stats.tris_out += 1;
    }

    /// Decide fog / vision handling for a whole triangle.
    #[inline]
    fn classify(&self, v: &[ScreenVert; 3]) -> u8 {
        let p = &self.frame.params;
        if self.reference_shading {
            return TRI_FOG | if p.visibility.is_some() { TRI_VIS_PIXEL } else { 0 };
        }
        let min_iw = v[0].iw.min(v[1].iw).min(v[2].iw);
        let mut f = if 1.0 / min_iw > p.fog_start { TRI_FOG } else { 0 };
        if let Some(vis) = &p.visibility {
            // Cone = disk(range) ∩ two half-planes (half angle < 90°), plus the near disk.
            let d = vis.dir;
            let cs = vis.cos_half_angle.clamp(-1.0, 1.0);
            let sn = (1.0 - cs * cs).sqrt();
            let el = (d.x * cs - d.y * sn, d.x * sn + d.y * cs);
            let er = (d.x * cs + d.y * sn, -d.x * sn + d.y * cs);
            let out_normal = |e: (f32, f32)| {
                let n = (-e.1, e.0);
                if n.0 * d.x + n.1 * d.y > 0.0 {
                    (-n.0, -n.1)
                } else {
                    n
                }
            };
            let (nl, nr) = (out_normal(el), out_normal(er));
            let (mut inside_all, mut near_all, mut far_all) = (true, true, true);
            let mut out_plane = [true; 2];
            for sv in v {
                let w = 1.0 / sv.iw;
                let x = sv.wx * w - vis.origin.x;
                let z = sv.wz * w - vis.origin.y;
                let d2 = x * x + z * z;
                let len = d2.sqrt();
                inside_all &= d2 <= vis.range * vis.range && x * d.x + z * d.y >= cs * len;
                near_all &= d2 <= vis.near_radius * vis.near_radius;
                far_all &= len > vis.range;
                // Beyond a wedge edge by more than the near radius: can't touch either region.
                out_plane[0] &= x * nl.0 + z * nl.1 > vis.near_radius;
                out_plane[1] &= x * nr.0 + z * nr.1 > vis.near_radius;
            }
            if inside_all || near_all {
                // Fully visible: nothing to do per pixel.
            } else if out_plane[0] || out_plane[1] || (far_all && self.tri_far_from_origin(v, vis)) {
                f |= TRI_DIMMED;
            } else {
                f |= TRI_VIS_PIXEL;
            }
        }
        f
    }

    /// Conservative: the triangle's bounding circle misses the vision disk.
    fn tri_far_from_origin(&self, v: &[ScreenVert; 3], vis: &VisibilityMask) -> bool {
        let pts = v.map(|sv| {
            let w = 1.0 / sv.iw;
            (sv.wx * w - vis.origin.x, sv.wz * w - vis.origin.y)
        });
        let cx = (pts[0].0 + pts[1].0 + pts[2].0) / 3.0;
        let cz = (pts[0].1 + pts[1].1 + pts[2].1) / 3.0;
        let r = pts.iter().map(|p| ((p.0 - cx).powi(2) + (p.1 - cz).powi(2)).sqrt()).fold(0.0, f32::max);
        (cx * cx + cz * cz).sqrt() - r > vis.range
    }

    /// Pick the lights that get shadow cubes this frame and clear the ones
    /// to redraw.
    fn setup_light_maps(&mut self) {
        self.light_frame = self.light_frame.wrapping_add(1);
        let mut picked: [Option<(f32, rail_render::LocalLight)>; MAX_LIGHT_SHADOWS] = [None; MAX_LIGHT_SHADOWS];
        if self.light_shadows {
            for l in self.local_lights.as_slice().iter().filter(|l| l.shadow && l.range > 0.0) {
                let d = (l.pos - self.eye).length() - l.range;
                // Keep the nearest, in order.
                let mut cur = (d, *l);
                for slot in &mut picked {
                    match slot {
                        None => {
                            *slot = Some(cur);
                            break;
                        }
                        Some(s) if cur.0 < s.0 => std::mem::swap(s, &mut cur),
                        _ => {}
                    }
                }
            }
        }
        for (i, p) in picked.iter().enumerate() {
            let map = &mut self.frame.light_maps[i];
            let Some((_, l)) = p else {
                map.active = false;
                self.light_slots[i] = None;
                self.light_refresh[i] = false;
                continue;
            };
            // The same light as last frame: redrawn every second frame
            // (two lights take turns); a new one at once.
            let same = map.active && self.light_slots[i].is_some() && (map.pos - l.pos).length() < 0.5 && map.range == l.range && (map.size == crate::light_shadow::SPOT_FACE) == l.is_spot();
            let refresh = !same || (self.light_frame as usize + i) % 2 == 0;
            if refresh {
                map.setup(l);
            }
            self.light_slots[i] = Some(l.pos);
            self.light_refresh[i] = refresh;
        }
    }

    /// Rasterize the frame on the calling thread.
    pub fn flush(&mut self, fb: &mut Framebuffer) {
        debug_assert_eq!(fb.width(), self.frame.params.width);
        debug_assert_eq!(fb.height(), self.frame.params.height);
        for b in fb.bands().iter() {
            let mut band = lock_band(b);
            raster_band(&self.frame, &mut band, self.palette.as_ref());
        }
    }

    /// Hand the frame data to a worker pool (no copy, no allocation).
    pub fn take_frame(&mut self) -> FrameData {
        let empty = FrameData { tris: Vec::new(), points: Vec::new(), params: self.frame.params, textures: None, shadow: ShadowMap::default(), shadow_tris: Vec::new(), bump_tris: Vec::new(), light_maps: Default::default() };
        std::mem::replace(&mut self.frame, empty)
    }

    /// Return frame data previously taken with `take_frame`.
    pub fn restore_frame(&mut self, f: FrameData) {
        self.frame = f;
    }
}

/// Sky ambient for a surface facing `n`: (up, horizon, down) blended.
#[inline]
pub fn hemisphere(s: (Vec3, Vec3, Vec3), n: Vec3) -> Vec3 {
    let y = n.y.clamp(-1.0, 1.0);
    if y >= 0.0 {
        s.1.lerp(s.0, y)
    } else {
        s.1.lerp(s.2, -y)
    }
}

/// Scale from the sky's colors to ambient light (`Look::sky_ambient` = 1
/// gives about the classic flat ambient's brightness; both renderers).
pub const SKY_AMBIENT_SCALE: f32 = 0.4;

/// The renderer's `sky_ambient` for a sky and a look (None: flat ambient).
pub fn sky_ambient_for(sky: Option<&rail_render::SkyDesc>, look: &rail_render::Look) -> Option<(Vec3, Vec3, Vec3)> {
    if look.sky_ambient <= 0.0 {
        return None;
    }
    let s = sky?;
    let (u, h, d) = s.ambient?;
    let k = look.sky_ambient * s.energy * SKY_AMBIENT_SCALE;
    Some((u * k, h * k, d * k))
}

#[inline]
pub fn pack_rgb(c: Vec3) -> u32 {
    let r = ((c.x * 255.0) as u32).min(255);
    let g = ((c.y * 255.0) as u32).min(255);
    let b = ((c.z * 255.0) as u32).min(255);
    (r << 16) | (g << 8) | b
}

const OUT_L: u8 = 1;
const OUT_R: u8 = 2;
const OUT_B: u8 = 4;
const OUT_T: u8 = 8;
const OUT_N: u8 = 16;
const OUT_F: u8 = 32;
const GB_X: u8 = 64; // outside the guard band (x or y)
const NEEDS_CLIP: u8 = OUT_N | GB_X;
const FRUSTUM_BITS: u8 = OUT_L | OUT_R | OUT_B | OUT_T | OUT_N | OUT_F;

/// The share of a lit color that stays without the sun (0..1): what
/// shadowed pixels are multiplied by.
#[inline]
fn sun_share(without: Vec3, with: Vec3) -> f32 {
    let total = with.x + with.y + with.z;
    if total <= 1e-5 {
        1.0
    } else {
        ((without.x + without.y + without.z) / total).clamp(0.0, 1.0)
    }
}

#[inline]
fn outcode(p: &Vec4) -> u8 {
    let mut c = 0;
    if p.x < -p.w {
        c |= OUT_L;
    }
    if p.x > p.w {
        c |= OUT_R;
    }
    if p.y < -p.w {
        c |= OUT_B;
    }
    if p.y > p.w {
        c |= OUT_T;
    }
    if p.z < 0.0 {
        c |= OUT_N;
    }
    if p.z > p.w {
        c |= OUT_F;
    }
    let g = GUARD * p.w;
    if p.x.abs() > g || p.y.abs() > g {
        c |= GB_X;
    }
    c
}

/// Signed distance to clip plane `i` (>= 0 is inside).
#[inline]
fn plane_dist(p: &Vec4, i: usize) -> f32 {
    match i {
        0 => p.z,                // near: z >= 0
        1 => p.x + GUARD * p.w,  // guard left
        2 => GUARD * p.w - p.x,  // guard right
        3 => p.y + GUARD * p.w,  // guard bottom
        _ => GUARD * p.w - p.y,  // guard top
    }
}

fn clip_poly(src: &[ClipVert; 9], n: usize, dst: &mut [ClipVert; 9], plane: usize) -> usize {
    let mut out = 0;
    for i in 0..n {
        let a = &src[i];
        let b = &src[(i + 1) % n];
        let da = plane_dist(&a.pos, plane);
        let db = plane_dist(&b.pos, plane);
        if da >= 0.0 && out < 9 {
            dst[out] = *a;
            out += 1;
        }
        if (da >= 0.0) != (db >= 0.0) && out < 9 {
            let t = da / (da - db);
            dst[out] = ClipVert::lerp(a, b, t);
            out += 1;
        }
    }
    out
}

#[cfg(test)]
mod look_tests {
    use super::*;

    #[test]
    fn the_filmic_curve_keeps_order_rolls_off_and_ambient_follows_the_sky() {
        let t = ToneCurve::filmic(1.0);
        assert!(t.lut.windows(2).all(|w| w[0] <= w[1]), "never darker for brighter input");
        assert_eq!(t.lut[0], 0);
        assert!(t.lut[255] < 235 && t.lut[255] > 200, "white rolls off: {}", t.lut[255]);
        assert!((t.lut[128] as i32 - 128).abs() < 30, "mid-tones stay near: {}", t.lut[128]);
        let mut px = [0x00ff_8000];
        t.apply(&mut px);
        assert_eq!(px[0], (t.lut[255] as u32) << 16 | (t.lut[128] as u32) << 8);
        let brighter = ToneCurve::filmic(2.0);
        assert!(brighter.lut[100] > t.lut[100]);
        // Grading: none in the plain classic look; grey with saturation 0;
        // a vignette darkens the corners only.
        assert!(ToneCurve::for_look(&rail_render::Look::CLASSIC).is_none());
        let grey = rail_render::Look { grade: rail_render::ColorGrade { saturation: 0.0, ..Default::default() }, ..rail_render::Look::CLASSIC };
        let g = ToneCurve::for_look(&grey).unwrap();
        let mut px = [0x00ff_0000];
        g.apply(&mut px);
        assert_eq!(px[0] >> 16 & 255, px[0] & 255, "grey: {:06x}", px[0]);
        let vig = rail_render::Look { grade: rail_render::ColorGrade { vignette: 0.8, ..Default::default() }, ..rail_render::Look::CLASSIC };
        let v = ToneCurve::for_look(&vig).unwrap();
        let mut img = vec![0x0080_8080u32; 16 * 8];
        v.apply_rows(&mut img, 16, 0, 16, 8);
        assert_eq!(img[4 * 16 + 8], 0x0080_8080, "the middle stays");
        assert!(img[0] & 255 < 0x50, "a corner is darker: {:06x}", img[0]);
        // Sky ambient: up-facing surfaces get the sky above, down-facing the ground.
        let s = (Vec3::new(0.0, 0.0, 1.0), Vec3::ONE, Vec3::new(1.0, 0.0, 0.0));
        assert_eq!(hemisphere(s, Vec3::Y), s.0);
        assert_eq!(hemisphere(s, -Vec3::Y), s.2);
        assert_eq!(hemisphere(s, Vec3::X), s.1);
        let sky = rail_render::SkyDesc { kind: rail_render::SkyKind::Gradient { top: Vec3::Z, horizon: Vec3::ONE, ground: Vec3::X }, energy: 1.0, sun_color: Vec3::ONE, sun_degrees: 0.0, ambient: Some(s) };
        assert!(sky_ambient_for(Some(&sky), &rail_render::Look::CLASSIC).is_none(), "off in the classic look");
        let on = sky_ambient_for(Some(&sky), &rail_render::Look::MODERN).unwrap();
        assert!((on.0 - s.0 * SKY_AMBIENT_SCALE).length() < 1e-5);
        assert!(sky_ambient_for(None, &rail_render::Look::MODERN).is_none());
    }
}
