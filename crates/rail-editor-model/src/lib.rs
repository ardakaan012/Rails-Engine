//! Scene editing for the Rail editor, without any UI.
//!
//! The editor window (`rail-editor`) draws panels with egui and calls into
//! this crate for everything that changes a scene, so all editing rules
//! (naming, undo, reparenting, saving) are plain Rust with tests.
#![forbid(unsafe_code)]

pub mod anim_graph;
pub mod audio;
pub mod code;
pub mod environment;
pub mod color;
pub mod euler;
pub mod export;
pub mod files;
pub mod gizmo;
pub mod lightmap;
pub mod materials;
pub mod migrate;
pub mod model_import;
pub mod native;
pub mod nodes;
pub mod path_edit;
pub mod project;
pub mod props;
pub mod scene;
pub mod scripts;
pub mod sprite;
pub mod tilemap;
pub mod style;
pub mod textures;
pub mod timeline;
pub mod ui_tools;
pub mod ui_view;
pub mod viewport;

pub use nodes::{NewNode, Primitive, ADD_NODE_TYPES};
pub use scene::{EditScene, SceneTemplate};
