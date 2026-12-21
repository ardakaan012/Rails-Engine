//! PBR materials on the GPU: the sky's prefiltered reflection on smooth
//! metal, the metallic-roughness, emission and occlusion textures, and
//! normal maps with the mesh's tangents. Needs a GPU (or
//! RAIL_GPU_ALLOW_SOFTWARE=1 with a software Vulkan); without one the test
//! says so and passes.

use rail_math::{Mat4, Vec3};
use rail_render::{DrawList, FrameDesc, Image, Look, Mesh, MeshStore, Sampler, Shading, SkyDesc, SkyKind, Surface, TextureStore};
use std::sync::Arc;

fn rgb(p: u32) -> (f32, f32, f32) {
    (((p >> 16) & 255) as f32, ((p >> 8) & 255) as f32, (p & 255) as f32)
}

/// Average color of the middle of the image.
fn middle(px: &[u32], w: usize, h: usize) -> (f32, f32, f32) {
    let mut s = (0.0, 0.0, 0.0);
    let mut n = 0.0;
    for y in h * 3 / 8..h * 5 / 8 {
        for x in w * 3 / 8..w * 5 / 8 {
            let c = rgb(px[y * w + x]);
            s = (s.0 + c.0, s.1 + c.1, s.2 + c.2);
            n += 1.0;
        }
    }
    (s.0 / n, s.1 / n, s.2 / n)
}

#[test]
fn pbr_textures_reflections_and_normal_maps() {
    let (w, h) = (96usize, 96usize);
    let Ok((mut gpu, _)) = rail_render_wgpu::start(w, h) else {
        eprintln!("no GPU: skipped");
        return;
    };
    let sky = SkyDesc { kind: SkyKind::Gradient { top: Vec3::new(0.1, 0.3, 1.0), horizon: Vec3::new(0.1, 0.3, 1.0), ground: Vec3::new(0.1, 0.3, 1.0) }, energy: 1.0, sun_color: Vec3::ONE, sun_degrees: 0.0, ambient: None };
    let f = FrameDesc {
        view: Mat4::look_at_rh(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO, Vec3::Y),
        proj: Mat4::perspective_rh(0.8, 1.0, 0.1, 50.0),
        fog_start: 1000.0,
        fog_end: 2000.0,
        sky: Some(sky),
        look: Look { ssao: 0.0, bloom: 0.0, fxaa: false, ..Look::MODERN },
        light: rail_render::Lighting { dir: Vec3::new(0.0, 0.0, 1.0), color: Vec3::ZERO, ambient: Vec3::ZERO },
        ..Default::default()
    };
    // A camera-facing quad, white, with texture coordinates.
    let mut meshes = MeshStore::new();
    let mut quad = Mesh::new();
    quad.push_quad(Vec3::new(-1.0, -1.0, 0.0), Vec3::new(1.0, -1.0, 0.0), Vec3::new(1.0, 1.0, 0.0), Vec3::new(-1.0, 1.0, 0.0), Vec3::ONE);
    let quad = meshes.add(quad.finish());
    let mut store = TextureStore::new();
    let solid = |store: &mut TextureStore, c: u32| {
        let t = store.add(Image::new(4, 4, c));
        store.set_sampler(t, Sampler { linear: true, repeat: true });
        t
    };
    // Metallic-roughness: rough 0 (green), metal 1 (blue).
    let mirror_mr = solid(&mut store, 0xff00_00ff);
    let red_glow = solid(&mut store, 0xffff_0000);
    let black_ao = solid(&mut store, 0xff00_0000);
    // A normal map tilted to +x (red high).
    let tilted = solid(&mut store, 0xffe0_80b0);
    gpu.set_textures(Some(Arc::new(store)));
    let mut px = vec![0u32; w * h];
    let mut shot = |gpu: &mut Box<dyn rail_render::RenderBackend>, s: Surface, f: &FrameDesc| {
        let mut list = DrawList::with_capacity(4);
        list.mesh_with(quad, Mat4::IDENTITY, Vec3::ONE, Shading::Vertex, s);
        gpu.render(f, &meshes, &list);
        assert!(gpu.read_pixels(&mut px, w, h));
        middle(&px, w, h)
    };
    // No light, no ambient: matte white is dark; the metal mirror (from
    // its texture) shows the blue sky.
    let matte = shot(&mut gpu, Surface { roughness: 1.0, metallic: 0.0, ..Surface::PLAIN }, &f);
    let mirror = shot(&mut gpu, Surface { roughness: 1.0, metallic: 1.0, metal_rough_texture: Some(mirror_mr), ..Surface::PLAIN }, &f);
    println!("matte {matte:?} mirror {mirror:?}");
    assert!(mirror.2 > matte.2 + 60.0 && mirror.2 > mirror.0 + 40.0, "the mirror reflects the blue sky: {mirror:?} vs {matte:?}");
    // Occlusion takes the reflection away.
    let hidden = shot(&mut gpu, Surface { roughness: 1.0, metallic: 1.0, metal_rough_texture: Some(mirror_mr), occlusion_texture: Some(black_ao), occlusion_strength: 1.0, ..Surface::PLAIN }, &f);
    assert!(hidden.2 < mirror.2 * 0.5, "occluded: {hidden:?}");
    // Emission texture × emission color.
    let glow = shot(&mut gpu, Surface { emission: Vec3::ONE, emission_texture: Some(red_glow), ..Surface::PLAIN }, &f);
    assert!(glow.0 > 150.0 && glow.1 < 40.0, "red glow: {glow:?}");
    // A sun from the side (+x): a normal map tilted toward it lights the
    // surface; the flat one barely.
    let lit = FrameDesc { light: rail_render::Lighting { dir: Vec3::new(0.9, 0.0, 0.3).normalize_or_zero(), color: Vec3::ONE, ambient: Vec3::ZERO }, ..f };
    let flat = shot(&mut gpu, Surface::PLAIN, &lit);
    let bumped = shot(&mut gpu, Surface { normal_texture: Some(tilted), ..Surface::PLAIN }, &lit);
    let weak = shot(&mut gpu, Surface { normal_texture: Some(tilted), normal_scale: 0.0, ..Surface::PLAIN }, &lit);
    println!("flat {flat:?} bumped {bumped:?} weak {weak:?}");
    assert!(bumped.0 > flat.0 + 20.0, "tilted toward the sun: brighter");
    assert!((weak.0 - flat.0).abs() < 8.0, "strength 0 = flat");
}
