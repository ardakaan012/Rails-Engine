//! rail-raster: pure software rasterizer for the Rail engine.
//!
//! Pipeline: `Renderer::begin_frame` → `draw_mesh` / `draw_quad` / `draw_point`
//! (geometry stage into a fixed-capacity triangle buffer) → `flush` (raster
//! stage, per framebuffer band). No GPU, no heap allocation per frame.
#![forbid(unsafe_code)]

pub mod framebuffer;
/// Moved to `rail-render`; re-exported.
pub use rail_render::mesh;
pub mod palette;
pub mod pipeline;
pub mod pool;
pub mod raster;
pub mod raster2d;
pub mod light_shadow;
pub mod shadow;
pub mod sky;
pub mod soft;

pub use framebuffer::{lock_band, Band, Framebuffer};
pub use mesh::{Mesh, Vertex};
pub use palette::Palette;
pub use pool::RasterPool;
pub use raster2d::draw_sprites;
pub use light_shadow::{CubeShadow, MAX_LIGHT_SHADOWS};
pub use shadow::{ShadowMap, ShadowSettings};
pub use sky::{SkyDraw, SkyKind};
pub use soft::{replay, SoftBackend};
pub use pipeline::{
    hemisphere, sky_ambient_for, GradeTable, ToneCurve, FILMIC_GAIN, SKY_AMBIENT_SCALE, pack_rgb, FrameData, FrameParams, RenderStats, Renderer, RendererConfig, ScreenPoint, ScreenTri,
    ScreenVert, Shading, ShadowTri, VisibilityMask, NO_TEXTURE, TRI_DIMMED, TRI_DOOR, TRI_FOG, TRI_SHADOW, TRI_TEX, TRI_VIS_PIXEL,
};
