//! rail-app: application layer — the frame loop and engine command line
//! (`AppConfig`), the `Engine` frame wrapper (renderer, framebuffer, raster
//! pool, quality tier, adaptive resolution) and the `Scene` trait programs
//! plug into.
#![forbid(unsafe_code)]

pub mod app;
pub mod engine;
pub mod scene;

#[cfg(feature = "window")]
pub use app::launch_with;
pub use app::{draw_frame, launch, AppConfig};
/// The game window (`launch_with` hands it over once it is open).
#[cfg(feature = "window")]
pub use rail_platform::DesktopWindow;
pub use engine::{Engine, Timings, OUT_H, OUT_W};
pub use scene::{AppRequest, Scene};
pub use rail_platform::WindowRequest;
