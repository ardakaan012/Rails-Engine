//! Height fog on the GPU: far things and the horizon take the fog's color,
//! near ones keep theirs, and volumetric fog adds the sun's light in it.
//! Needs a GPU (or RAIL_GPU_ALLOW_SOFTWARE=1 with a software Vulkan);
//! without one the test says so and passes.

use rail_math::{Mat4, Vec3};
use rail_render::{DrawList, FrameDesc, HeightFog, Look, Mesh, MeshStore, Shading, SkyDesc, SkyKind};

fn rgb(p: u32) -> [f32; 3] {
    [((p >> 16) & 255) as f32, ((p >> 8) & 255) as f32, (p & 255) as f32]
}

#[test]
fn height_fog_hides_far_things_and_the_horizon() {
    let (w, h) = (96usize, 96usize);
    let Ok((mut gpu, _)) = rail_render_wgpu::start(w, h) else {
        eprintln!("no GPU: skipped");
        return;
    };
    let fog = HeightFog { color: Vec3::new(0.0, 1.0, 0.0), density: 0.08, height: 0.0, falloff: 0.5, start: 1.0, sun_scatter: 0.0, volumetric: 0.0 };
    let sky = SkyDesc { kind: SkyKind::Gradient { top: Vec3::new(0.0, 0.0, 1.0), horizon: Vec3::new(0.0, 0.0, 1.0), ground: Vec3::new(0.0, 0.0, 1.0) }, energy: 1.0, sun_color: Vec3::ONE, sun_degrees: 0.0, ambient: None };
    let mut f = FrameDesc {
        view: Mat4::look_at_rh(Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 1.0, -10.0), Vec3::Y),
        proj: Mat4::perspective_rh(1.0, 1.0, 0.1, 500.0),
        fog_start: 1000.0,
        fog_end: 2000.0,
        sky: Some(sky),
        look: Look { fog, ..Look::CLASSIC },
        light: rail_render::Lighting { dir: Vec3::new(0.0, 1.0, 0.0), color: Vec3::ONE, ambient: Vec3::splat(0.3) },
        ..Default::default()
    };
    let mut meshes = MeshStore::new();
    // A red wall 2 m away on the left, another 80 m away on the right.
    let wall = meshes.add(Mesh::cuboid(Vec3::new(0.3, 0.3, 0.1), Vec3::new(1.0, 0.0, 0.0)));
    let mut list = DrawList::with_capacity(4);
    list.mesh(wall, Mat4::translation(Vec3::new(-0.75, 1.0, -2.0)), Vec3::ONE, Shading::Unlit);
    list.mesh(wall, Mat4::from_trs(Vec3::new(30.0, 1.0, -80.0), rail_math::Quat::IDENTITY, Vec3::new(60.0, 10.0, 1.0)), Vec3::ONE, Shading::Unlit);
    let mut px = vec![0u32; w * h];
    gpu.render(&f, &meshes, &list);
    assert!(gpu.read_pixels(&mut px, w, h));
    let near = rgb(px[(h / 2) * w + w / 6]);
    let far = rgb(px[(h / 2 + 2) * w + w * 7 / 8]);
    let horizon = rgb(px[(h / 2) * w + w / 2]);
    let up = rgb(px[2 * w + w / 2]);
    println!("near {near:?} far {far:?} horizon {horizon:?} up {up:?}");
    assert!(near[0] > 150.0 && near[1] < 100.0, "near wall stays red: {near:?}");
    assert!(far[1] > 150.0 && far[0] < 100.0, "far wall is in the fog: {far:?}");
    assert!(horizon[1] > 200.0 && horizon[2] < 60.0, "the horizon is fog: {horizon:?}");
    assert!(up[2] > up[1], "straight up: more sky than fog: {up:?}");
    // Volumetric fog adds the sun's light (it reaches everywhere here).
    let plain = horizon;
    f.look.fog.volumetric = 2.0;
    f.look.fog.color = Vec3::ZERO;
    gpu.render(&f, &meshes, &list);
    assert!(gpu.read_pixels(&mut px, w, h));
    let lit = rgb(px[(h / 2) * w + w / 2]);
    println!("volumetric {lit:?}");
    assert!(lit[0] > 20.0 && lit[0] < 255.0, "light shafts: {lit:?} (was {plain:?})");
}
