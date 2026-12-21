//! Lightmapped surfaces (`Shading::Baked`): the texture's light shows as it
//! is, and a moving thing's sun shadow takes away only the sun's share of
//! it (the texture's alpha). Needs a GPU (or RAIL_GPU_ALLOW_SOFTWARE=1 with
//! a software Vulkan); without one the test says so and passes.

use rail_math::{Mat4, Quat, Vec3};
use rail_render::{DrawList, FrameDesc, Image, Mesh, MeshStore, Shading, Surface, TextureStore};
use std::sync::Arc;

#[test]
fn lightmaps_show_baked_light_and_moving_shadows_take_the_sun_share() {
    let (w, h) = (96usize, 96usize);
    let Ok((mut gpu, _)) = rail_render_wgpu::start(w, h) else {
        eprintln!("no GPU: skipped");
        return;
    };
    // A sun from +x (its shadows fall toward -x) with shadows, classic look; camera above.
    let f = FrameDesc {
        view: Mat4::look_at_rh(Vec3::new(0.0, 8.0, 0.01), Vec3::ZERO, Vec3::Y),
        proj: Mat4::perspective_rh(1.0, 1.0, 0.1, 50.0),
        light: rail_render::Lighting { dir: Vec3::new(0.6, 0.8, 0.0), color: Vec3::splat(0.8), ambient: Vec3::splat(0.2) },
        shadow: Some(rail_render::ShadowSettings { size: 1024, distance: 30.0 }),
        fog_start: 1000.0,
        fog_end: 2000.0,
        ..Default::default()
    };
    let mut meshes = MeshStore::new();
    let floor = meshes.add(Mesh::cuboid(Vec3::new(6.0, 0.05, 6.0), Vec3::ONE));
    let block = meshes.add(Mesh::cuboid(Vec3::new(0.6, 0.6, 0.6), Vec3::ONE));
    let mut px = vec![0u32; w * h];
    let mut shot = |alpha: u32| {
        // Baked light 0.8 (stored as 0.4 = 0x66) all over.
        // (Each its own handle: the backend keeps uploaded textures by handle.)
        let mut store = TextureStore::new();
        let mut t = store.add(Image::new(1, 1, 0xff66_6666));
        if alpha != 255 {
            t = store.add(Image::new(1, 1, (alpha << 24) | 0x0066_6666));
        }
        gpu.set_textures(Some(Arc::new(store)));
        let mut list = DrawList::with_capacity(8);
        list.mesh_with(floor, Mat4::from_trs(Vec3::new(0.0, -0.05, 0.0), Quat::IDENTITY, Vec3::ONE), Vec3::ONE, Shading::Baked, Surface { texture: Some(t), ..Surface::PLAIN });
        list.mesh(block, Mat4::from_trs(Vec3::new(0.0, 2.5, 0.0), Quat::IDENTITY, Vec3::ONE), Vec3::ONE, Shading::Flat);
        gpu.render(&f, &meshes, &list);
        assert!(gpu.read_pixels(&mut px, w, h));
        let g = |x: usize, y: usize| (px[y * w + x] >> 8) & 0xff;
        // In the block's shadow (2.5 m up, the sun at 0.75 across per meter
        // down: 1.9 m toward -x, beside the block's image), and in the open.
        let px_of = |r: f32| (r / 8.0 * (1.0 / 0.5f32.tan()) * w as f32 * 0.5) as usize;
        (g(w / 2 - px_of(1.9), h / 2), g(w / 2 + px_of(3.0), h / 2))
    };
    let (shade_all, open_all) = shot(255);
    let (shade_q, open_q) = shot(160);
    println!("all kept: shadow {shade_all} open {open_all}; quarter kept: shadow {shade_q} open {open_q}");
    for o in [open_all, open_q] {
        assert!((o as i32 - 204).abs() <= 4, "the baked light: {o}");
    }
    assert!((shade_all as i32 - 204).abs() <= 4, "no sun in the bake there: unchanged ({shade_all})");
    assert!((shade_q as i32 - 52).abs() <= 10, "a quarter stays: {shade_q}");
    // Light probes: a draw with its own ambient light uses it.
    let f2 = FrameDesc { light: rail_render::Lighting { color: Vec3::ZERO, ambient: Vec3::splat(0.5), ..f.light }, shadow: None, ..f };
    let mut shot2 = |ambient: Option<[Vec3; 3]>| {
        let mut list = DrawList::with_capacity(4);
        list.mesh_with(floor, Mat4::IDENTITY, Vec3::ONE, Shading::Flat, Surface { ambient, ..Surface::PLAIN });
        gpu.render(&f2, &meshes, &list);
        assert!(gpu.read_pixels(&mut px, w, h));
        px[(h / 2) * w + w / 2]
    };
    let plain = shot2(None);
    let probed = shot2(Some([Vec3::new(1.0, 0.0, 0.0), Vec3::ZERO, Vec3::ZERO]));
    assert_eq!((plain >> 8) & 0xff, 0x80, "the frame's ambient: {plain:06x}");
    assert!((probed >> 16) & 0xff > 0xf0 && (probed >> 8) & 0xff < 0x10, "red from above: {probed:06x}");
}
