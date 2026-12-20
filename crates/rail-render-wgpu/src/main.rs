//! rail-wgpu-check: draws one test scene with the software renderer and
//! with the GPU backend (shading modes, a texture, see-through and glowing
//! surfaces, a shiny metal ball, a mesh with two surfaces, sun shadows, the
//! sky), writes both images
//! (`gpu_check_soft.png`, `gpu_check_gpu.png`) and reports how much they
//! differ and how fast each is. Then the same scene in the modern look
//! (`gpu_check_modern_gpu.png`, `gpu_check_modern_soft.png`).
//!
//! ```text
//! cargo run --release -p rail-render-wgpu --bin rail-wgpu-check
//! ```
#![forbid(unsafe_code)]

use rail_math::{Mat4, Quat, Vec2, Vec3};
use rail_raster::SoftBackend;
use rail_render::{DrawList, FrameDesc, Image, IndexRange, Lighting, Mesh, MeshStore, RenderBackend, Sampler, ShadowSettings, Shading, SkyDesc, SkyKind, Surface, TextureStore};
use rail_render_wgpu::WgpuBackend;
use std::sync::Arc;
use std::time::Instant;

const W: usize = 960;
const H: usize = 540;

fn scene(meshes: &mut MeshStore, list: &mut DrawList, checker: rail_render::TextureHandle) {
    let ground = meshes.add(Mesh::grid(40.0, 40.0, 20, 20, Vec3::new(0.55, 0.6, 0.5)));
    let cube = meshes.add(Mesh::color_cube(0.5));
    let ball = meshes.add(Mesh::sphere(0.7, 16, 24, Vec3::new(0.85, 0.5, 0.3)));
    list.mesh(ground, Mat4::IDENTITY, Vec3::ONE, Shading::Flat);
    for i in 0..24 {
        let a = i as f32 * 0.7;
        let r = 3.0 + i as f32 * 0.4;
        let m = Mat4::from_trs(Vec3::new(a.cos() * r, 0.5, a.sin() * r), Quat::from_axis_angle(Vec3::Y, a), Vec3::ONE);
        list.mesh(cube, m, Vec3::ONE, Shading::Flat);
    }
    // Smooth, textured, see-through, glowing, metal.
    list.mesh(ball, Mat4::translation(Vec3::new(-2.0, 0.7, 1.0)), Vec3::ONE, Shading::Vertex);
    let tex = Surface { texture: Some(checker), uv_scale: Vec2::new(2.0, 2.0), ..Surface::PLAIN };
    list.mesh_with(cube, Mat4::from_trs(Vec3::new(0.0, 1.0, 2.0), Quat::IDENTITY, Vec3::splat(2.0)), Vec3::ONE, Shading::Flat, tex);
    let glass = Surface { opacity: 0.5, ..Surface::PLAIN };
    list.mesh_with(cube, Mat4::translation(Vec3::new(2.0, 0.5, 1.0)), Vec3::new(0.3, 0.6, 1.0), Shading::Flat, glass);
    let glow = Surface { emission: Vec3::new(0.8, 0.2, 0.1), ..Surface::PLAIN };
    list.mesh_with(ball, Mat4::translation(Vec3::new(4.0, 0.7, -1.0)), Vec3::splat(0.2), Shading::Vertex, glow);
    let metal = Surface { roughness: 0.2, metallic: 1.0, ..Surface::PLAIN };
    list.mesh_with(ball, Mat4::translation(Vec3::new(-4.0, 0.7, -1.0)), Vec3::new(0.9, 0.8, 0.5), Shading::Vertex, metal);
    // One mesh, two surfaces (a model with two materials): half the cube's
    // triangles textured, the other half glowing.
    let two = Mat4::from_trs(Vec3::new(-1.0, 0.6, -2.5), Quat::from_axis_angle(Vec3::Y, 0.6), Vec3::splat(1.2));
    let half = (meshes.get(cube).map_or(0, |m| m.indices.len()) / 6 * 3) as u32;
    list.mesh_range(cube, two, Vec3::ONE, Shading::Flat, tex, IndexRange { first: 0, count: half });
    list.mesh_range(cube, two, Vec3::ONE, Shading::Flat, glow, IndexRange { first: half, count: u32::MAX });
    // A normal-mapped slab (texture 1: round bumps; GPU only).
    let bumpy = Surface { normal_texture: Some(rail_render::TextureHandle(1)), roughness: 0.4, uv_scale: Vec2::new(3.0, 3.0), ..Surface::PLAIN };
    list.mesh_with(cube, Mat4::from_trs(Vec3::new(2.5, 0.15, 3.5), Quat::IDENTITY, Vec3::new(2.5, 0.3, 2.5)), Vec3::new(0.8, 0.75, 0.7), Shading::Vertex, bumpy);
}

/// A tangent-space normal map of round bumps (glTF convention, green up).
fn bump_map() -> Image {
    let n = 32u32;
    let mut img = Image::new(n, n, 0);
    for y in 0..n {
        for x in 0..n {
            // A dome in each 16 × 16 cell.
            let (cx, cy) = ((x % 16) as f32 - 7.5, (y % 16) as f32 - 7.5);
            let r2 = (cx * cx + cy * cy) / 56.0;
            let (nx, ny) = if r2 < 1.0 { (cx / 8.0, -cy / 8.0) } else { (0.0, 0.0) };
            let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();
            let b = |v: f32| ((v * 0.5 + 0.5) * 255.0) as u32;
            img.set(x, y, 0xff00_0000 | b(nx) << 16 | b(ny) << 8 | b(nz));
        }
    }
    img
}

fn checker_texture() -> TextureStore {
    let mut img = Image::new(8, 8, 0);
    for y in 0..8 {
        for x in 0..8 {
            img.set(x, y, if (x + y) % 2 == 0 { 0xffff_ffff } else { 0xff30_3040 });
        }
    }
    let mut t = TextureStore::new();
    let h = t.add(img);
    t.set_sampler(h, Sampler { linear: false, repeat: true });
    let b = t.add(bump_map());
    t.set_sampler(b, Sampler { linear: true, repeat: true });
    t
}

fn frame() -> FrameDesc {
    let eye = Vec3::new(0.0, 7.0, 13.0);
    FrameDesc {
        view: Mat4::look_at_rh(eye, Vec3::new(0.0, 0.5, 0.0), Vec3::Y),
        proj: Mat4::perspective_rh(60f32.to_radians(), W as f32 / H as f32, 0.1, 120.0),
        clear_color: 0x202830,
        fog_color: Vec3::new(0.7, 0.78, 0.86),
        fog_start: 30.0,
        fog_end: 80.0,
        light: Lighting { dir: Vec3::new(0.5, 0.8, 0.3).normalize(), color: Vec3::splat(0.85), ambient: Vec3::splat(0.25) },
        shadow: Some(ShadowSettings { size: 2048, distance: 40.0 }),
        sky: Some({
            let kind = SkyKind::Gradient { top: Vec3::new(0.22, 0.42, 0.75), horizon: Vec3::new(0.7, 0.78, 0.86), ground: Vec3::new(0.3, 0.28, 0.25) };
            SkyDesc { kind, energy: 1.0, sun_color: Vec3::ONE, sun_degrees: 2.0, ambient: rail_render::sky_ambient_colors(&kind) }
        }),
        ..Default::default()
    }
}

fn run(name: &str, b: &mut dyn RenderBackend, f: &FrameDesc, meshes: &MeshStore, list: &DrawList, frames: u32) -> (Vec<u32>, f64) {
    b.resize(W, H);
    b.render(f, meshes, list); // warm-up: uploads
    let t = Instant::now();
    for _ in 0..frames {
        b.render(f, meshes, list);
    }
    let ms = t.elapsed().as_secs_f64() * 1000.0 / frames as f64;
    let mut px = vec![0u32; W * H];
    b.read_pixels(&mut px, W, H);
    let s = b.stats();
    println!("{name:9} {ms:7.2} ms/frame  ({} draws, {} of {} triangles)", s.draws, s.tris_drawn, s.tris_submitted);
    (px, ms)
}

fn main() {
    let mut meshes = MeshStore::new();
    let mut list = DrawList::with_capacity(256);
    let textures = Arc::new(checker_texture());
    scene(&mut meshes, &mut list, rail_render::TextureHandle(0));
    let f = frame();
    let mut soft = SoftBackend::new(W, H, std::thread::available_parallelism().map_or(0, |n| n.get().saturating_sub(1)));
    soft.set_textures(Some(textures.clone()));
    let (a, _) = run("software", &mut soft, &f, &meshes, &list, 30);
    let mut gpu = match WgpuBackend::new(W as u32, H as u32) {
        Ok(g) => g,
        Err(e) => {
            println!("GPU backend: {e}");
            std::process::exit(2);
        }
    };
    println!("adapter: {}", gpu.adapter_name());
    gpu.set_textures(Some(textures));
    let (b, _) = run("gpu", &mut gpu, &f, &meshes, &list, 120);
    std::fs::write("gpu_check_soft.png", rail_assets::png::encode(&a, W, H)).expect("write png");
    std::fs::write("gpu_check_gpu.png", rail_assets::png::encode(&b, W, H)).expect("write png");
    // How different: mean channel difference and the share of clearly different pixels.
    let ch = |p: u32, s: u32| ((p >> s) & 255) as i32;
    let (mut sum, mut far) = (0u64, 0usize);
    for (p, q) in a.iter().zip(&b) {
        let d: i32 = [16, 8, 0].iter().map(|s| (ch(*p, *s) - ch(*q, *s)).abs()).max().unwrap_or(0);
        sum += d as u64;
        if d > 48 {
            far += 1;
        }
    }
    let mean = sum as f64 / a.len() as f64;
    let share = far as f64 * 100.0 / a.len() as f64;
    println!("difference: mean {mean:.1} / 255 per pixel, {share:.1} % of pixels clearly different");
    println!("wrote gpu_check_soft.png and gpu_check_gpu.png");
    // Per-pixel lighting on the GPU vs per-vertex on the CPU makes some
    // difference; a broken pipeline makes a lot.
    if mean > 25.0 || share > 15.0 {
        println!("FAIL: the images differ too much");
        std::process::exit(1);
    }
    println!("OK");
    // The modern look (filmic, sky ambient, soft shadows, SSAO, bloom,
    // FXAA): pictures to look at, no comparison.
    let modern = FrameDesc { look: rail_render::Look::MODERN, ..f };
    let (c, _) = run("gpu modern", &mut gpu, &modern, &meshes, &list, 30);
    let (d, _) = run("soft modern", &mut soft, &modern, &meshes, &list, 10);
    std::fs::write("gpu_check_modern_gpu.png", rail_assets::png::encode(&c, W, H)).expect("write png");
    std::fs::write("gpu_check_modern_soft.png", rail_assets::png::encode(&d, W, H)).expect("write png");
    println!("wrote gpu_check_modern_gpu.png and gpu_check_modern_soft.png");
}
