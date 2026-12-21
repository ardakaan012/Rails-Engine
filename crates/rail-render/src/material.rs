//! Materials: how a mesh's surface looks. A `Material` is a resource
//! (`.rmat` file) shared by many mesh nodes; `Surface` is what one draw call
//! needs from it (resolved when the draw list is built).

use crate::draw2d::TextureHandle;
use rail_math::{Vec2, Vec3};

/// A surface description (metallic-roughness PBR, as glTF). Backends use
/// what they can: the GPU does all of it (Cook-Torrance light, normal map,
/// metallic-roughness, occlusion and emission textures); the software
/// rasterizer does albedo (color × texture), emission, opacity
/// (screen-door), a highlight from roughness / metallic and a cheap per-pixel
/// normal map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    /// Base color (multiplies the texture and the node's color).
    pub albedo: Vec3,
    pub albedo_texture: Option<TextureHandle>,
    /// Light the surface gives off by itself (added after lighting).
    pub emission: Vec3,
    /// 1 = solid, 0 = invisible.
    pub opacity: f32,
    /// 0 = mirror-smooth (sharp highlight) … 1 = matte (no highlight).
    pub roughness: f32,
    /// 0 = plastic / wood … 1 = metal (tinted highlight, darker diffuse).
    pub metallic: f32,
    pub normal_texture: Option<TextureHandle>,
    /// Texture repeats across the surface (2 = twice).
    pub uv_scale: Vec2,
    /// glTF's metallic-roughness texture: green × `roughness`, blue ×
    /// `metallic` (red unused).
    pub metal_rough_texture: Option<TextureHandle>,
    /// Ambient occlusion texture (red): creases get less ambient light and
    /// fewer reflections.
    pub occlusion_texture: Option<TextureHandle>,
    /// Emission texture (× `emission`; with a texture and black emission the
    /// texture's own color glows).
    pub emission_texture: Option<TextureHandle>,
    /// How strong the normal map bends the light (1 = as painted).
    pub normal_scale: f32,
    /// How much of the occlusion texture is used (0 = none, 1 = all).
    pub occlusion_strength: f32,
    /// Both sides are drawn (leaves, grass, fences); with a color texture
    /// its see-through texels also leave holes in the GPU's shadows.
    pub double_sided: bool,
    /// How much it sways in the wind (the WorldEnvironment's Wind), per
    /// meter above its origin: 0 = still; grass about 0.3, trees 0.05.
    pub wind: f32,
}

impl Default for Material {
    fn default() -> Self {
        Material {
            albedo: Vec3::ONE,
            albedo_texture: None,
            emission: Vec3::ZERO,
            opacity: 1.0,
            roughness: 1.0,
            metallic: 0.0,
            normal_texture: None,
            uv_scale: Vec2::new(1.0, 1.0),
            metal_rough_texture: None,
            occlusion_texture: None,
            emission_texture: None,
            normal_scale: 1.0,
            occlusion_strength: 1.0,
            double_sided: false,
            wind: 0.0,
        }
    }
}

impl Material {
    /// What a draw call needs (the albedo goes into the tint).
    pub fn surface(&self) -> Surface {
        Surface {
            texture: self.albedo_texture,
            emission: self.emission,
            opacity: self.opacity.clamp(0.0, 1.0),
            roughness: self.roughness.clamp(0.0, 1.0),
            metallic: self.metallic.clamp(0.0, 1.0),
            uv_scale: self.uv_scale,
            uv_offset: Vec2::new(0.0, 0.0),
            cast_shadow: true,
            normal_texture: self.normal_texture,
            ambient: None,
            metal_rough_texture: self.metal_rough_texture,
            occlusion_texture: self.occlusion_texture,
            emission_texture: self.emission_texture,
            normal_scale: if self.normal_scale.is_finite() { self.normal_scale.clamp(0.0, 4.0) } else { 1.0 },
            occlusion_strength: if self.occlusion_strength.is_finite() { self.occlusion_strength.clamp(0.0, 1.0) } else { 1.0 },
            double_sided: self.double_sided,
            wind: if self.wind.is_finite() { self.wind.clamp(0.0, 4.0) } else { 0.0 },
        }
    }
}

/// Per-draw surface settings (see `Material`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Surface {
    pub texture: Option<TextureHandle>,
    pub emission: Vec3,
    pub opacity: f32,
    pub roughness: f32,
    pub metallic: f32,
    pub uv_scale: Vec2,
    /// Added to the texture coordinates after the scale (one frame of a
    /// sprite sheet, one letter of a font).
    pub uv_offset: Vec2,
    /// It casts sun shadows (effects such as particles do not).
    pub cast_shadow: bool,
    /// Normal map (GPU; tangent space, glTF's green-up convention).
    pub normal_texture: Option<TextureHandle>,
    /// Ambient light for this draw (from above, the sides, below) instead
    /// of the frame's: light probes for a moving mesh (LightmapGI).
    pub ambient: Option<[Vec3; 3]>,
    /// See `Material`.
    pub metal_rough_texture: Option<TextureHandle>,
    pub occlusion_texture: Option<TextureHandle>,
    pub emission_texture: Option<TextureHandle>,
    pub normal_scale: f32,
    pub occlusion_strength: f32,
    pub double_sided: bool,
    pub wind: f32,
}

impl Surface {
    /// A plain surface: what meshes without a material get.
    pub const PLAIN: Surface = Surface { texture: None, emission: Vec3::ZERO, opacity: 1.0, roughness: 1.0, metallic: 0.0, uv_scale: Vec2::new(1.0, 1.0), uv_offset: Vec2::new(0.0, 0.0), cast_shadow: true, normal_texture: None, ambient: None, metal_rough_texture: None, occlusion_texture: None, emission_texture: None, normal_scale: 1.0, occlusion_strength: 1.0, double_sided: false, wind: 0.0 };

    pub fn is_plain(&self) -> bool {
        *self == Surface::PLAIN
    }

    /// It has any of the textures only the GPU reads (metallic-roughness,
    /// occlusion, emission).
    pub fn has_pbr_textures(&self) -> bool {
        self.metal_rough_texture.is_some() || self.occlusion_texture.is_some() || self.emission_texture.is_some()
    }
}

impl Default for Surface {
    fn default() -> Self {
        Surface::PLAIN
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MaterialHandle(pub u32);

/// Materials owned by the program (or a scene's resource library).
#[derive(Clone, Default)]
pub struct MaterialStore {
    materials: Vec<Material>,
}

impl MaterialStore {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn add(&mut self, m: Material) -> MaterialHandle {
        self.materials.push(m);
        MaterialHandle((self.materials.len() - 1) as u32)
    }
    pub fn get(&self, h: MaterialHandle) -> Option<&Material> {
        self.materials.get(h.0 as usize)
    }
    pub fn get_mut(&mut self, h: MaterialHandle) -> Option<&mut Material> {
        self.materials.get_mut(h.0 as usize)
    }
    pub fn len(&self) -> usize {
        self.materials.len()
    }
    pub fn is_empty(&self) -> bool {
        self.materials.is_empty()
    }
}
