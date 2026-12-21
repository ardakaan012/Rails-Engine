//! Demo-side engine wrapper: framebuffer + renderer + optional raster pool,
//! output image, quality tier, adaptive resolution and timings.

use rail_core::perf::{QualitySettings, QualityTier, ResolutionScaler};
use rail_core::time::FrameStats;
use rail_raster::{Framebuffer, Palette, RasterPool, Renderer, RendererConfig};

/// Default output (window) size. Programs can pick another with `--window WxH`.
pub const OUT_W: usize = 640;
pub const OUT_H: usize = 360;

#[derive(Default)]
pub struct Timings {
    pub update: FrameStats,
    pub geometry: FrameStats,
    pub raster: FrameStats,
    pub present: FrameStats,
    pub total: FrameStats,
}

pub struct Engine {
    pub fb: Framebuffer,
    pub r: Renderer,
    pool: Option<RasterPool>,
    /// Window-sized output image (internal render is upscaled into it, HUD drawn on top).
    pub out: Vec<u32>,
    /// Output (window) size in pixels.
    pub out_w: usize,
    pub out_h: usize,
    xmap: Vec<u32>,
    pub t: Timings,
    /// Frame profiler: the app loop records update/geometry/raster/present;
    /// scenes can add their own zones (`eng.prof.end("ai", t)`).
    pub prof: rail_core::Profiler,
    pub quality: QualitySettings,
    pub scaler: ResolutionScaler,
    pub cores: usize,
    workers_override: Option<usize>,
    /// Emulate a slower CPU: rasterize each frame N times (benchmarking only).
    pub raster_repeat: u32,
    /// Sum of internal pixel counts, for the average resolution in reports.
    pub px_sum: (f64, u32),
    palette: Option<Palette>,
    /// A second renderer (the GPU): when set, scenes that support it draw
    /// their 3D frame with it and `flush` copies its image in; 2D, the UI
    /// and presenting stay the same.
    pub gpu: Option<Box<dyn rail_render::RenderBackend>>,
    /// This frame was drawn on `gpu` (set by `render_gpu`).
    gpu_frame: bool,
    /// The GPU's image, read back (sized once for the largest frame).
    gpu_px: Vec<u32>,
    /// This frame's 2D and UI are a layer over the GPU's image, which the
    /// GPU shows in the window itself (no read-back).
    layer_frame: bool,
    layer: LayerSync,
    /// This frame's 2D (sprites, the game UI) as GPU quads: used when the
    /// GPU shows frames itself and draws them (`gpu_2d`).
    pub gpu2d: rail_render::Draw2DList,
    gpu2d_frame: bool,
}

/// Sends the 2D / UI layer to a GPU that shows frames in the window: only
/// the rows that changed since last time, and "empty" when nothing is on it.
#[derive(Default)]
pub struct LayerSync {
    /// What the GPU has (empty: nothing sent yet).
    sent: Vec<u32>,
    empty: bool,
}

impl LayerSync {
    /// Forget what was sent (the next `sync` sends the whole layer).
    pub fn reset(&mut self) {
        self.sent.clear();
    }

    /// Send what changed in `px` (`w × h`); returns the rows sent, if any.
    pub fn sync(&mut self, px: &[u32], w: usize, h: usize, gpu: &mut dyn rail_render::RenderBackend) -> Option<(usize, usize)> {
        let n = w * h;
        let px = &px[..n];
        let rows = if self.sent.len() != n {
            self.sent.clear();
            self.sent.extend_from_slice(px);
            Some((0, h))
        } else {
            let sent = &self.sent;
            let same = |y: usize| px[y * w..(y + 1) * w] == sent[y * w..(y + 1) * w];
            let rows = (0..h).find(|&y| !same(y)).map(|y0| (y0, (y0..h).rev().find(|&y| !same(y)).map_or(y0 + 1, |y| y + 1)));
            if let Some((y0, y1)) = rows {
                self.sent[y0 * w..y1 * w].copy_from_slice(&px[y0 * w..y1 * w]);
            }
            rows
        };
        if let Some(r) = rows {
            self.empty = px.iter().all(|&p| p == rail_render::LAYER_CLEAR);
            gpu.set_layer(px, w, h, r, self.empty);
        }
        rows
    }
}

fn round4(x: f32) -> usize {
    ((x as usize) / 4 * 4).max(4)
}

impl Engine {
    /// Engine with the default 640x360 output.
    pub fn new(tier: QualityTier, workers_override: Option<usize>, fixed_res: Option<(usize, usize)>) -> Self {
        Self::with_output(tier, workers_override, fixed_res, (OUT_W, OUT_H))
    }

    /// Engine with a `w x h` output (e.g. 1920x1080). The internal render
    /// resolution is a fraction of it (quality tier + adaptive scaling) or
    /// `fixed_res` (clamped to the output size).
    pub fn with_output(tier: QualityTier, workers_override: Option<usize>, fixed_res: Option<(usize, usize)>, out: (usize, usize)) -> Self {
        let (out_w, out_h) = (out.0.clamp(64, 7680) / 4 * 4, out.1.clamp(64, 4320) / 4 * 4);
        let fixed_res = fixed_res.map(|(w, h)| (w.clamp(4, out_w), h.clamp(4, out_h)));
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let quality = tier.settings(cores);
        let mut scaler = ResolutionScaler::new(quality.budget_ms, quality.min_scale, quality.max_scale, quality.max_scale);
        if fixed_res.is_some() {
            scaler.enabled = false;
        }
        let mut e = Self {
            fb: Framebuffer::new(out_w, out_h, 1),
            r: Renderer::new(RendererConfig::default()),
            pool: None,
            out: vec![0; out_w * out_h],
            out_w,
            out_h,
            xmap: vec![0; out_w],
            t: Timings::default(),
            prof: rail_core::Profiler::new(),
            quality,
            scaler,
            cores,
            workers_override,
            raster_repeat: 1,
            px_sum: (0.0, 0),
            palette: Some(Palette::default_32()),
            gpu: None,
            gpu_frame: false,
            gpu_px: Vec::new(),
            layer_frame: false,
            gpu2d: rail_render::Draw2DList::with_capacity(4096),
            gpu2d_frame: false,
            layer: LayerSync::default(),
        };
        e.rebuild_pool();
        match fixed_res {
            Some((w, h)) => e.fb.set_size(w, h),
            None => e.apply_scale(e.scaler.scale()),
        }
        e
    }

    pub fn workers(&self) -> usize {
        self.workers_override.unwrap_or(self.quality.raster_workers)
    }

    fn rebuild_pool(&mut self) {
        let workers = self.workers();
        let (w, h) = (self.fb.width(), self.fb.height());
        self.pool = None; // join old workers first
        // 4 bands per thread balances uneven scenes; 1 band when single-threaded.
        let bands = if workers == 0 { 1 } else { (workers + 1) * 4 };
        if self.fb.bands().len() != bands {
            self.fb = Framebuffer::new(self.out_w, self.out_h, bands);
            self.fb.set_size(w, h);
        }
        if workers > 0 {
            self.pool = Some(RasterPool::new(workers, &self.fb));
        }
    }

    /// Switch quality tier at runtime (may respawn raster workers: user action only).
    pub fn set_tier(&mut self, tier: QualityTier) {
        let fixed = !self.scaler.enabled;
        self.quality = tier.settings(self.cores);
        let cur = self.scaler.scale().clamp(self.quality.min_scale, self.quality.max_scale);
        self.scaler = ResolutionScaler::new(self.quality.budget_ms, self.quality.min_scale, self.quality.max_scale, cur);
        self.scaler.enabled = !fixed;
        self.rebuild_pool();
        if !fixed {
            self.apply_scale(self.scaler.scale());
        }
    }

    pub fn apply_scale(&mut self, s: f32) {
        self.fb.set_size(round4(self.out_w as f32 * s), round4(self.out_h as f32 * s));
    }

    pub fn toggle_palette(&mut self) {
        std::mem::swap(&mut self.r.palette, &mut self.palette);
    }

    pub fn aspect(&self) -> f32 {
        self.fb.width() as f32 / self.fb.height() as f32
    }

    /// Use a GPU renderer for scenes that support it (None: back to the
    /// software renderer).
    pub fn set_gpu(&mut self, gpu: Option<Box<dyn rail_render::RenderBackend>>) {
        let (w, h) = self.fb.max_size();
        self.gpu_px = if gpu.is_some() { vec![0; w * h] } else { Vec::new() };
        self.gpu = gpu;
        self.gpu_frame = false;
        self.layer.reset();
    }

    /// The GPU shows frames in the window itself (see `present_gpu`).
    /// VSync for a GPU that draws straight to the window.
    pub fn set_vsync(&mut self, on: bool) {
        if let Some(g) = self.gpu.as_mut() {
            g.set_vsync(on);
        }
    }

    pub fn presents(&self) -> bool {
        self.gpu.as_ref().is_some_and(|g| g.presents())
    }

    /// Show this frame through the GPU, which draws it in a `win_w × win_h`
    /// window: the 3D image under `out` as a layer (only its changed rows are
    /// sent). `false`: the GPU does not (or no longer) show frames; present
    /// `out` the usual way.
    /// This frame's 2D goes to the GPU as quads (sprites: `Draw2DList::
    /// add_sprites`; the UI: `UiCanvas::recording`), in window pixels.
    pub fn gpu_2d(&mut self) -> Option<&mut rail_render::Draw2DList> {
        self.gpu2d_frame.then_some(&mut self.gpu2d)
    }

    pub fn present_gpu(&mut self, win_w: usize, win_h: usize) -> bool {
        let (w, h) = (self.out_w, self.out_h);
        let Some(g) = self.gpu.as_deref_mut().filter(|g| g.presents()) else { return false };
        self.layer.sync(&self.out, w, h, g);
        g.set_2d(&self.gpu2d);
        if g.present(win_w, win_h, w, h) {
            return true;
        }
        // It stopped (e.g. the window's surface was lost): from the next
        // frame on, read-back as before.
        self.layer.reset();
        false
    }

    /// Milliseconds the last frame waited for the screen (VSync).
    pub fn present_wait_ms(&self) -> f32 {
        self.gpu.as_ref().map_or(0.0, |g| g.present_wait_ms())
    }

    /// The finished frame as one image (screenshots): `out`, or, when the
    /// GPU shows frames itself, its image read back under the layer.
    pub fn screen_image(&mut self) -> std::borrow::Cow<'_, [u32]> {
        let (w, h) = (self.out_w, self.out_h);
        if self.layer_frame {
            let mut below = vec![0u32; w * h];
            if let Some(g) = self.gpu.as_mut() {
                g.read_pixels(&mut below, w, h);
            }
            for (b, &l) in below.iter_mut().zip(&self.out) {
                *b = rail_render::compose_layer(l, *b);
            }
            return std::borrow::Cow::Owned(below);
        }
        std::borrow::Cow::Borrowed(&self.out)
    }

    /// The GPU renderer's name (None: software).
    pub fn renderer_name(&self) -> Option<&'static str> {
        self.gpu.as_ref().map(|g| g.info().name)
    }

    /// Draw this frame's 3D on the GPU (if there is one; false if not).
    pub fn render_gpu(&mut self, f: &rail_render::FrameDesc, meshes: &rail_render::MeshStore, list: &rail_render::DrawList, textures: Option<std::sync::Arc<rail_render::TextureStore>>) -> bool {
        let (w, h) = (self.fb.width(), self.fb.height());
        let Some(g) = self.gpu.as_mut() else { return false };
        g.set_textures(textures);
        if g.size() != (w, h) {
            g.resize(w, h);
        }
        g.render(f, meshes, list);
        self.gpu_frame = true;
        true
    }

    /// Raster stage (pooled or on this thread), or the GPU's image.
    pub fn flush(&mut self) {
        self.layer_frame = false;
        self.gpu2d.begin(self.out_w, self.out_h);
        self.gpu2d_frame = self.gpu_frame && self.presents() && self.gpu.as_ref().is_some_and(|g| g.draws_2d());
        if self.gpu_frame && self.presents() {
            // The GPU shows its image itself: 2D and UI go on a clear layer.
            self.gpu_frame = false;
            self.layer_frame = true;
            self.fb.clear(rail_render::LAYER_CLEAR);
            self.px_sum.0 += (self.fb.width() * self.fb.height()) as f64;
            self.px_sum.1 += 1;
            return;
        }
        if std::mem::take(&mut self.gpu_frame) {
            let (w, h) = (self.fb.width(), self.fb.height());
            if let Some(g) = self.gpu.as_mut() {
                if g.read_pixels(&mut self.gpu_px[..w * h], w, h) {
                    self.fb.copy_from(&self.gpu_px[..w * h]);
                }
            }
            self.px_sum.0 += (w * h) as f64;
            self.px_sum.1 += 1;
            return;
        }
        for _ in 0..self.raster_repeat.max(1) {
            match &self.pool {
                Some(p) => p.flush(&mut self.r),
                None => self.r.flush(&mut self.fb),
            }
        }
        self.px_sum.0 += (self.fb.width() * self.fb.height()) as f64;
        self.px_sum.1 += 1;
    }

    /// Upscale the internal framebuffer into the output image.
    pub fn resolve(&mut self) {
        // Nothing 2D on the layer (most 3D games): no scaling needed.
        if self.layer_frame && self.fb.is_filled_with(rail_render::LAYER_CLEAR) {
            self.out.fill(rail_render::LAYER_CLEAR);
            return;
        }
        self.fb.blit_scaled(&mut self.out, self.out_w, self.out_h, &mut self.xmap);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rail_math::{Vec2, Vec4};
    use rail_render::{compose_layer, BackendInfo, BackendStats, DrawList, Frame2D, FrameDesc, MeshStore, RenderBackend, Sprite, SpriteList, TextureStore, LAYER_CLEAR};

    /// The same drawing, done on an image or on a clear layer then shown over
    /// that image (as the GPU does), looks the same.
    #[test]
    fn a_layer_over_the_image_matches_drawing_on_it() {
        let (w, h) = (64usize, 48usize);
        let below: Vec<u32> = (0..w * h).map(|i| ((i * 37) as u32 & 0xff) << 16 | ((i * 11) as u32 & 0xff) << 8 | (i as u32 * 5) & 0xff).collect();
        let draw = |px: &mut [u32]| {
            let mut c = rail_ui::UiCanvas::new(px, w, h);
            c.fill_rect(2.0, 2.0, 20.0, 10.0, 0.0, Vec4::new(1.0, 0.5, 0.0, 1.0));
            c.fill_rect(10.0, 6.0, 30.0, 20.0, 5.0, Vec4::new(0.0, 0.0, 1.0, 0.5));
            c.fill_rect(14.0, 8.0, 30.0, 30.0, 8.0, Vec4::new(0.2, 1.0, 0.2, 0.3));
            c.stroke_rect(30.0, 20.0, 30.0, 20.0, 4.0, 2.0, Vec4::new(1.0, 1.0, 1.0, 0.8));
            let mut c = rail_ui::Canvas::new(px, w, h);
            c.shade_rect(0, 30, 40, 18);
            c.shade_rect(20, 36, 40, 12);
            c.text_shadow(2, 38, 1, 0x9fe870, "12.5MS");
        };
        let mut on_image = below.clone();
        draw(&mut on_image);
        let mut layer = vec![LAYER_CLEAR; w * h];
        draw(&mut layer);
        assert!(layer.contains(&LAYER_CLEAR), "parts of the layer stay clear");
        for i in 0..w * h {
            let (a, b) = (on_image[i], compose_layer(layer[i], below[i]));
            for s in [0, 8, 16] {
                let (x, y) = ((a >> s) & 0xff, (b >> s) & 0xff);
                assert!(x.abs_diff(y) <= 2, "pixel {i}: {a:06x} drawn on the image, {b:06x} as a layer");
            }
        }

        // Sprites (the 2D pass) the same way.
        let mut list = SpriteList::with_capacity(4);
        list.push(Sprite::solid(Vec2::ZERO, Vec2::new(2.0, 2.0), 0xff00ff00, 0));
        list.push(Sprite::solid(Vec2::new(0.5, 0.5), Vec2::new(2.0, 2.0), 0x80ff0000, 1));
        list.sort();
        let frame = Frame2D { camera: rail_render::Camera2D { center: Vec2::ZERO, zoom: 8.0 }, clear: None };
        let fb = |fill: Option<&[u32]>| {
            let mut f = Framebuffer::new(w, h, 2);
            f.set_size(w, h);
            match fill {
                Some(px) => f.copy_from(px),
                None => f.clear(LAYER_CLEAR),
            }
            rail_raster::draw_sprites(&mut f, &frame, &TextureStore::new(), &list);
            f
        };
        let (img, lay) = (fb(Some(&below)), fb(None));
        assert!(!lay.is_filled_with(LAYER_CLEAR) && fb(Some(&below)).pixel(0, 0) == below[0]);
        for y in 0..h {
            for x in 0..w {
                let (a, b) = (img.pixel(x, y), compose_layer(lay.pixel(x, y), below[y * w + x]));
                for s in [0, 8, 16] {
                    assert!(((a >> s) & 0xff).abs_diff((b >> s) & 0xff) <= 2, "sprite pixel {x},{y}: {a:06x} vs {b:06x}");
                }
            }
        }
        let mut clear = Framebuffer::new(w, h, 3);
        clear.set_size(w, h);
        clear.clear(LAYER_CLEAR);
        assert!(clear.is_filled_with(LAYER_CLEAR));
    }

    /// A GPU that shows frames itself, recording what it was sent.
    #[derive(Default)]
    struct Shows {
        sent: Vec<((usize, usize), bool)>,
        layer: Vec<u32>,
    }
    impl RenderBackend for Shows {
        fn info(&self) -> BackendInfo {
            BackendInfo { name: "test", gpu: true, threads: 1 }
        }
        fn resize(&mut self, _w: usize, _h: usize) {}
        fn size(&self) -> (usize, usize) {
            (0, 0)
        }
        fn render(&mut self, _f: &FrameDesc, _m: &MeshStore, _l: &DrawList) {}
        fn render_2d(&mut self, _f: &Frame2D, _t: &TextureStore, _l: &SpriteList) {}
        fn read_pixels(&mut self, out: &mut [u32], _w: usize, _h: usize) -> bool {
            out.fill(0x00_40_40_40);
            true
        }
        fn stats(&self) -> BackendStats {
            BackendStats::default()
        }
        fn presents(&self) -> bool {
            true
        }
        fn set_layer(&mut self, px: &[u32], w: usize, _h: usize, rows: (usize, usize), empty: bool) {
            self.sent.push((rows, empty));
            self.layer.resize(px.len(), 0);
            self.layer[rows.0 * w..rows.1 * w].copy_from_slice(&px[rows.0 * w..rows.1 * w]);
        }
    }

    #[test]
    fn the_layer_is_sent_only_where_it_changed() {
        let (w, h) = (16usize, 12usize);
        let mut sync = LayerSync::default();
        let mut gpu = Shows::default();
        let mut px = vec![LAYER_CLEAR; w * h];
        assert_eq!(sync.sync(&px, w, h, &mut gpu), Some((0, h)), "first: all of it");
        assert_eq!(gpu.sent.last(), Some(&((0, h), true)), "and empty: the GPU skips it");
        assert_eq!(sync.sync(&px, w, h, &mut gpu), None, "unchanged: nothing sent");
        px[5 * w + 3] = 0x00ff_ffff;
        px[7 * w + 9] = 0x00ff_ffff;
        assert_eq!(sync.sync(&px, w, h, &mut gpu), Some((5, 8)), "rows 5..8 only");
        assert_eq!(gpu.sent.last(), Some(&((5, 8), false)));
        assert_eq!(gpu.layer, px, "the GPU has the whole layer");
        px[7 * w + 9] = LAYER_CLEAR;
        assert_eq!(sync.sync(&px, w, h, &mut gpu), Some((7, 8)));
        assert_eq!(gpu.layer, px);
        sync.reset();
        assert_eq!(sync.sync(&px, w, h, &mut gpu), Some((0, h)));
    }

    #[test]
    fn engine_frames_through_a_presenting_gpu() {
        let mut eng = Engine::with_output(QualityTier::Low, Some(0), Some((64, 36)), (64, 36));
        assert!(!eng.presents());
        eng.set_gpu(Some(Box::new(Shows::default())));
        assert!(eng.presents());
        // A frame drawn on the GPU: the 2D/UI layer starts clear.
        eng.gpu_frame = true;
        eng.flush();
        assert!(eng.layer_frame && eng.fb.is_filled_with(LAYER_CLEAR));
        eng.resolve();
        assert!(eng.out.iter().all(|&p| p == LAYER_CLEAR), "nothing 2D: the whole layer clear");
        rail_ui::Canvas::new(&mut eng.out, 64, 36).fill_rect(0, 0, 4, 4, 0xff0000);
        // Screenshots compose it over the GPU's image.
        let shot = eng.screen_image().into_owned();
        assert_eq!((shot[0], shot[64 * 20 + 20]), (0xff0000, 0x404040));
        // Without the GPU, frames are shown the usual way again.
        eng.set_gpu(None);
        assert!(!eng.presents() && !eng.present_gpu(640, 360));
    }
}
