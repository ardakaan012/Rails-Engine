//! Scene -> renderer: collect visible mesh instances into a draw list and
//! find the current camera. Backend-neutral (uses `rail-render` types only).

use crate::tree::{NodeKind, SceneTree};
use rail_math::Mat4;
use rail_math::Vec3;
use rail_render::{DrawList, MaterialHandle, MaterialStore, MeshHandle, MeshStore, Shading, Sprite, SpriteList, Surface, TextureHandle, TextureStore};

/// Append a draw command for every mesh instance visible in the tree.
/// Call after `update_transforms`. Returns how many were added.
/// The most copies one MultiMeshInstance3D draws.
pub const MAX_MULTIMESH: u32 = 20000;

fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

/// The place of copy `i` of a MultiMesh (in the MultiMesh node's space).
pub fn multimesh_transform(kind: &NodeKind, i: u32) -> Mat4 {
    let NodeKind::MultiMesh { extent, seed, scale_min, scale_max, random_yaw, .. } = *kind else { return Mat4::IDENTITY };
    let r = |k: u32| hash(seed.wrapping_mul(0x9e37_79b9) ^ hash(i.wrapping_mul(8).wrapping_add(k))) as f32 / u32::MAX as f32;
    let pos = Vec3::new((r(0) * 2.0 - 1.0) * extent.x, (r(1) * 2.0 - 1.0) * extent.y, (r(2) * 2.0 - 1.0) * extent.z);
    let s = scale_min + (scale_max - scale_min) * r(3);
    let rot = if random_yaw { rail_math::Quat::from_axis_angle(Vec3::Y, r(4) * std::f32::consts::TAU) } else { rail_math::Quat::IDENTITY };
    Mat4::from_trs(pos, rot, Vec3::splat(s))
}

/// Whether copy `i` of a MultiMesh is drawn `dist` meters from the camera:
/// all of them up to `thin_start`, fewer and fewer up to `thin_end`, none
/// past it (`thin_end` 0: all, always). The same copies go first each
/// frame, so nothing flickers.
pub fn multimesh_keeps(kind: &NodeKind, i: u32, dist: f32) -> bool {
    let NodeKind::MultiMesh { seed, thin_start, thin_end, .. } = *kind else { return true };
    if thin_end <= 0.0 || dist <= thin_start {
        return true;
    }
    if dist >= thin_end {
        return false;
    }
    let left = 1.0 - (dist - thin_start) / (thin_end - thin_start).max(1e-3);
    let r = hash(seed.wrapping_mul(0x9e37_79b9) ^ hash(i.wrapping_mul(8).wrapping_add(5))) as f32 / u32::MAX as f32;
    r < left
}

/// When `node` is a template under a MultiMeshInstance3D: the MultiMesh's
/// kind, its global transform and the template's local one.
pub fn multimesh_parent(tree: &SceneTree, node: &crate::tree::Node) -> Option<(NodeKind, Mat4, Mat4)> {
    let p = tree.get(node.parent()?)?;
    matches!(p.kind, NodeKind::MultiMesh { .. }).then(|| (p.kind, *p.global(), node.local().to_mat4()))
}

/// How many draws MultiMesh nodes add (for sizing draw lists).
pub fn multimesh_draws(tree: &SceneTree) -> usize {
    tree.iter()
        .filter_map(|(id, n)| match n.kind {
            NodeKind::MultiMesh { count, .. } => Some(count as usize * tree.children(id).count() * 4),
            _ => None,
        })
        .sum()
}

/// Every place a mesh node is drawn: once where it is, or each copy of a
/// MultiMesh it is a template of.
/// With an `eye`, a MultiMesh's copies thin out with distance from it.
fn mesh_places(tree: &SceneTree, node: &crate::tree::Node, eye: Option<Vec3>, mut f: impl FnMut(Mat4)) {
    match multimesh_parent(tree, node) {
        Some((kind, parent, local)) => {
            let NodeKind::MultiMesh { count, .. } = kind else { return };
            for i in 0..count.min(MAX_MULTIMESH) {
                let g = parent * multimesh_transform(&kind, i) * local;
                if let Some(e) = eye {
                    if !multimesh_keeps(&kind, i, (g.transform_point(Vec3::ZERO) - e).length()) {
                        continue;
                    }
                }
                f(g);
            }
        }
        None => f(*node.global()),
    }
}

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
                mesh_places(tree, node, None, |g| {
                    list.mesh_with(mesh, g, tint, shading, surface);
                    n += 1;
                });
            }
        }
    }
    n
}

/// Like `collect_draws_with`, drawing each surface of a mesh with its own
/// material (models with several materials). Returns the nodes drawn.
pub fn collect_draws_meshes(tree: &SceneTree, meshes: &MeshStore, materials: Option<&MaterialStore>, list: &mut DrawList) -> usize {
    collect_draws_meshes_lit(tree, meshes, materials, None, list)
}

/// `collect_draws_meshes` with baked light: nodes with a lightmap draw
/// their baked mesh (`Shading::Baked`).
pub fn collect_draws_meshes_lit(tree: &SceneTree, meshes: &MeshStore, materials: Option<&MaterialStore>, lightmaps: Option<&crate::lightmap::Lightmaps>, list: &mut DrawList) -> usize {
    let mut n = 0;
    for &id in tree.ordered() {
        let Some(node) = tree.get(id) else { continue };
        if let NodeKind::MeshInstance { mesh, tint, shading, material } = node.kind {
            if let Some((m, surface)) = lightmaps.and_then(|l| l.surface(id)).filter(|_| node.visible_in_tree()) {
                list.mesh_with(m, *node.global(), Vec3::ONE, Shading::Baked, surface);
                n += 1;
                continue;
            }
            if node.visible_in_tree() {
                let ambient = probe_light(lightmaps, meshes, mesh, node.global());
                // Part by part, all copies of a part in a row (a MultiMesh's
                // copies are then one instanced draw on the GPU).
                for part in 0..parts_of(meshes, mesh, material) {
                    mesh_places(tree, node, None, |g| {
                        push_mesh(list, meshes, mesh, g, tint, shading, material, materials, part, ambient);
                        if part == 0 {
                            n += 1;
                        }
                    });
                }
            }
        }
    }
    n
}

/// Draws for one mesh node: one per surface of the mesh, each with its own
/// material, or one for the whole mesh. A material on the node replaces
/// the surfaces' materials (it covers the whole mesh).
#[allow(clippy::too_many_arguments)]
fn push_mesh(list: &mut DrawList, meshes: &MeshStore, mesh: MeshHandle, model: Mat4, tint: Vec3, shading: Shading, material: Option<MaterialHandle>, materials: Option<&MaterialStore>, part: usize, ambient: Option<[Vec3; 3]>) {
    match meshes.get(mesh).map(|m| m.surfaces.as_slice()) {
        Some(parts) if !parts.is_empty() && material.is_none() => {
            if let Some(p) = parts.get(part) {
                let (tint, mut surface) = surface_of(tint, p.material, materials);
                surface.ambient = ambient;
                list.mesh_range(mesh, model, tint, shading, surface, p.range);
            }
        }
        _ if part == 0 => {
            let (tint, mut surface) = surface_of(tint, material, materials);
            surface.ambient = ambient;
            list.mesh_with(mesh, model, tint, shading, surface);
        }
        _ => {}
    }
}

/// The light probes' ambient light at a mesh node (its middle), with a
/// lightmap that has probes. One value for all of a MultiMesh's copies (so
/// they still draw together).
fn probe_light(lightmaps: Option<&crate::lightmap::Lightmaps>, meshes: &MeshStore, mesh: MeshHandle, global: &Mat4) -> Option<[Vec3; 3]> {
    let l = lightmaps?;
    l.probes.as_ref()?;
    let c = meshes.get(mesh).map_or(Vec3::ZERO, |m| m.bounds_center);
    l.ambient_at(global.transform_point(c))
}

/// How many draws a mesh node makes per copy (its surfaces, or one).
fn parts_of(meshes: &MeshStore, mesh: MeshHandle, material: Option<MaterialHandle>) -> usize {
    match meshes.get(mesh) {
        Some(m) if material.is_none() => m.surfaces.len().max(1),
        _ => 1,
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
    collect_draws_lod_lit(tree, meshes, materials, eye, None, list)
}

/// `collect_draws_lod_with` with baked light: nodes with a lightmap draw
/// their baked mesh (`Shading::Baked`, no LOD).
pub fn collect_draws_lod_lit(tree: &SceneTree, meshes: &MeshStore, materials: Option<&MaterialStore>, eye: Vec3, lightmaps: Option<&crate::lightmap::Lightmaps>, list: &mut DrawList) -> (usize, usize) {
    let (mut drawn, mut culled) = (0, 0);
    for &id in tree.ordered() {
        let Some(node) = tree.get(id) else { continue };
        if let NodeKind::MeshInstance { mesh, tint, shading, material } = node.kind {
            if !node.visible_in_tree() {
                continue;
            }
            if let Some((m, surface)) = lightmaps.and_then(|l| l.surface(id)) {
                list.mesh_with(m, *node.global(), Vec3::ONE, Shading::Baked, surface);
                drawn += 1;
                continue;
            }
            let ambient = probe_light(lightmaps, meshes, mesh, node.global());
            // Part by part (see collect_draws_meshes_lit); the LOD levels of a
            // model keep its surfaces.
            for part in 0..parts_of(meshes, mesh, material) {
                mesh_places(tree, node, Some(eye), |g| {
                    let pos = g.transform_point(Vec3::ZERO);
                    match meshes.select_lod(mesh, (pos - eye).length()) {
                        Some(m) => {
                            push_mesh(list, meshes, m, g, tint, shading, material, materials, part, ambient);
                            if part == 0 {
                                drawn += 1;
                            }
                        }
                        None => {
                            if part == 0 {
                                culled += 1;
                            }
                        }
                    }
                });
            }
        }
    }
    (drawn, culled)
}

/// One letter of the font Label3D uses (an atlas in the texture store).
#[derive(Clone, Copy, Debug, Default)]
pub struct CardGlyph {
    /// Where it is in the atlas: x, y, w, h (0..1).
    pub uv: [f32; 4],
    /// Its box, left and top offsets and advance, in px at the font's `em`.
    pub w: f32,
    pub h: f32,
    pub left: f32,
    pub top: f32,
    pub advance: f32,
}

/// The font for Label3D: its atlas texture and letters.
pub struct CardFont<'a> {
    pub texture: TextureHandle,
    /// Pixels per em of the atlas; ascent and line height in those px.
    pub em: f32,
    pub ascent: f32,
    pub line_height: f32,
    pub glyph: &'a dyn Fn(char) -> Option<CardGlyph>,
}

/// Draw Sprite3D and Label3D nodes on the card mesh (`Mesh::card`):
/// billboards face the camera of `view`. Returns how many cards.
pub fn collect_cards(tree: &SceneTree, textures: &TextureStore, view: &rail_math::Mat4, card: MeshHandle, font: Option<&CardFont>, list: &mut DrawList) -> usize {
    use rail_math::{Mat4, Quat};
    let inv = view.inverse();
    let cam_rot = Quat::from_rotation_cols(inv.transform_vector(Vec3::X).normalize_or_zero(), inv.transform_vector(Vec3::Y).normalize_or_zero(), inv.transform_vector(Vec3::Z).normalize_or_zero());
    let mut n = 0;
    for &id in tree.ordered() {
        let Some(node) = tree.get(id) else { continue };
        if !matches!(node.kind, NodeKind::Sprite3D { .. } | NodeKind::Label3D { .. } | NodeKind::Decal { .. }) || !node.visible_in_tree() {
            continue;
        }
        let (pos, rot, scale) = node.global().to_trs();
        let base = |billboard: bool| Mat4::from_trs(pos, if billboard { cam_rot } else { rot }, scale);
        match node.kind {
            NodeKind::Sprite3D { texture, pixel_size, color, billboard, sheet } => {
                let Some(img) = textures.get(TextureHandle(texture)).filter(|_| texture != u32::MAX) else { continue };
                let r = sheet.frame_rect(img.w, img.h);
                let (iw, ih) = (img.w.max(1) as f32, img.h.max(1) as f32);
                let (fw, fh) = (r[2] as f32, r[3] as f32);
                let mut uv_scale = rail_math::Vec2::new(fw / iw, fh / ih);
                let mut uv_offset = rail_math::Vec2::new(r[0] as f32 / iw, r[1] as f32 / ih);
                if sheet.flip_h {
                    uv_offset.x += uv_scale.x;
                    uv_scale.x = -uv_scale.x;
                }
                if sheet.flip_v {
                    uv_offset.y += uv_scale.y;
                    uv_scale.y = -uv_scale.y;
                }
                let model = base(billboard) * Mat4::scale(Vec3::new(fw * pixel_size, fh * pixel_size, 1.0));
                let surface = Surface { texture: Some(TextureHandle(texture)), opacity: sheet.opacity, uv_scale, uv_offset, ..Surface::PLAIN };
                list.mesh_with(card, model, color, Shading::Flat, surface);
                n += 1;
            }
            NodeKind::Decal { texture, size, color, sheet } => {
                let Some(img) = textures.get(TextureHandle(texture)).filter(|_| texture != u32::MAX) else { continue };
                let r = sheet.frame_rect(img.w, img.h);
                let (iw, ih) = (img.w.max(1) as f32, img.h.max(1) as f32);
                let mut uv_scale = rail_math::Vec2::new(r[2] as f32 / iw, r[3] as f32 / ih);
                let mut uv_offset = rail_math::Vec2::new(r[0] as f32 / iw, r[1] as f32 / ih);
                if sheet.flip_h {
                    uv_offset.x += uv_scale.x;
                    uv_scale.x = -uv_scale.x;
                }
                if sheet.flip_v {
                    uv_offset.y += uv_scale.y;
                    uv_scale.y = -uv_scale.y;
                }
                // Flat on the node's XZ plane (image top toward -Z), a hair
                // above it so it does not flicker with the surface.
                let lay = Mat4::from_trs(Vec3::new(0.0, 0.01, 0.0), Quat::from_axis_angle(Vec3::X, -std::f32::consts::FRAC_PI_2), Vec3::new(size.x, size.y, 1.0));
                let surface = Surface { texture: Some(TextureHandle(texture)), opacity: sheet.opacity, uv_scale, uv_offset, cast_shadow: false, ..Surface::PLAIN };
                list.mesh_with(card, base(false) * lay, color, Shading::Decal, surface);
                n += 1;
            }
            NodeKind::Label3D { font_size, pixel_size, color, billboard } => {
                let Some(f) = font else { continue };
                let text = tree.text(id);
                if text.is_empty() {
                    continue;
                }
                // Meters per atlas px.
                let k = font_size / f.em * pixel_size;
                let lines: Vec<&str> = text.split('\n').collect();
                let line_h = f.line_height * k;
                let total_h = line_h * lines.len() as f32;
                let m = base(billboard);
                for (li, line) in lines.iter().enumerate() {
                    let width: f32 = line.chars().filter_map(|c| (f.glyph)(c)).map(|g| g.advance).sum::<f32>() * k;
                    // Centered on the node.
                    let mut pen = -width * 0.5;
                    let baseline = total_h * 0.5 - line_h * li as f32 - f.ascent * k;
                    for c in line.chars() {
                        let Some(g) = (f.glyph)(c) else { continue };
                        if g.w > 0.0 && g.h > 0.0 && c != ' ' {
                            let (w, h) = (g.w * k, g.h * k);
                            let x = pen + g.left * k + w * 0.5;
                            let y = baseline + g.top * k - h * 0.5;
                            let model = m * Mat4::from_trs(Vec3::new(x, y, 0.0), Quat::IDENTITY, Vec3::new(w, h, 1.0));
                            let surface = Surface { texture: Some(f.texture), uv_scale: rail_math::Vec2::new(g.uv[2], g.uv[3]), uv_offset: rail_math::Vec2::new(g.uv[0], g.uv[1]), cast_shadow: false, ..Surface::PLAIN };
                            list.mesh_with(card, model, color, Shading::Unlit, surface);
                        }
                        pen += g.advance * k;
                    }
                }
                n += 1;
            }
            _ => {}
        }
    }
    n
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

/// The visible OmniLight3D (`Light` with `range > 0`) and SpotLight3D
/// nodes, for the renderers (the nearest to `eye` when there are too many).
/// Call after `update_transforms`.
pub fn scene_local_lights(tree: &SceneTree, eye: Vec3, out: &mut rail_render::LocalLights) {
    out.clear();
    for &id in tree.ordered() {
        let Some(node) = tree.get(id) else { continue };
        let light = match node.kind {
            NodeKind::Light { color, intensity, range, shadow } if range > 0.0 => Some((color * (intensity * SUN_SCALE), range, None, shadow)),
            NodeKind::SpotLight { color, intensity, range, angle, shadow } if range > 0.0 => Some((color * (intensity * SUN_SCALE), range, Some(angle), shadow)),
            _ => None,
        };
        let Some((color, range, spot, shadow)) = light else { continue };
        if !node.visible_in_tree() || color == Vec3::ZERO {
            continue;
        }
        let g = node.global();
        let pos = g.transform_point(Vec3::ZERO);
        let l = match spot {
            None => rail_render::LocalLight { shadow, ..rail_render::LocalLight::omni(pos, color, range) },
            Some(angle) => rail_render::LocalLight { shadow, ..rail_render::LocalLight::spot(pos, g.transform_vector(Vec3::new(0.0, 0.0, -1.0)), color, range, angle) },
        };
        out.push(l, eye);
    }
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
    fn omni_and_spot_lights_are_collected_with_their_direction() {
        let mut t = SceneTree::new(16);
        let r = t.root();
        t.add(r, "sun", NodeKind::Light { color: Vec3::ONE, intensity: 1.0, range: 0.0, shadow: false }, Transform::IDENTITY).unwrap();
        t.add(r, "bulb", NodeKind::Light { color: Vec3::new(1.0, 0.0, 0.0), intensity: 2.0, range: 4.0, shadow: false }, Transform::from_pos(Vec3::new(0.0, 3.0, 0.0))).unwrap();
        let down = Transform::new(Vec3::new(5.0, 4.0, 0.0), Quat::from_axis_angle(Vec3::new(1.0, 0.0, 0.0), -std::f32::consts::FRAC_PI_2), Vec3::ONE);
        t.add(r, "spot", NodeKind::SpotLight { color: Vec3::ONE, intensity: 1.0, range: 10.0, angle: 25.0, shadow: false }, down).unwrap();
        t.update_transforms();
        let mut out = rail_render::LocalLights::default();
        scene_local_lights(&t, Vec3::ZERO, &mut out);
        assert_eq!(out.count, 2, "the sun is not a local light");
        let bulb = out.lights[0];
        assert!(!bulb.is_spot() && (bulb.color.x - 2.0 * SUN_SCALE).abs() < 1e-5 && bulb.pos.y == 3.0);
        let spot = out.lights[1];
        assert!(spot.is_spot() && (spot.dir - Vec3::new(0.0, -1.0, 0.0)).length() < 1e-4, "{:?}", spot.dir);
        assert!(spot.diffuse(Vec3::new(5.0, 0.0, 0.0), Vec3::Y).x > 0.3);
    }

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
    fn multimesh_repeats_its_children_in_its_box() {
        let mut t = SceneTree::new(16);
        let r = t.root();
        let mm = NodeKind::MultiMesh { count: 50, extent: Vec3::new(5.0, 0.0, 3.0), seed: 7, scale_min: 0.5, scale_max: 2.0, random_yaw: true, thin_start: 0.0, thin_end: 0.0 };
        let at = Transform::new(Vec3::new(100.0, 0.0, 0.0), Quat::IDENTITY, Vec3::ONE);
        let field = t.add(r, "field", mm, at).unwrap();
        let kind = NodeKind::MeshInstance { mesh: MeshHandle(0), tint: Vec3::ONE, shading: Shading::Flat, material: None };
        t.add(field, "blade", kind, Transform::IDENTITY).unwrap();
        t.add(r, "single", kind, Transform::IDENTITY).unwrap();
        t.update_transforms();
        let mut list = DrawList::with_capacity(multimesh_draws(&t) + 8);
        assert_eq!(collect_draws(&t, &mut list), 51, "50 copies, the template itself not, plus the single one");
        for i in 0..50 {
            let p = multimesh_transform(&mm, i).transform_point(Vec3::ZERO);
            assert!(p.x.abs() <= 5.0 && p.y == 0.0 && p.z.abs() <= 3.0, "{p:?}");
            let s = multimesh_transform(&mm, i).transform_vector(Vec3::X).length();
            assert!((0.5..=2.0001).contains(&s), "{s}");
        }
        // The same seed: the same places; another seed: others.
        assert_eq!(format!("{:?}", multimesh_transform(&mm, 3)), format!("{:?}", multimesh_transform(&mm, 3)));
        let NodeKind::MultiMesh { count, extent, scale_min, scale_max, random_yaw, .. } = mm else { unreachable!() };
        let other = NodeKind::MultiMesh { count, extent, seed: 8, scale_min, scale_max, random_yaw, thin_start: 0.0, thin_end: 0.0 };
        assert_ne!(format!("{:?}", multimesh_transform(&mm, 3)), format!("{:?}", multimesh_transform(&other, 3)));
        t.set_visible(field, false);
        t.update_transforms();
        list.clear();
        assert_eq!(collect_draws(&t, &mut list), 1);
    }

    #[test]
    fn multimesh_thins_out_with_distance() {
        let mm = NodeKind::MultiMesh { count: 1000, extent: Vec3::new(5.0, 0.0, 5.0), seed: 3, scale_min: 1.0, scale_max: 1.0, random_yaw: false, thin_start: 10.0, thin_end: 30.0 };
        let kept = |d: f32| (0..1000).filter(|&i| multimesh_keeps(&mm, i, d)).count();
        assert_eq!(kept(5.0), 1000);
        assert_eq!(kept(30.0), 0);
        let mid = kept(20.0);
        assert!((400..600).contains(&mid), "{mid}");
        // Farther: a subset of the nearer ones (no flicker as you walk).
        assert!((0..1000).all(|i| !multimesh_keeps(&mm, i, 25.0) || multimesh_keeps(&mm, i, 15.0)));
        // In a draw list: near copies all, a far field none.
        let mut t = SceneTree::new(16);
        let r = t.root();
        let field = t.add(r, "field", mm, Transform::new(Vec3::new(0.0, 0.0, 100.0), Quat::IDENTITY, Vec3::ONE)).unwrap();
        let kind = NodeKind::MeshInstance { mesh: MeshHandle(0), tint: Vec3::ONE, shading: Shading::Flat, material: None };
        t.add(field, "blade", kind, Transform::IDENTITY).unwrap();
        t.update_transforms();
        let mut meshes = MeshStore::new();
        meshes.add(rail_render::Mesh::sphere(0.5, 4, 6, Vec3::ONE));
        let mut list = DrawList::with_capacity(multimesh_draws(&t) + 8);
        assert_eq!(collect_draws_lod(&t, &meshes, Vec3::ZERO, &mut list).0, 0, "100 m away: thinned to nothing");
        list.clear();
        assert_eq!(collect_draws_lod(&t, &meshes, Vec3::new(0.0, 0.0, 100.0), &mut list).0, 1000, "standing in it: all");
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
