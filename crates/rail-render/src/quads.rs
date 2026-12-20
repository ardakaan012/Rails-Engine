//! 2D drawn on the GPU: sprites and the game UI as one list of quads in
//! window pixels (x right, y down), drawn over the 3D image when a GPU
//! shows frames in the window itself. The CPU draws the same things into
//! the 2D / UI layer otherwise.

use crate::draw2d::{Frame2D, SpriteList, TextureHandle, TextureStore};
use rail_math::Vec2;
use std::sync::Arc;

/// What a quad looks like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuadKind {
    /// A filled box with rounded corners (`radius`), smooth edges.
    Fill,
    /// Only the border of such a box, `border` pixels wide.
    Border,
    /// An image (part `uv` of a texture) times the color.
    Image,
    /// Text: a glyph of an SDF font atlas; `border` is the edge softness
    /// in distance units.
    Glyph,
}

/// Where a quad's texels come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuadTex {
    None,
    Texture(TextureHandle),
    /// A font atlas (`FontAtlas::id`).
    Font(u32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quad2D {
    pub center: Vec2,
    pub half: Vec2,
    /// Turn in radians (clockwise on screen).
    pub rot: f32,
    pub kind: QuadKind,
    pub tex: QuadTex,
    /// Smooth sampling (else nearest: pixel art).
    pub linear: bool,
    /// u0, v0, u1, v1 (u1 < u0 mirrors).
    pub uv: [f32; 4],
    /// Straight (not premultiplied) RGBA, 0..1.
    pub color: [f32; 4],
    pub radius: f32,
    pub border: f32,
    /// Drawn only inside x0, y0, x1, y1.
    pub clip: [f32; 4],
}

/// An SDF font's atlas (one byte a texel: 128 on the outline).
#[derive(Debug)]
pub struct FontAtlas {
    pub id: u32,
    pub w: usize,
    pub h: usize,
    pub texels: Vec<u8>,
}

/// The quads of one frame, in window pixels of a `w × h` frame.
#[derive(Default)]
pub struct Draw2DList {
    pub w: f32,
    pub h: f32,
    pub quads: Vec<Quad2D>,
    /// Fonts used this frame.
    pub fonts: Vec<Arc<FontAtlas>>,
}

/// No clipping.
pub const NO_CLIP: [f32; 4] = [-1.0e9, -1.0e9, 1.0e9, 1.0e9];

impl Draw2DList {
    pub fn with_capacity(n: usize) -> Self {
        Draw2DList { w: 1.0, h: 1.0, quads: Vec::with_capacity(n), fonts: Vec::with_capacity(4) }
    }

    /// Start a frame of `w × h` pixels.
    pub fn begin(&mut self, w: usize, h: usize) {
        self.w = w as f32;
        self.h = h as f32;
        self.quads.clear();
        self.fonts.clear();
    }

    pub fn push(&mut self, q: Quad2D) {
        self.quads.push(q);
    }

    pub fn use_font(&mut self, f: &Arc<FontAtlas>) {
        if !self.fonts.iter().any(|x| x.id == f.id) {
            self.fonts.push(f.clone());
        }
    }

    pub fn is_empty(&self) -> bool {
        self.quads.is_empty()
    }

    /// Sprites (sorted, y-up world through `frame.camera`) as quads in a
    /// `w × h` window, like `rail_raster::draw_sprites` draws them.
    pub fn add_sprites(&mut self, frame: &Frame2D, textures: &TextureStore, list: &SpriteList) {
        let cam = frame.camera;
        let (w, h) = (self.w, self.h);
        let ch = |c: u32, s: u32| ((c >> s) & 0xff) as f32 / 255.0;
        for s in list.iter_sorted() {
            let p = Vec2::new((s.pos.x - cam.center.x) * cam.zoom + w * 0.5, h * 0.5 - (s.pos.y - cam.center.y) * cam.zoom);
            let half = Vec2::new(s.size.x * cam.zoom * 0.5, s.size.y * cam.zoom * 0.5);
            if half.x <= 0.0 || half.y <= 0.0 || p.x + half.x.max(half.y) * 1.5 < 0.0 || p.y + half.x.max(half.y) * 1.5 < 0.0 || p.x - half.x.max(half.y) * 1.5 > w || p.y - half.x.max(half.y) * 1.5 > h {
                continue;
            }
            let color = [ch(s.color, 16), ch(s.color, 8), ch(s.color, 0), ch(s.color, 24)];
            let (kind, tex, uv, linear) = match s.tex.and_then(|t| textures.get(t).map(|i| (t, i))) {
                Some((t, img)) => {
                    let (iw, ih) = (img.w as f32, img.h as f32);
                    let src = if s.src[2] == 0 || s.src[3] == 0 { [0, 0, img.w as u16, img.h as u16] } else { s.src };
                    let (mut u0, v0, mut u1, v1) = (src[0] as f32 / iw, src[1] as f32 / ih, (src[0] + src[2]) as f32 / iw, (src[1] + src[3]) as f32 / ih);
                    if s.flip_x {
                        std::mem::swap(&mut u0, &mut u1);
                    }
                    (QuadKind::Image, QuadTex::Texture(t), [u0, v0, u1, v1], textures.sampler(t).linear)
                }
                None => (QuadKind::Fill, QuadTex::None, [0.0, 0.0, 1.0, 1.0], false),
            };
            self.quads.push(Quad2D { center: p, half, rot: -s.rot, kind, tex, linear, uv, color, radius: 0.0, border: 0.0, clip: NO_CLIP });
        }
    }
}
