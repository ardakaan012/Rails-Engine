//! rail-scene: the scene layer. Node tree with transforms and inherited
//! visibility (`tree`), signals (`signals`), prefabs (`prefab`), scene ->
//! draw list (`render`), plus text grid maps (`map`), static level geometry
//! (`level`), grid navigation over tile maps (`nav`) and scene
//! navigation (`navigation`: NavigationRegion3D / NavigationAgent3D). Scene files (`serialize`, RON) and
//! the mesh resource manager (`library`).
#![forbid(unsafe_code)]

pub mod animation;
pub mod camera2d;
pub mod collide;
pub mod level;
pub mod library;
pub mod lightmap;
pub mod map;
pub mod nav;
pub mod navigation;
pub mod particles;
pub mod path;
pub mod prefab;
pub mod render;
pub mod serialize;
pub mod signals;
pub mod sprite_anim;
pub mod audio_bus;
pub mod theme;
pub mod tilemap;
pub mod tree;

pub use camera2d::{active_camera_2d, Cam2D, View2D};
pub use level::Level;
pub use library::{material_to_ron, parse_material, MaterialTextures, AnimGraphHandle, AnimLibHandle, Binder, MeshLibrary};
pub use serialize::{Instance, SceneDoc, SceneResources, INSTANCE_DEPTH};
pub use map::GridMap;
pub use navigation::{AgentSettings, AgentStep, NavMap, NavSettings, SceneNav};
pub use particles::{ParticleRequest, SceneParticles};
pub use path::{baked_path, update_path_follows, BakedPath};
pub use rail_fx::emitter::{curve_at, gradient_at, FADE_GRADIENT, FLAT_CURVE};
pub use rail_fx::{EmitShape, EmitterParams, ParticleLook};
pub use nav::{NavGrid, Path, MAX_PATH};
pub use prefab::{Prefab, PrefabNode};
pub use render::{multimesh_draws, multimesh_transform, MAX_MULTIMESH, collect_draws, collect_draws_lod, collect_draws_lod_lit, collect_draws_lod_with, collect_draws_meshes, collect_draws_meshes_lit, collect_draws_with, collect_sprites, current_camera, sprite_extent, sprite_of, collect_cards, scene_environment, scene_local_lights, CardFont, CardGlyph, scene_look, scene_sun, surface_of, CameraView, SunLight, SUN_SCALE};
pub use sprite_anim::{SpriteAnim, SpriteEvent, SpriteFrames, SpriteFramesHandle, SpritePlayback};
pub use signals::{Connection, Emission, SignalArg, SignalId, Signals};
pub use theme::Theme;
pub use tilemap::{TileCells, TileCellsHandle};
pub use tree::{AudioSpace, Body, JointType, Name, Node, NodeId, NodeKind, RootMotionSetting, SceneTree, Shape, IkSettings, Sky, SpriteSheet, Stretch, Transform, UiAlign, UiRect, Widget};
