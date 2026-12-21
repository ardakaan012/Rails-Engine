//! Color grading on the GPU: saturation, a color table, the vignette.
//! Needs a GPU (or RAIL_GPU_ALLOW_SOFTWARE=1 with a software Vulkan);
//! without one the test says so and passes.

use rail_math::{Mat4, Vec3};
use rail_render::{ColorGrade, DrawList, FrameDesc, Image, Look, Mesh, MeshStore, Shading, TextureStore};
use std::sync::Arc;

#[test]
fn grading_tables_saturation_and_vignette() {
    let (w, h) = (64usize, 64usize);
    let Ok((mut gpu, _)) = rail_render_wgpu::start(w, h) else {
        eprintln!("no GPU: skipped");
        return;
    };
    // A table that swaps red and blue (16 slices of 16×16).
    let mut lut = Image::new(256, 16, 0);
    for g in 0..16u32 {
        for b in 0..16u32 {
            for r in 0..16u32 {
                lut.px[(g * 256 + b * 16 + r) as usize] = 0xff00_0000 | ((b * 17) << 16) | ((g * 17) << 8) | (r * 17);
            }
        }
    }
    let mut store = TextureStore::new();
    let t = store.add(lut);
    store.set_sampler(t, rail_render::Sampler { linear: true, repeat: false });
    gpu.set_textures(Some(Arc::new(store)));
    let mut meshes = MeshStore::new();
    let wall = meshes.add(Mesh::cuboid(Vec3::new(5.0, 5.0, 0.1), Vec3::new(0.9, 0.1, 0.1)));
    let mut list = DrawList::with_capacity(2);
    list.mesh(wall, Mat4::IDENTITY, Vec3::ONE, Shading::Unlit);
    let mut f = FrameDesc { view: Mat4::look_at_rh(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO, Vec3::Y), proj: Mat4::perspective_rh(1.0, 1.0, 0.1, 50.0), fog_start: 1000.0, fog_end: 2000.0, look: Look::CLASSIC, ..Default::default() };
    let mut px = vec![0u32; w * h];
    let mut shot = |gpu: &mut Box<dyn rail_render::RenderBackend>, f: &FrameDesc| {
        gpu.render(f, &meshes, &list);
        assert!(gpu.read_pixels(&mut px, w, h));
        let c = |x: usize, y: usize| {
            let p = px[y * w + x];
            [(p >> 16) & 255, (p >> 8) & 255, p & 255]
        };
        (c(w / 2, h / 2), c(0, 0))
    };
    let (plain, _) = shot(&mut gpu, &f);
    assert!(plain[0] > 200 && plain[2] < 50, "red: {plain:?}");
    f.look.grade = ColorGrade { saturation: 0.0, ..ColorGrade::NEUTRAL };
    let (grey, _) = shot(&mut gpu, &f);
    assert!((grey[0] as i32 - grey[2] as i32).abs() < 4, "grey: {grey:?}");
    f.look.grade = ColorGrade { lut: Some(t), ..ColorGrade::NEUTRAL };
    let (swapped, _) = shot(&mut gpu, &f);
    assert!(swapped[2] > 200 && swapped[0] < 50, "the table swaps red and blue: {swapped:?}");
    f.look.grade = ColorGrade { vignette: 1.0, ..ColorGrade::NEUTRAL };
    let (mid, corner) = shot(&mut gpu, &f);
    assert!(mid[0] > 200 && corner[0] < 60, "vignette: {mid:?} {corner:?}");
}
