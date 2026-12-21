//! The Material editor's logic: a material file's values as the editor
//! edits them, applying them live to the open scene, saving, and a small
//! preview render (a sphere, cube or plane with the material).

use crate::scene::EditScene;
use rail_math::{Mat4, Vec3};
use rail_raster::{FrameParams, Framebuffer, Renderer, RendererConfig};
use rail_render::{Material, Mesh, Shading, TextureStore};
use rail_scene::{material_to_ron, parse_material, MaterialTextures};
use std::path::Path;
use std::sync::Arc;

/// A material file being edited: its values and its texture paths
/// (project-relative, "" = none).
#[derive(Clone, Debug, PartialEq)]
pub struct MaterialDoc {
    pub rel: String,
    /// Values; the texture handles in it are not used (see the paths).
    pub values: Material,
    pub textures: MaterialTextures,
}

impl MaterialDoc {
    pub fn load(base: &Path, rel: &str) -> Result<MaterialDoc, String> {
        let src = std::fs::read_to_string(base.join(rel)).map_err(|e| format!("{rel}: {e}"))?;
        let (values, textures) = parse_material(&src).map_err(|e| format!("{rel}: {e}"))?;
        Ok(MaterialDoc { rel: rel.to_string(), values, textures })
    }

    pub fn to_ron(&self) -> String {
        material_to_ron(&self.values, &self.textures)
    }

    pub fn save(&self, base: &Path) -> Result<(), String> {
        std::fs::write(base.join(&self.rel), self.to_ron()).map_err(|e| format!("{}: {e}", self.rel))
    }
}

impl EditScene {
    /// The material with `doc`'s values and textures (loaded into the
    /// scene's library).
    pub fn resolve_material(&mut self, doc: &MaterialDoc) -> Result<Material, String> {
        let mut m = doc.values;
        let tex = |s: &mut Self, p: &str| -> Result<_, String> { if p.trim().is_empty() { Ok(None) } else { s.lib.texture(p.trim()).map(Some) } };
        m.albedo_texture = tex(self, &doc.textures.albedo)?;
        m.normal_texture = tex(self, &doc.textures.normal)?;
        m.metal_rough_texture = tex(self, &doc.textures.metal_rough)?;
        m.occlusion_texture = tex(self, &doc.textures.occlusion)?;
        m.emission_texture = tex(self, &doc.textures.emission)?;
        Ok(m)
    }

    /// Show `doc`'s values on every node using that material file, at once
    /// (the file is not written; the scene is not marked changed).
    pub fn preview_material(&mut self, doc: &MaterialDoc) -> Result<Material, String> {
        let m = self.resolve_material(doc)?;
        let h = self.lib.material(&doc.rel)?;
        self.lib.set_material(h, m);
        self.revision += 1;
        Ok(m)
    }

    /// Read a material file again, dropping values shown by `preview_material`.
    pub fn revert_material(&mut self, rel: &str) -> Result<(), String> {
        self.lib.reload_material(rel)?;
        self.revision += 1;
        Ok(())
    }
}

/// Shape the preview shows the material on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewShape {
    Sphere,
    Cube,
    Plane,
}

impl PreviewShape {
    pub const ALL: [PreviewShape; 3] = [PreviewShape::Sphere, PreviewShape::Cube, PreviewShape::Plane];
    pub fn label(self) -> &'static str {
        match self {
            PreviewShape::Sphere => "Sphere",
            PreviewShape::Cube => "Cube",
            PreviewShape::Plane => "Plane",
        }
    }
}

/// Off-screen render of one material on a shape, lit like the default
/// editor light.
pub struct MaterialPreview {
    fb: Framebuffer,
    r: Renderer,
    sphere: Mesh,
    cube: Mesh,
    plane: Mesh,
    xmap: Vec<u32>,
    /// Last image, 0x00RRGGBB, `size * size`.
    pub pixels: Vec<u32>,
    pub size: usize,
}

impl Default for MaterialPreview {
    fn default() -> Self {
        Self::new()
    }
}

impl MaterialPreview {
    pub fn new() -> MaterialPreview {
        MaterialPreview {
            fb: Framebuffer::new(64, 64, 1),
            r: Renderer::new(RendererConfig::default()),
            sphere: Mesh::sphere(1.0, 24, 32, Vec3::ONE),
            cube: Mesh::cuboid(Vec3::splat(0.75), Vec3::ONE),
            plane: Mesh::grid(2.2, 2.2, 1, 1, Vec3::ONE),
            xmap: Vec::new(),
            pixels: Vec::new(),
            size: 0,
        }
    }

    /// Render `m` (textures from `textures`) on `shape`, turned by `yaw`,
    /// into a `size`×`size` image over a checkerboard (to show opacity).
    pub fn render(&mut self, m: &Material, textures: Arc<TextureStore>, shape: PreviewShape, yaw: f32, size: usize) {
        let size = size.clamp(16, 1024);
        let (mw, mh) = self.fb.max_size();
        if size > mw || size > mh {
            self.fb = Framebuffer::new(size.max(mw), size.max(mh), 1);
        }
        self.fb.set_size(size, size);
        self.r.light_dir = Vec3::new(0.5, 0.7, 0.6).normalize();
        self.r.light_color = Vec3::splat(0.9);
        self.r.ambient = Vec3::splat(0.22);
        self.r.cull_backfaces = shape != PreviewShape::Plane;
        self.r.set_textures(Some(textures));
        let eye = Vec3::new(0.0, 0.9, 3.4);
        let view = Mat4::look_at_rh(eye, Vec3::ZERO, Vec3::Y);
        let proj = Mat4::perspective_rh(0.75, 1.0, 0.1, 50.0);
        self.r.begin_frame(&view, &proj, FrameParams { width: size, height: size, clear_color: 0x0020_2226, fog_start: 400.0, fog_end: 2000.0, ..Default::default() });
        // Checkerboard backdrop behind the shape.
        let back = checker();
        self.r.draw_mesh(&back, &Mat4::translation(Vec3::new(0.0, 0.0, -2.0)), Vec3::ONE, Shading::Unlit);
        // The plane (a floor) is stood up toward the camera.
        let tilt = if shape == PreviewShape::Plane { Mat4::rotation_x(1.1) } else { Mat4::IDENTITY };
        let model = Mat4::rotation_y(yaw) * tilt;
        let mesh = match shape {
            PreviewShape::Sphere => &self.sphere,
            PreviewShape::Cube => &self.cube,
            PreviewShape::Plane => &self.plane,
        };
        let shading = if shape == PreviewShape::Sphere { Shading::Vertex } else { Shading::Flat };
        self.r.draw_mesh_surface(mesh, &model, m.albedo, shading, &m.surface());
        self.r.flush(&mut self.fb);
        self.pixels.resize(size * size, 0);
        self.xmap.resize(size, 0);
        self.fb.blit_scaled(&mut self.pixels, size, size, &mut self.xmap);
        self.size = size;
    }
}

/// 8×8 grey checkerboard quad, 6 units wide, facing +Z.
fn checker() -> Mesh {
    let mut m = Mesh::new();
    let n = 8;
    let s = 6.0 / n as f32;
    for y in 0..n {
        for x in 0..n {
            let c = if (x + y) % 2 == 0 { Vec3::splat(0.32) } else { Vec3::splat(0.2) };
            let (x0, y0) = (-3.0 + x as f32 * s, -3.0 + y as f32 * s);
            m.push_quad(Vec3::new(x0, y0, 0.0), Vec3::new(x0 + s, y0, 0.0), Vec3::new(x0 + s, y0 + s, 0.0), Vec3::new(x0, y0 + s, 0.0), c);
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nodes::NewNode;
    use crate::{Primitive, SceneTemplate};

    #[test]
    fn edit_preview_save_and_revert() {
        let dir = std::env::temp_dir().join(format!("rail-mat-edit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("textures")).unwrap();
        rail_assets::png::write(&dir.join("textures/t.png").to_string_lossy(), &[0xff00ff00; 4], 2, 2).unwrap();
        let mut s = EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let cube = s.add_node(root, NewNode::MeshInstance3D(Primitive::Box)).unwrap();
        let rel = s.create_material("wood").unwrap();
        s.set_material(cube, Some(&rel), 1).unwrap();
        let mut doc = MaterialDoc::load(&dir, &rel).unwrap();
        assert_eq!(doc.values, Material::default());
        // Live: the library (what the viewport draws) follows the edits.
        doc.values.emission = Vec3::new(1.0, 0.0, 0.0);
        doc.textures.albedo = "textures/t.png".into();
        let rev = s.revision;
        let m = s.preview_material(&doc).unwrap();
        assert!(s.revision > rev);
        assert!(m.albedo_texture.is_some());
        let h = s.lib.material(&rel).unwrap();
        assert_eq!(s.lib.materials().get(h).unwrap().emission, Vec3::new(1.0, 0.0, 0.0));
        // Revert: back to the file.
        s.revert_material(&rel).unwrap();
        assert_eq!(s.lib.materials().get(h).unwrap().emission, Vec3::ZERO);
        // Save: the file has the values.
        doc.save(&dir).unwrap();
        assert_eq!(MaterialDoc::load(&dir, &rel).unwrap(), doc);
        doc.textures.albedo = "textures/missing.png".into();
        assert!(s.preview_material(&doc).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_shows_the_material() {
        let mut p = MaterialPreview::new();
        let center = |p: &MaterialPreview| p.pixels[p.size / 2 * p.size + p.size / 2];
        let red = Material { albedo: Vec3::new(1.0, 0.0, 0.0), ..Material::default() };
        p.render(&red, Arc::new(TextureStore::new()), PreviewShape::Sphere, 0.0, 64);
        let c = center(&p);
        assert!((c >> 16) & 0xff > 100 && (c >> 8) & 0xff < 30, "{c:06x}");
        let glow = Material { albedo: Vec3::ZERO, emission: Vec3::new(0.0, 0.0, 1.0), ..Material::default() };
        for shape in PreviewShape::ALL {
            p.render(&glow, Arc::new(TextureStore::new()), shape, 0.5, 48);
            assert_eq!(center(&p), 0x0000ff, "{shape:?}");
        }
        // See-through: some backdrop pixels show through the sphere.
        let ghost = Material { opacity: 0.3, ..Material::default() };
        p.render(&ghost, Arc::new(TextureStore::new()), PreviewShape::Sphere, 0.0, 64);
        let mid = p.size / 2;
        let row: Vec<u32> = (mid - 4..mid + 4).map(|x| p.pixels[mid * p.size + x]).collect();
        assert!(row.iter().any(|&c| c & 0xff < 120), "{row:x?}");
    }
}
