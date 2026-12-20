//! Scene -> renderer: collect visible mesh instances into a draw list and
//! find the current camera. Backend-neutral (uses `rail-render` types only).

use crate::tree::{NodeKind, SceneTree};
use rail_math::Mat4;
use rail_math::Vec3;
use rail_render::{DrawList, MaterialHandle, MaterialStore, MeshHandle, MeshStore, Shading, Sprite, SpriteList, Surface, TextureHandle, TextureStore};

/// Append a draw command for every mesh instance visible in the tree.
/// Call after `update_transforms`. Returns how many were added.
pub fn collect_draws(tree: &SceneTree, list: &mut DrawList) -> usize {
    collect_draws_with(tree, None, list)
}

/// Like `collect_draws`, with the nodes' materials from `materials`.
pub fn collect_draws_with(tree: &SceneTree, materials: Option<&MaterialStore>, list: &mut DrawList) -> usize {
    let mut n = 0;
    for &id in tree.ordered() {
        let Some(node) = tree.get(id) else { continue };
        if let NodeKind::MeshInstance { mesh, tint, shading, material } = node.kind {
            if node.visible_in_tree() {
                let (tint, surface) = surface_of(tint, material, materials);
                list.mesh_with(mesh, *node.global(), tint, shading, surface);
                n += 1;
            }
        }
    }
    n
}

/// Like `collect_draws_with`, drawing each surface of a mesh with its own
/// material (models with several materials). Returns the nodes drawn.
pub fn collect_draws_meshes(tree: &SceneTree, meshes: &MeshStore, materials: Option<&MaterialStore>, list: &mut DrawList) -> usize {
    let mut n = 0;
    for &id in tree.ordered() {
        let Some(node) = tree.get(id) else { continue };
        if let NodeKind::MeshInstance { mesh, tint, shading, material } = node.kind {
            if node.visible_in_tree() {
                push_mesh(list, meshes, mesh, *node.global(), tint, shading, material, materials);
                n += 1;
            }
        }
    }
    n
}

/// Draws for one mesh node: one per surface of the mesh, each with its own
/// material, or one for the whole mesh. A material on the node replaces
/// the surfaces' materials (it covers the whole mesh).
#[allow(clippy::too_many_arguments)]
fn push_mesh(list: &mut DrawList, meshes: &MeshStore, mesh: MeshHandle, model: Mat4, tint: Vec3, shading: Shading, material: Option<MaterialHandle>, materials: Option<&MaterialStore>) {
    match meshes.get(mesh).map(|m| m.surfaces.as_slice()) {
        Some(parts) if !parts.is_empty() && material.is_none() => {
            for p in parts {
                let (tint, surface) = surface_of(tint, p.material, materials);
                list.mesh_range(mesh, model, tint, shading, surface, p.range);
            }
        }
        _ => {
            let (tint, surface) = surface_of(tint, material, materials);
            list.mesh_with(mesh, model, tint, shading, surface);
        }
    }
}

/// Tint × albedo and the surface of a mesh node's material (plain without one).
pub fn surface_of(tint: Vec3, material: Option<MaterialHandle>, materials: Option<&MaterialStore>) -> (Vec3, Surface) {
    match material.and_then(|m| materials?.get(m)) {
        Some(m) => (tint.mul_elem(m.albedo), m.surface()),
        None => (tint, Surface::PLAIN),
    }
}

/// Like `collect_draws`, but picks LOD levels by distance from `eye` and
/// skips meshes past their cull distance. Returns (drawn, culled).
pub fn collect_draws_lod(tree: &SceneTree, meshes: &MeshStore, eye: Vec3, list: &mut DrawList) -> (usize, usize) {
    collect_draws_lod_with(tree, meshes, None, eye, list)
}

/// `collect_draws_lod` with the nodes' materials.
pub fn collect_draws_lod_with(tree: &SceneTree, meshes: &MeshStore, materials: Option<&MaterialStore>, eye: Vec3, list: &mut DrawList) -> (usize, usize) {
    let (mut drawn, mut culled) = (0, 0);
    for &id in tree.ordered() {
        let Some(node) = tree.get(id) else { continue };
        if let NodeKind::MeshInstance { mesh, tint, shading, material } = node.kind {
            if !node.visible_in_tree() {
                continue;
            }
            let g = node.global();
            let pos = g.transform_point(Vec3::ZERO);
            match meshes.select_lod(mesh, (pos - eye).length()) {
                Some(m) => {
                    push_mesh(list, meshes, m, *g, tint, shading, material, materials);
                    drawn += 1;
                }
                None => culled += 1,
            }
        }
    }
    (drawn, culled)
}

/// The size in pixels a Sprite2D is drawn at before its node's scale: its
/// image frame's, or `size` without an image (or while it is not loaded).
pub fn sprite_extent(kind: &NodeKind, textures: &TextureStore) -> Option<rail_math::Vec2> {
    let (texture, size, _, sheet) = kind.sprite()?;
    Some(match textures.get(TextureHandle(texture)).filter(|_| texture != u32::MAX) {
        Some(img) => {
            let r = sheet.frame_rect(img.w, img.h);
            rail_math::Vec2::new(r[2] as f32, r[3] as f32)
        }
        None => size,
    })
}

/// One Sprite2D node as a sprite for the 2D renderer. Scenes are in y-down
/// pixels (x right, y down, angles clockwise on screen); the renderer is
/// y-up, so y and the angle are negated. A negative scale mirrors the image.
pub fn sprite_of(node: &crate::tree::Node, textures: &TextureStore) -> Option<Sprite> {
    let (texture, _, color, sheet) = node.kind.sprite()?;
    let extent = sprite_extent(&node.kind, textures)?;
    let g = node.global();
    let p = g.transform_point(Vec3::ZERO);
    let ax = g.transform_vector(Vec3::X);
    let ay = g.transform_vector(Vec3::Y);
    let img = textures.get(TextureHandle(texture)).filter(|_| texture != u32::MAX);
    // flip_v = mirror u and turn half a turn; a mirrored transform flips v.
    let flip_v = sheet.flip_v ^ (ax.x * ay.y - ax.y * ay.x < 0.0);
    let rot = -ax.y.atan2(ax.x) + if flip_v { std::f32::consts::PI } else { 0.0 };
    let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u32;
    Some(Sprite {
        tex: img.map(|_| TextureHandle(texture)),
        src: img.map(|i| sheet.frame_rect(i.w, i.h)).unwrap_or([0; 4]),
        pos: rail_math::Vec2::new(p.x, -p.y),
        size: rail_math::Vec2::new(extent.x * ax.length(), extent.y * ay.length()),
        rot,
        color: c(sheet.opacity) << 24 | c(color.x) << 16 | c(color.y) << 8 | c(color.z),
        layer: p.z.clamp(i16::MIN as f32, i16::MAX as f32) as i16,
        flip_x: sheet.flip_h ^ flip_v,
    })
}

/// Append a sprite for every visible `Sprite2D` node (see `sprite_of`).
pub fn collect_sprites(tree: &SceneTree, textures: &TextureStore, list: &mut SpriteList) -> usize {
    let mut n = 0;
    for &id in tree.ordered() {
        let Some(node) = tree.get(id) else { continue };
        if node.kind.sprite().is_none() || !node.visible_in_tree() {
            continue;
        }
        if let Some(s) = sprite_of(node, textures) {
            list.push(s);
            n += 1;
        }
    }
    n
}

#[derive(Clone, Copy, Debug)]
pub struct CameraView {
    pub view: Mat4,
    pub fov: f32,
    pub near: f32,
    pub far: f32,
}

impl CameraView {
    pub fn proj(&self, aspect: f32) -> Mat4 {
        Mat4::perspective_rh(self.fov, aspect, self.near, self.far)
    }
}

/// The first camera node marked `current` (else the first camera).
pub fn current_camera(tree: &SceneTree) -> Option<CameraView> {
    let mut first = None;
    for &id in tree.ordered() {
        let Some(node) = tree.get(id) else { continue };
        if let NodeKind::Camera { fov, near, far, current } = node.kind {
            let cv = CameraView { view: node.global().inverse(), fov, near, far };
            if current {
                return Some(cv);
            }
            first = first.or(Some(cv));
        }
    }
    first
}

/// Light from a scene's sun, ready for the renderer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SunLight {
    /// Unit direction from the surface towards the light (the renderer's `light_dir`).
    pub to_light: Vec3,
    /// `color × intensity × SUN_SCALE` (the renderer's `light_color`).
    pub color: Vec3,
    /// It casts shadows.
    pub shadow: bool,
}

/// Scale from a light's color × intensity to the renderer's light color, so
/// a white sun of intensity 1 is as bright as the renderer's default light.
pub const SUN_SCALE: f32 = 0.85;

/// The first visible directional light (`Light` with `range <= 0`) in the
/// tree. A light shines along its local -Z axis. Call after `update_transforms`.
pub fn scene_sun(tree: &SceneTree) -> Option<SunLight> {
    for &id in tree.ordered() {
        let Some(node) = tree.get(id) else { continue };
        if let NodeKind::Light { color, intensity, range, shadow } = node.kind {
            if range > 0.0 || !node.visible_in_tree() {
                continue;
            }
            let shines = node.global().transform_vector(Vec3::new(0.0, 0.0, -1.0)).normalize_or_zero();
            if shines == Vec3::ZERO {
                continue;
            }
            return Some(SunLight { to_light: -shines, color: color * (intensity * SUN_SCALE), shadow });
        }
    }
    None
}

/// The first visible WorldEnvironment's sky and energy.
pub fn scene_environment(tree: &SceneTree) -> Option<(crate::tree::Sky, f32)> {
    tree.ordered().iter().filter_map(|id| tree.get(*id)).find_map(|n| match n.kind {
        NodeKind::WorldEnvironment { sky, energy, .. } if n.visible_in_tree() => Some((sky, energy)),
        _ => None,
    })
}

/// The first visible WorldEnvironment's look (classic without one).
pub fn scene_look(tree: &SceneTree) -> rail_render::Look {
    tree.ordered()
        .iter()
        .filter_map(|id| tree.get(*id))
        .find_map(|n| match n.kind {
            NodeKind::WorldEnvironment { look, .. } if n.visible_in_tree() => Some(look),
            _ => None,
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Transform;
    use rail_math::{Quat, Vec3};
    use rail_render::{MeshHandle, Shading};

    #[test]
    fn scene_sun_uses_first_visible_directional_light() {
        let mut t = SceneTree::new(16);
        let r = t.root();
        assert_eq!(scene_sun(&t), None);
        let point = NodeKind::Light { color: Vec3::ONE, intensity: 1.0, range: 5.0, shadow: false };
        t.add(r, "omni", point, Transform::IDENTITY).unwrap();
        // Rotated -90° around X: -Z turns into -Y, so it shines straight down.
        let down = Transform::new(Vec3::ZERO, Quat::from_axis_angle(Vec3::new(1.0, 0.0, 0.0), -std::f32::consts::FRAC_PI_2), Vec3::ONE);
        let sun = t.add(r, "sun", NodeKind::Light { color: Vec3::new(1.0, 0.5, 0.0), intensity: 2.0, range: 0.0, shadow: false }, down).unwrap();
        t.update_transforms();
        let s = scene_sun(&t).unwrap();
        assert!((s.to_light - Vec3::new(0.0, 1.0, 0.0)).length() < 1e-4, "{:?}", s.to_light);
        assert!((s.color - Vec3::new(2.0, 1.0, 0.0) * SUN_SCALE).length() < 1e-4);
        t.set_visible(sun, false);
        t.update_transforms();
        assert_eq!(scene_sun(&t), None);
    }

    #[test]
    fn hidden_subtrees_are_not_drawn_and_camera_is_found() {
        let mut t = SceneTree::new(16);
        let r = t.root();
        let kind = NodeKind::MeshInstance { mesh: MeshHandle(0), tint: Vec3::ONE, shading: Shading::Flat, material: None };
        let g = t.add(r, "group", NodeKind::Node3D, Transform::IDENTITY).unwrap();
        t.add(g, "m1", kind, Transform::IDENTITY).unwrap();
        t.add(r, "m2", kind, Transform::IDENTITY).unwrap();
        let cam_t = Transform::new(Vec3::new(0.0, 0.0, 5.0), Quat::IDENTITY, Vec3::ONE);
        t.add(r, "cam", NodeKind::Camera { fov: 1.0, near: 0.1, far: 50.0, current: true }, cam_t).unwrap();
        t.update_transforms();
        let mut list = DrawList::with_capacity(8);
        assert_eq!(collect_draws(&t, &mut list), 2);
        t.set_visible(g, false);
        t.update_transforms();
        list.clear();
        assert_eq!(collect_draws(&t, &mut list), 1);
        let mut store = MeshStore::new();
        let h = store.add(rail_render::Mesh::sphere(1.0, 12, 16, Vec3::ONE));
        store.build_lods(h, &[0.4, 0.9], &[10.0, 30.0], 60.0);
        assert!(store.get(store.select_lod(h, 20.0).unwrap()).unwrap().tri_count() < store.get(h).unwrap().tri_count());
        assert_eq!(store.select_lod(h, 5.0), Some(h));
        assert_eq!(store.select_lod(h, 70.0), None);
        let cv = current_camera(&t).unwrap();
        let p = cv.view.transform_point(Vec3::ZERO);
        assert!((p - Vec3::new(0.0, 0.0, -5.0)).length() < 1e-4, "{p:?}");
    }
}

#[cfg(test)]
mod sprite_tests {
    use super::*;
    use crate::tree::{SpriteSheet, Transform};
    use rail_math::{Quat, Vec2};

    #[test]
    fn sprites_take_their_frame_flip_and_mirror() {
        let mut textures = TextureStore::new();
        let t = textures.add(rail_render::Image::new(40, 20, 0xffff_ffff)).0;
        let mut tree = SceneTree::new(8);
        let root = tree.root();
        let sheet = SpriteSheet { hframes: 4, vframes: 2, frame: 6, ..SpriteSheet::DEFAULT };
        let kind = NodeKind::Sprite2D { texture: t, size: Vec2::new(1.0, 1.0), color: Vec3::ONE, sheet };
        let a = tree.add(root, "a", kind, Transform::new(Vec3::new(10.0, 20.0, 3.0), Quat::IDENTITY, Vec3::new(2.0, 1.0, 1.0))).unwrap();
        let flipped = NodeKind::Sprite2D { texture: t, size: Vec2::new(1.0, 1.0), color: Vec3::ONE, sheet: SpriteSheet { flip_v: true, opacity: 0.5, ..sheet } };
        let b = tree.add(root, "b", flipped, Transform::IDENTITY).unwrap();
        let c = tree.add(root, "c", kind, Transform::new(Vec3::ZERO, Quat::IDENTITY, Vec3::new(1.0, -1.0, 1.0))).unwrap();
        let plain = NodeKind::Sprite2D { texture: u32::MAX, size: Vec2::new(30.0, 12.0), color: Vec3::ONE, sheet: SpriteSheet::DEFAULT };
        let d = tree.add(root, "d", plain, Transform::IDENTITY).unwrap();
        tree.update_transforms();
        let s = |id| sprite_of(tree.get(id).unwrap(), &textures).unwrap();
        let sa = s(a);
        assert_eq!(sa.src, [20, 10, 10, 10], "frame 6 of 4 x 2: column 2, row 1");
        assert_eq!((sa.size, sa.pos, sa.layer), (Vec2::new(20.0, 10.0), Vec2::new(10.0, -20.0), 3), "y-down scene, y-up renderer");
        assert!(!sa.flip_x && sa.rot.abs() < 1e-6);
        let sb = s(b);
        assert!(sb.flip_x && (sb.rot.abs() - std::f32::consts::PI).abs() < 1e-5, "flip_v: mirrored and half a turn");
        assert_eq!(sb.color >> 24, 127);
        let sc = s(c);
        assert!(sc.flip_x && (sc.rot.abs() - std::f32::consts::PI).abs() < 1e-5, "a negative y scale mirrors like flip_v");
        let sd = s(d);
        assert_eq!((sd.tex, sd.size), (None, Vec2::new(30.0, 12.0)), "no image: a rectangle of its size");
        let mut list = SpriteList::with_capacity(8);
        tree.set_visible(d, false);
        tree.update_transforms();
        assert_eq!(collect_sprites(&tree, &textures, &mut list), 3);
    }
}
