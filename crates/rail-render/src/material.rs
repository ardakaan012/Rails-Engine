//! Materials: how a mesh's surface looks. A `Material` is a resource
//! (`.rmat` file) shared by many mesh nodes; `Surface` is what one draw call
//! needs from it (resolved when the draw list is built).

use crate::draw2d::TextureHandle;
use rail_math::{Vec2, Vec3};

/// A surface description. Backends use what they can: the software
/// rasterizer does albedo (color × texture), emission, opacity (screen-door)
/// and a simple highlight from roughness / metallic; the normal map is kept
/// for GPU backends.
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
            cast_shadow: true,
            normal_texture: self.normal_texture,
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
    /// It casts sun shadows (effects such as particles do not).
    pub cast_shadow: bool,
    /// Normal map (GPU; tangent space, glTF's green-up convention).
    pub normal_texture: Option<TextureHandle>,
}

impl Surface {
    /// A plain surface: what meshes without a material get.
    pub const PLAIN: Surface = Surface { texture: None, emission: Vec3::ZERO, opacity: 1.0, roughness: 1.0, metallic: 0.0, uv_scale: Vec2::new(1.0, 1.0), cast_shadow: true, normal_texture: None };

    pub fn is_plain(&self) -> bool {
        *self == Surface::PLAIN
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
