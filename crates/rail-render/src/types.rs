//! Backend-neutral render types (moved from rail-raster's pipeline).

use rail_math::Vec2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shading {
    /// One lighting value per triangle (face normal). Classic low-poly look.
    Flat,
    /// Per-vertex lighting, Gouraud-interpolated.
    Vertex,
    /// Vertex colors as-is.
    Unlit,
    /// Light baked into a lightmap (LightmapGI): the surface's texture is
    /// the lit color (rgb = color / 2, in the look's color space: sRGB in
    /// the filmic look), and its alpha is 0.5 + 0.5 × the share of that
    /// light that is not the sun's, so the sun shadows of moving things
    /// still darken it. Not saved in scenes (made when lightmaps load).
    Baked,
    /// A Decal's card (made by `collect_cards`): the GPU projects its
    /// texture onto the surfaces in the box around the card (as deep as the
    /// card's shorter side, 0.2..2 m); the software renderer draws the card.
    Decal,
}

/// Fog-of-war style visibility mask on the world XZ plane: a cone (sector)
/// plus an always-visible disk around `origin`. Pixels outside are dimmed.
/// Classified per triangle in the geometry stage, so it is nearly free.
#[derive(Clone, Copy, Debug)]
pub struct VisibilityMask {
    pub origin: Vec2,
    /// Unit facing direction on the XZ plane.
    pub dir: Vec2,
    pub cos_half_angle: f32,
    pub range: f32,
    /// Always-visible radius around the origin.
    pub near_radius: f32,
    /// Brightness multiplier outside the cone (0..1).
    pub dim: f32,
}
