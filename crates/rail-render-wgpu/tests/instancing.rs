//! Many copies of one mesh with one surface (a MultiMesh's) are one draw
//! call, and look the same as drawn one by one. Needs a GPU (or
//! RAIL_GPU_ALLOW_SOFTWARE=1 with a software Vulkan); without one the test
//! says so and passes.

use rail_math::{Mat4, Quat, Vec3};
use rail_render::{DrawList, FrameDesc, Mesh, MeshStore, Shading};

#[test]
fn copies_of_a_mesh_are_one_draw_and_look_the_same() {
    let (w, h) = (128usize, 128usize);
    let Ok((mut gpu, _)) = rail_render_wgpu::start(w, h) else {
        eprintln!("no GPU: skipped");
        return;
    };
    let f = FrameDesc {
        view: Mat4::look_at_rh(Vec3::new(0.0, 14.0, 0.01), Vec3::ZERO, Vec3::Y),
        proj: Mat4::perspective_rh(1.0, 1.0, 0.1, 50.0),
        fog_start: 1000.0,
        fog_end: 2000.0,
        ..Default::default()
    };
    let mut meshes = MeshStore::new();
    let cube = meshes.add(Mesh::cuboid(Vec3::splat(0.2), Vec3::ONE));
    let place = |i: usize| Mat4::from_trs(Vec3::new((i % 20) as f32 * 0.6 - 5.7, 0.0, (i / 20) as f32 * 0.6 - 5.7), Quat::from_axis_angle(Vec3::Y, i as f32 * 0.3), Vec3::splat(0.8 + (i % 5) as f32 * 0.1));
    // 400 alike: one draw. The same with every other one a hair different
    // in color (so none can share a draw): 400 draws.
    let mut one = DrawList::with_capacity(512);
    let mut many = DrawList::with_capacity(512);
    for i in 0..400 {
        one.mesh(cube, place(i), Vec3::new(0.8, 0.5, 0.3), Shading::Flat);
        let tint = if i % 2 == 0 { Vec3::new(0.8, 0.5, 0.3) } else { Vec3::new(0.8, 0.5, 0.300001) };
        many.mesh(cube, place(i), tint, Shading::Flat);
    }
    let mut a = vec![0u32; w * h];
    let mut b = vec![0u32; w * h];
    gpu.render(&f, &meshes, &one);
    assert!(gpu.read_pixels(&mut a, w, h));
    let draws_one = gpu.stats().draws;
    gpu.render(&f, &meshes, &many);
    assert!(gpu.read_pixels(&mut b, w, h));
    let draws_many = gpu.stats().draws;
    println!("draws: {draws_one} vs {draws_many}");
    assert_eq!(draws_one, 1);
    assert_eq!(draws_many, 400);
    let differ = a.iter().zip(&b).filter(|(x, y)| x != y).count();
    let covered = a.iter().filter(|&&p| p != a[0]).count();
    assert!(covered > w * h / 10, "the cubes are drawn: {covered}");
    assert!(differ < w * h / 100, "the same picture: {differ} pixels differ");
}
