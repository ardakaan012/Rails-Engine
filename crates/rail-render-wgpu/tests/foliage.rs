//! Foliage on the GPU: double-sided materials, cut-out shadows (see-through
//! texels cast none) and wind sway. Needs a GPU (or
//! RAIL_GPU_ALLOW_SOFTWARE=1 with a software Vulkan); without one the test
//! says so and passes.

use rail_math::{Mat4, Vec3};
use rail_render::{DrawList, FrameDesc, Image, Look, Mesh, MeshStore, Shading, Surface, TextureStore, Wind};
use std::sync::Arc;

fn red(p: u32) -> f32 {
    ((p >> 16) & 255) as f32
}

#[test]
fn double_sided_cut_out_shadows_and_wind() {
    let (w, h) = (96usize, 96usize);
    let Ok((mut gpu, _)) = rail_render_wgpu::start(w, h) else {
        eprintln!("no GPU: skipped");
        return;
    };
    let mut px = vec![0u32; w * h];
    let mut meshes = MeshStore::new();
    // 1. Inside a box its faces point away: only double-sided shows them.
    let room = meshes.add(Mesh::cuboid(Vec3::splat(2.0), Vec3::new(1.0, 0.0, 0.0)));
    let inside = FrameDesc { view: Mat4::look_at_rh(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0), Vec3::Y), proj: Mat4::perspective_rh(1.0, 1.0, 0.1, 50.0), fog_start: 1000.0, fog_end: 2000.0, ..Default::default() };
    for (two, seen) in [(false, false), (true, true)] {
        let mut list = DrawList::with_capacity(2);
        list.mesh_with(room, Mat4::IDENTITY, Vec3::ONE, Shading::Unlit, Surface { double_sided: two, ..Surface::PLAIN });
        gpu.render(&inside, &meshes, &list);
        assert!(gpu.read_pixels(&mut px, w, h));
        assert_eq!(red(px[(h / 2) * w + w / 2]) > 128.0, seen, "double-sided {two}");
    }

    // 2. A see-through card over the ground: an ordinary one still casts a
    // shadow, a double-sided (cut-out) one does not.
    let mut store = TextureStore::new();
    let clear = store.add(Image::new(4, 4, 0x00ff_ffff));
    gpu.set_textures(Some(Arc::new(store)));
    let ground = meshes.add(Mesh::cuboid(Vec3::new(5.0, 0.05, 5.0), Vec3::ONE));
    let mut card = Mesh::new();
    card.push_quad(Vec3::new(-1.0, 0.0, 1.0), Vec3::new(1.0, 0.0, 1.0), Vec3::new(1.0, 0.0, -1.0), Vec3::new(-1.0, 0.0, -1.0), Vec3::ONE);
    let card = meshes.add(card.finish());
    let above = FrameDesc {
        view: Mat4::look_at_rh(Vec3::new(0.0, 6.0, 0.0), Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0)),
        proj: Mat4::perspective_rh(1.0, 1.0, 0.1, 50.0),
        fog_start: 1000.0,
        fog_end: 2000.0,
        shadow: Some(rail_render::ShadowSettings { size: 1024, distance: 20.0 }),
        light: rail_render::Lighting { dir: Vec3::new(0.0, 1.0, 0.0), color: Vec3::ONE, ambient: Vec3::splat(0.2) },
        ..Default::default()
    };
    let mut under = [0.0; 2];
    for (k, two) in [false, true].into_iter().enumerate() {
        let mut list = DrawList::with_capacity(4);
        list.mesh(ground, Mat4::IDENTITY, Vec3::ONE, Shading::Flat);
        list.mesh_with(card, Mat4::translation(Vec3::new(0.0, 1.0, 0.0)), Vec3::ONE, Shading::Flat, Surface { texture: Some(clear), double_sided: two, ..Surface::PLAIN });
        gpu.render(&above, &meshes, &list);
        assert!(gpu.read_pixels(&mut px, w, h));
        under[k] = red(px[(h / 2) * w + w / 2]);
    }
    println!("ground under the card: plain {} cut-out {}", under[0], under[1]);
    assert!(under[1] > under[0] + 60.0, "cut-out texels let the sun through: {under:?}");

    // 3. Wind toward -X: a pole's top moves left, its bottom stays.
    let pole = meshes.add(Mesh::cuboid(Vec3::new(0.1, 1.0, 0.1), Vec3::new(1.0, 0.0, 0.0)));
    let side = FrameDesc { view: Mat4::look_at_rh(Vec3::new(0.0, 1.0, 4.0), Vec3::new(0.0, 1.0, 0.0), Vec3::Y), proj: Mat4::perspective_rh(0.8, 1.0, 0.1, 50.0), fog_start: 1000.0, fog_end: 2000.0, ..Default::default() };
    let middle = |px: &[u32], y: usize| {
        let xs: Vec<usize> = (0..w).filter(|&x| red(px[y * w + x]) > 128.0).collect();
        xs.iter().sum::<usize>() as f32 / xs.len().max(1) as f32
    };
    let mut at = [[0.0; 2]; 2];
    for (k, strength) in [0.0, 2.0].into_iter().enumerate() {
        let f = FrameDesc { look: Look { wind: Wind { direction: 90.0, strength, speed: 1.0 }, ..Look::CLASSIC }, time: 0.0, ..side };
        let mut list = DrawList::with_capacity(2);
        list.mesh_with(pole, Mat4::translation(Vec3::new(0.0, 1.0, 0.0)), Vec3::ONE, Shading::Unlit, Surface { wind: 1.0, ..Surface::PLAIN });
        gpu.render(&f, &meshes, &list);
        assert!(gpu.read_pixels(&mut px, w, h));
        at[k] = [middle(&px, 24), middle(&px, 72)];
    }
    println!("pole middle (top, bottom): calm {:?} windy {:?}", at[0], at[1]);
    assert!(at[1][0] < at[0][0] - 6.0, "the top sways: {at:?}");
    // (The box has only corners: its sides lean straight from the still
    // bottom to the swaying top.)
    assert!((at[1][1] - at[0][1]).abs() < (at[1][0] - at[0][0]).abs() / 4.0, "the bottom stays: {at:?}");
}
