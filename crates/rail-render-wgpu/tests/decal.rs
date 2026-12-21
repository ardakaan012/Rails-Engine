//! A Decal's card on the GPU is projected onto the surfaces in its box: it
//! covers a floor and the top of a low block on it (the image bends over
//! the step), and nothing outside the box. Needs a GPU (or
//! RAIL_GPU_ALLOW_SOFTWARE=1 with a software Vulkan); without one the test
//! says so and passes.

use rail_math::{Mat4, Quat, Vec3};
use rail_render::{DrawList, FrameDesc, Image, Mesh, MeshStore, Shading, Surface, TextureStore};
use std::sync::Arc;

#[test]
fn decals_are_projected_onto_the_surfaces_under_them() {
    let (w, h) = (128usize, 128usize);
    let Ok((mut gpu, _)) = rail_render_wgpu::start(w, h) else {
        eprintln!("no GPU: skipped");
        return;
    };
    // Camera straight down; flat white light (ambient only).
    let f = FrameDesc {
        view: Mat4::look_at_rh(Vec3::new(0.0, 8.0, 0.01), Vec3::ZERO, Vec3::Y),
        proj: Mat4::perspective_rh(1.0, 1.0, 0.1, 50.0),
        light: rail_render::Lighting { color: Vec3::ZERO, ambient: Vec3::ONE, ..rail_render::Lighting::DEFAULT },
        fog_start: 1000.0,
        fog_end: 2000.0,
        ..Default::default()
    };
    let mut store = TextureStore::new();
    let red = store.add(Image::new(1, 1, 0xffff_0000));
    gpu.set_textures(Some(Arc::new(store)));
    let mut meshes = MeshStore::new();
    let floor = meshes.add(Mesh::cuboid(Vec3::new(6.0, 0.05, 6.0), Vec3::ONE));
    let step = meshes.add(Mesh::cuboid(Vec3::new(0.5, 0.15, 0.5), Vec3::ONE));
    let card = meshes.add(Mesh::card());
    // A 2 × 2 m decal lying on the floor (the card's +Z is up: turned -90°
    // about x, as collect_cards lays Decal nodes), over the step's corner.
    let lay = Mat4::from_trs(Vec3::new(0.5, 0.0, 0.0), Quat::from_axis_angle(Vec3::X, -std::f32::consts::FRAC_PI_2), Vec3::new(2.0, 2.0, 1.0));
    let mut list = DrawList::with_capacity(8);
    list.mesh(floor, Mat4::from_trs(Vec3::new(0.0, -0.05, 0.0), Quat::IDENTITY, Vec3::ONE), Vec3::ONE, Shading::Flat);
    list.mesh(step, Mat4::from_trs(Vec3::new(1.2, 0.15, 0.0), Quat::IDENTITY, Vec3::ONE), Vec3::ONE, Shading::Flat);
    list.mesh_with(card, lay, Vec3::ONE, Shading::Decal, Surface { texture: Some(red), cast_shadow: false, ..Surface::PLAIN });
    gpu.render(&f, &meshes, &list);
    let mut px = vec![0u32; w * h];
    assert!(gpu.read_pixels(&mut px, w, h));
    let _ = std::fs::write("/tmp/decal_gpu.png", rail_assets::png::encode(&px, w, h));
    let at = |x: f32, z: f32, y: f32| {
        let c = (f.proj * f.view).mul_vec4(Vec3::new(x, y, z).extend(1.0));
        let (sx, sy) = (((c.x / c.w * 0.5 + 0.5) * w as f32) as usize, ((0.5 - c.y / c.w * 0.5) * h as f32) as usize);
        px[sy * w + sx]
    };
    let redish = |p: u32| ((p >> 16) & 255) > 150 && ((p >> 8) & 255) < 90;
    assert!(redish(at(0.0, 0.3, 0.0)), "on the floor: {:06x}", at(0.0, 0.3, 0.0));
    assert!(redish(at(1.2, 0.0, 0.3)), "on the step's top: {:06x}", at(1.2, 0.0, 0.3));
    assert!(!redish(at(-1.5, 0.0, 0.0)), "outside the box: {:06x}", at(-1.5, 0.0, 0.0));
    assert!(!redish(at(1.2, 1.3, 0.3)), "beyond its edge: {:06x}", at(1.2, 1.3, 0.3));
}
