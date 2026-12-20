//! The GPU's 2D pass draws the game UI and sprites like the CPU does.
//! Needs a GPU (or RAIL_GPU_ALLOW_SOFTWARE=1 with a software Vulkan);
//! without one the test says so and passes.

use rail_math::{Vec2, Vec4};
use rail_render::{Camera2D, Draw2DList, Frame2D, Image, Sprite, SpriteList, TextureStore};
use std::sync::Arc;

fn ui(c: &mut rail_ui::UiCanvas, tex: rail_render::TextureHandle, img: &Image) {
    c.fill_rect(10.0, 10.0, 120.0, 50.0, 12.0, Vec4::new(0.9, 0.3, 0.2, 1.0));
    c.fill_rect(60.0, 30.0, 120.0, 60.0, 0.0, Vec4::new(0.1, 0.4, 1.0, 0.5));
    c.stroke_rect(20.0, 100.0, 150.0, 40.0, 8.0, 3.0, Vec4::new(1.0, 1.0, 1.0, 0.9));
    c.text(rail_ui::SdfFont::builtin(), 200.0, 20.0, 28.0, Vec4::new(1.0, 1.0, 0.3, 1.0), "Rail 123");
    c.set_clip(Some((200.0, 80.0, 60.0, 60.0)));
    c.image_tex(190.0, 70.0, 80.0, 80.0, tex, img, Vec4::new(1.0, 1.0, 1.0, 1.0), false);
    c.set_clip(None);
}

#[test]
fn quads_match_the_cpu() {
    let Ok((mut gpu, _)) = rail_render_wgpu::start(320, 160) else {
        eprintln!("no GPU: skipped");
        return;
    };
    let (w, h) = (320usize, 160usize);
    let bg: Vec<u32> = (0..w * h).map(|i| ((i % w) as u32 * 255 / w as u32) << 8 | 0x20).collect();
    let mut store = TextureStore::new();
    let mut img = Image::new(4, 4, 0xff00_0000);
    for y in 0..4 {
        for x in 0..4 {
            img.set(x, y, if (x + y) % 2 == 0 { 0xffff_ffff } else { 0xff20_c040 });
        }
    }
    let tex = store.add(img.clone());
    let store = Arc::new(store);
    gpu.set_textures(Some(store.clone()));
    // CPU: drawn on the background.
    let mut cpu = bg.clone();
    {
        let mut c = rail_ui::UiCanvas::new(&mut cpu, w, h);
        ui(&mut c, tex, &img);
    }
    // A sprite too: textured, turned.
    let mut sprites = SpriteList::with_capacity(4);
    sprites.push(Sprite { tex: Some(tex), src: [0, 0, 4, 4], pos: Vec2::new(60.0, -20.0), size: Vec2::new(30.0, 30.0), rot: 0.3, color: 0xffff_ffff, layer: 0, flip_x: false });
    sprites.sort();
    let frame = Frame2D { camera: Camera2D { center: Vec2::new(0.0, 0.0), zoom: 1.0 }, clear: None };
    let mut cpu_fb = rail_raster::Framebuffer::new(w, h, 1);
    cpu_fb.copy_from(&cpu);
    rail_raster::draw_sprites(&mut cpu_fb, &frame, &store, &sprites);
    let mut cpu_img = vec![0u32; w * h];
    let mut xmap = Vec::new();
    cpu_fb.blit_scaled(&mut cpu_img, w, h, &mut xmap);
    // GPU: the same calls recorded as quads.
    let mut list = Draw2DList::with_capacity(64);
    list.begin(w, h);
    {
        let mut c = rail_ui::UiCanvas::recording(&mut list, w, h);
        ui(&mut c, tex, &img);
    }
    let mut sl = Draw2DList::with_capacity(4);
    sl.begin(w, h);
    sl.add_sprites(&frame, &store, &sprites);
    list.quads.extend(sl.quads.iter().copied());
    let g = gpu.as_any_mut().and_then(|a| a.downcast_mut::<rail_render_wgpu::WgpuBackend>()).expect("wgpu");
    let out = g.quads_image(&list, &bg);
    let _ = std::fs::write("/tmp/quads_gpu.png", rail_assets::png::encode(&out, w, h));
    let _ = std::fs::write("/tmp/quads_cpu.png", rail_assets::png::encode(&cpu_img, w, h));
    let (mut sum, mut far) = (0u64, 0usize);
    for (a, b) in out.iter().zip(&cpu_img) {
        let d: u32 = [0, 8, 16].iter().map(|s| ((a >> s) & 0xff).abs_diff((b >> s) & 0xff)).max().unwrap();
        sum += d as u64;
        if d > 60 {
            far += 1;
        }
    }
    let mean = sum as f64 / (w * h) as f64;
    println!("mean diff {mean:.2}, {far} pixels far off");
    assert!(mean < 3.0 && far < w * h / 100, "GPU 2D differs from the CPU: mean {mean:.2}, {far} far");
}
