//! rail-render: renderer-neutral layer of the Rail engine. Meshes and the mesh
//! store, draw lists, frame description, 2D (sprites, textures, tilemaps,
//! bitmap text) and the `RenderBackend` trait that
//! concrete backends (software rasterizer, later wgpu) implement.
#![forbid(unsafe_code)]

pub mod backend;
pub mod draw;
pub mod draw2d;
pub mod env;
pub mod anim;
pub mod blend;
pub mod material;
pub mod mesh;
pub mod quads;
pub mod reflection;
pub mod types;

pub use backend::{compose_layer, BackendInfo, BackendStats, RenderBackend, LAYER_CLEAR};
pub use draw2d::{BitmapFont, Camera2D, Frame2D, Image, Sampler, Sprite, SpriteList, TextureHandle, TextureStore, TileMap};
pub use draw::{DrawCmd, DrawList, FrameDesc, LodChain, MeshHandle, MeshStore};
pub use env::{aces, linear_to_srgb, sky_ambient_colors, srgb_to_linear, ColorGrade, HeightFog, Lighting, Wind, LocalLight, LocalLights, Look, MAX_LOCAL_LIGHTS, MAX_SPOT_SHADOWS, ShadowFit, ShadowSettings, SkyDesc, SkyKind};
pub use anim::{skin_mesh, turn_y, wrap_angle, yaw_of, Bone, Clip, RootMotion, ClipEvent, Interp, Pose, Skeleton, SkinWeights, Track, TrackProp, Trs};
pub use blend::{AnimGraph, BlendNode, GraphState, StateMachine, Transition};
pub use material::{Material, MaterialHandle, MaterialStore, Surface};
pub use mesh::{IndexRange, Mesh, SubMesh, Vertex};
pub use quads::{Draw2DList, FontAtlas, Quad2D, QuadKind, QuadTex, NO_CLIP};
pub use types::{Shading, VisibilityMask};
