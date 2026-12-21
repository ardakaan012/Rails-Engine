//! A spot light with shadows: a box between the light and the floor
//! leaves a dark spot under it; without shadows the floor there is lit.
//! Needs a GPU (or RAIL_GPU_ALLOW_SOFTWARE=1 with a software Vulkan);
//! without one the test says so and passes.

use rail_math::{Mat4, Quat, Vec3};
use rail_render::{DrawList, FrameDesc, LocalLight, Mesh, MeshStore, Shading};

fn frame(shadow: bool) -> FrameDesc {
    // Camera above, looking straight down at the floor; no sun, no fog.
    let mut f = FrameDesc {
        view: Mat4::look_at_rh(Vec3::new(0.0, 8.0, 0.01), Vec3::ZERO, Vec3::Y),
        proj: Mat4::perspective_rh(1.0, 1.0, 0.1, 50.0),
        light: rail_render::Lighting { color: Vec3::ZERO, ambient: Vec3::splat(0.02), ..rail_render::Lighting::DEFAULT },
        fog_start: 1000.0,
        fog_end: 2000.0,
        ..Default::default()
    };
    let spot = LocalLight { shadow, ..LocalLight::spot(Vec3::new(0.0, 5.0, 0.0), Vec3::new(0.0, -1.0, 0.0), Vec3::ONE * 3.0, 12.0, 40.0) };
    f.local_lights.push(spot, Vec3::ZERO);
    f
}

#[test]
fn spot_lights_cast_shadows_on_the_gpu() {
    let (w, h) = (96usize, 96usize);
    let Ok((mut gpu, _)) = rail_render_wgpu::start(w, h) else {
        eprintln!("no GPU: skipped");
        return;
    };
    let mut meshes = MeshStore::new();
    let floor = meshes.add(Mesh::cuboid(Vec3::new(6.0, 0.05, 6.0), Vec3::ONE));
    let block = meshes.add(Mesh::cuboid(Vec3::new(0.6, 0.6, 0.6), Vec3::ONE));
    let mut list = DrawList::with_capacity(8);
    list.mesh(floor, Mat4::from_trs(Vec3::new(0.0, -0.05, 0.0), Quat::IDENTITY, Vec3::ONE), Vec3::ONE, Shading::Flat);
    // The block floats at y = 2.5, so the floor under it is in its shadow
    // but would be lit without one (and the block hides only a little of it).
    list.mesh(block, Mat4::from_trs(Vec3::new(0.0, 2.5, 0.0), Quat::IDENTITY, Vec3::ONE), Vec3::ONE, Shading::Flat);
    let mut px = vec![0u32; w * h];
    let mut lum = |gpu: &mut Box<dyn rail_render::RenderBackend>, f: &FrameDesc, x: usize, y: usize| {
        gpu.render(f, &meshes, &list);
        assert!(gpu.read_pixels(&mut px, w, h));
        let p = px[y * w + x];
        ((p >> 16) & 0xff) + ((p >> 8) & 0xff) + (p & 0xff)
    };
    // A floor point beside the block's image but inside its shadow. Pixels
    // from the center for a floor point r meters out: r / 8 m × the
    // projection (1 / tan(0.5)) × half the width. The block's top (half
    // 0.6 m, 4.9 m from the camera) ends at 0.98 m on that scale; its
    // shadow on the floor reaches 0.6 × 5 / (5 - 3.1) = 1.58 m. 1.27 m is
    // floor in shadow.
    let (cx, cy) = (w / 2, h / 2);
    let px_of = |r: f32| (r / 8.0 * (1.0 / 0.5f32.tan()) * w as f32 * 0.5) as usize;
    let (x, y) = (cx + px_of(1.27), cy);
    let lit = lum(&mut gpu, &frame(false), x, y);
    let dark = lum(&mut gpu, &frame(true), x, y);
    let open = lum(&mut gpu, &frame(true), cx + px_of(2.2), cy);
    let _ = std::fs::write("/tmp/spot_shadow.png", rail_assets::png::encode(&px, w, h));
    println!("lit {lit} dark {dark} open {open}");
    assert!(lit > 150, "the spot lights the floor there: {lit}");
    assert!(dark * 3 < lit, "with shadows on, the block's shadow: {dark} vs {lit}");
    assert!(open > 60, "outside the shadow it stays lit: {open}");
}

/// An omni light with shadows: a box between it and the floor leaves a
/// dark spot beside it (the light all around, a cube of six maps).
#[test]
fn omni_lights_cast_shadows_on_the_gpu() {
    let (w, h) = (96usize, 96usize);
    let Ok((mut gpu, _)) = rail_render_wgpu::start(w, h) else {
        eprintln!("no GPU: skipped");
        return;
    };
    let frame = |shadow: bool| {
        let mut f = FrameDesc {
            view: Mat4::look_at_rh(Vec3::new(0.0, 8.0, 0.01), Vec3::ZERO, Vec3::Y),
            proj: Mat4::perspective_rh(1.0, 1.0, 0.1, 50.0),
            light: rail_render::Lighting { color: Vec3::ZERO, ambient: Vec3::splat(0.02), ..rail_render::Lighting::DEFAULT },
            fog_start: 1000.0,
            fog_end: 2000.0,
            ..Default::default()
        };
        // The bulb 3 m up and 2 m to the -x side: the block's shadow falls
        // toward +x on the floor.
        f.local_lights.push(LocalLight { shadow, ..LocalLight::omni(Vec3::new(-2.0, 3.0, 0.0), Vec3::ONE * 3.0, 12.0) }, Vec3::ZERO);
        f
    };
    let mut meshes = MeshStore::new();
    let floor = meshes.add(Mesh::cuboid(Vec3::new(6.0, 0.05, 6.0), Vec3::ONE));
    let block = meshes.add(Mesh::cuboid(Vec3::new(0.4, 0.4, 0.4), Vec3::ONE));
    let mut list = DrawList::with_capacity(8);
    list.mesh(floor, Mat4::from_trs(Vec3::new(0.0, -0.05, 0.0), Quat::IDENTITY, Vec3::ONE), Vec3::ONE, Shading::Flat);
    list.mesh(block, Mat4::from_trs(Vec3::new(0.0, 1.5, 0.0), Quat::IDENTITY, Vec3::ONE), Vec3::ONE, Shading::Flat);
    let mut px = vec![0u32; w * h];
    let mut lum = |gpu: &mut Box<dyn rail_render::RenderBackend>, f: &FrameDesc, x: usize, y: usize| {
        gpu.render(f, &meshes, &list);
        assert!(gpu.read_pixels(&mut px, w, h));
        let p = px[y * w + x];
        ((p >> 16) & 0xff) + ((p >> 8) & 0xff) + (p & 0xff)
    };
    // Shadow center: from (-2, 3) through the block (0, 1.5) to the floor:
    // x = -2 + 2 × 3 / 1.5 = 2 m. The block's image ends at about 0.6 m.
    let px_of = |r: f32| (r / 8.0 * (1.0 / 0.5f32.tan()) * w as f32 * 0.5) as usize;
    let (x, y) = (w / 2 + px_of(2.0), h / 2);
    let lit = lum(&mut gpu, &frame(false), x, y);
    let dark = lum(&mut gpu, &frame(true), x, y);
    let open = lum(&mut gpu, &frame(true), w / 2 - px_of(2.0), h / 2);
    println!("omni: lit {lit} dark {dark} open {open}");
    assert!(lit > 120, "the bulb lights the floor there: {lit}");
    assert!(dark * 3 < lit, "with shadows on, the block's shadow: {dark} vs {lit}");
    assert!(open > 120, "under the bulb it stays lit: {open}");
}
