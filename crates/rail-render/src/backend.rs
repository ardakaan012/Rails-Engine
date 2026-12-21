//! The backend interface. Backend #1 is the software rasterizer
//! (`rail_raster::SoftBackend`); backend #2 is wgpu (`rail-render-gpu`).

use crate::draw::{DrawList, FrameDesc, MeshStore};
use crate::draw2d::{Frame2D, SpriteList, TextureStore};

/// A pixel of the 2D / UI layer that nothing has been drawn on. On that
/// layer (drawn on the CPU over a GPU's 3D image, which the GPU shows in the
/// window itself) a pixel's top byte is its transparency, 0 = opaque, and
/// its color is already multiplied by its opacity: the GPU shows
/// `layer.rgb + image.rgb * layer.top / 255`. Every image drawn on keeps the
/// top byte 0, so the same drawing code works on both.
pub const LAYER_CLEAR: u32 = 0xff00_0000;

/// A layer pixel over an image pixel, as the GPU shows them (see
/// [`LAYER_CLEAR`]): for screenshots and tests on the CPU.
#[inline]
pub fn compose_layer(layer: u32, below: u32) -> u32 {
    let t = layer >> 24;
    if t == 0 {
        return layer;
    }
    let ch = |s: u32| (((layer >> s) & 0xff) + ((below >> s) & 0xff) * t / 255).min(255);
    ch(16) << 16 | ch(8) << 8 | ch(0)
}

#[derive(Clone, Copy, Debug)]
pub struct BackendInfo {
    pub name: &'static str,
    /// Runs on the GPU.
    pub gpu: bool,
    pub threads: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct BackendStats {
    pub draws: u32,
    pub tris_submitted: u32,
    pub tris_drawn: u32,
}

pub trait RenderBackend {
    fn info(&self) -> BackendInfo;
    /// Internal render resolution (may be below the window size).
    fn resize(&mut self, width: usize, height: usize);
    fn size(&self) -> (usize, usize);
    /// Render one frame. Called once per frame with the whole draw list,
    /// never once per mesh.
    fn render(&mut self, frame: &FrameDesc, meshes: &MeshStore, list: &DrawList);
    /// Draw a sorted sprite list (after `render`, or alone for 2D games).
    fn render_2d(&mut self, frame: &Frame2D, textures: &TextureStore, list: &SpriteList);
    /// Copy the last frame into a `0x00RRGGBB` image of any size (nearest
    /// scaling). CPU backends always can; GPU backends may return false.
    fn read_pixels(&mut self, out: &mut [u32], width: usize, height: usize) -> bool;
    fn stats(&self) -> BackendStats;
    /// Images that surfaces' textures (and a panorama sky) refer to. Set
    /// when they change, not every frame.
    fn set_textures(&mut self, _textures: Option<std::sync::Arc<TextureStore>>) {}

    // ---- showing frames in a window itself (a GPU drawing straight to it)

    /// Frames go to a window from here (`present`), not through `read_pixels`.
    fn presents(&self) -> bool {
        false
    }
    /// The 2D / UI layer over the 3D image (`w × h`, see [`LAYER_CLEAR`]):
    /// rows `y0..y1` changed since the last call. `empty`: nothing is drawn
    /// on it (it is then not used at all).
    fn set_layer(&mut self, _px: &[u32], _w: usize, _h: usize, _rows: (usize, usize), _empty: bool) {}
    /// 2D (sprites, the game UI) as GPU quads over the layer when it shows
    /// frames itself (`set_2d` each frame before `present`).
    fn draws_2d(&self) -> bool {
        false
    }
    /// This frame's quads (see `Draw2DList`).
    fn set_2d(&mut self, _list: &crate::quads::Draw2DList) {}
    /// VSync on or off for a backend that draws straight to a window.
    fn set_vsync(&mut self, _on: bool) {}
    /// Show the last frame (3D image under the layer) in a `win_w × win_h`
    /// window, aspect-fit to `out_w × out_h` with black bars. `false`: it
    /// could not and has stopped presenting (show frames another way).
    fn present(&mut self, _win_w: usize, _win_h: usize, _out_w: usize, _out_h: usize) -> bool {
        false
    }
    /// Milliseconds the last `present` waited for the screen (VSync):
    /// not counted as work in the frame time.
    fn present_wait_ms(&self) -> f32 {
        0.0
    }
    /// For backend crates' own calls on their type (e.g. attaching a window).
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        None
    }
}
