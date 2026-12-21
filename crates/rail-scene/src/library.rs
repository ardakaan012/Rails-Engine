//! `MeshLibrary`: the resource manager for scenes. Named meshes built from
//! descriptions (`Cuboid(..)`, `Sphere(..)`, `Grid(..)`, `ColorCube(..)`,
//! `Wedge(..)`) or imported from files (`Obj("x.obj")`, `Gltf("x.glb")`),
//! loaded once and shared by handle. Reloading a scene whose description
//! changed rebuilds the mesh in place (same handle, bumped version), which is
//! what hot reload needs.
//!
//! It also loads materials (`.rmat` files) and the textures they use (PNG),
//! once per path, and rebuilds them in place when their files change.

use crate::serialize::SceneResources;
use rail_assets::Value;
use rail_math::{Vec2, Vec3};
use rail_render::{AnimGraph, Clip, Image, IndexRange, Material, MaterialHandle, MaterialStore, Mesh, MeshHandle, MeshStore, Sampler, SubMesh, TextureHandle, TextureStore};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct MeshLibrary {
    /// A model file (`Obj`/`Gltf`) that is not there loads as a small
    /// magenta cube instead of failing (the editor: a scene still opens
    /// when a model was deleted). Off by default: the game reports it.
    pub placeholder_missing: bool,
    /// Model files shown as placeholders (relative paths).
    missing: Vec<String>,
    /// Instanced scenes that could not be loaded, with why (editor only;
    /// see `placeholder_missing`).
    pub missing_scenes: Vec<(String, String)>,
    base: PathBuf,
    meshes: Vec<(String, MeshHandle, Option<Value>)>,
    customs: Vec<String>,
    files: Vec<String>,
    /// Materials by project-relative path.
    material_paths: Vec<(String, MaterialHandle)>,
    materials: MaterialStore,
    /// Textures by project-relative path (shared with the renderer).
    texture_paths: Vec<(String, TextureHandle)>,
    textures: Arc<TextureStore>,
    /// Skeleton and bind-pose mesh of skinned glTF meshes.
    models: Vec<(MeshHandle, Arc<rail_assets::gltf::Model>)>,
    /// Set by `build` for the mesh being made.
    pending_model: Option<Arc<rail_assets::gltf::Model>>,
    /// Animation libraries: the files of an Animator and their clips.
    anim_libs: Vec<(Vec<String>, Vec<Arc<Clip>>)>,
    /// Animation trees: file, contents, and the library of its animations.
    graphs: Vec<(String, Arc<AnimGraph>, AnimLibHandle)>,
    /// UI themes by path.
    themes: Vec<(String, Arc<crate::theme::Theme>)>,
    /// Sound files (.wav, .ogg) by path: the file's bytes (decoded by the
    /// runtime) and a change counter (bumped on reload).
    sounds: Vec<(String, Arc<[u8]>, u32, rail_audio::SoundImport)>,
    /// The square mesh and soft dot particles are drawn with (made once).
    particle_look: Option<rail_fx::ParticleLook>,
    /// AnimatedSprite2D animation files (`.rframes`) by path.
    sprite_frames: Vec<(String, Arc<crate::sprite_anim::SpriteFrames>)>,
    /// TileMap2D cells, one entry per node read from a scene.
    tile_cells: Vec<Arc<crate::tilemap::TileCells>>,
    /// The round image of soft 2D particles (made once).
    dot_2d: Option<TextureHandle>,
}

/// An AnimationTree's tree file (see `MeshLibrary::anim_graph`). The
/// default is "no tree".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnimGraphHandle(pub u32);

impl Default for AnimGraphHandle {
    fn default() -> Self {
        AnimGraphHandle(u32::MAX)
    }
}

/// An Animator's set of clips (see `MeshLibrary::anim_library`).
/// The default is the empty library.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnimLibHandle(pub u32);

impl Default for AnimLibHandle {
    fn default() -> Self {
        AnimLibHandle(u32::MAX)
    }
}

/// `<sound>.import`: a sound's import settings.
pub fn sound_import_path(rel: &str) -> String {
    format!("{rel}.import")
}

/// A sound's import settings file (`SoundImport(gain_db: -3, mono: true)`);
/// None when there is none. Errors: a broken file.
pub fn read_sound_import(path: &Path) -> Option<rail_audio::SoundImport> {
    let src = std::fs::read_to_string(path).ok()?;
    parse_sound_import(&src).ok()
}

pub fn parse_sound_import(src: &str) -> Result<rail_audio::SoundImport, String> {
    let v = rail_assets::parse_ron(src).map_err(|e| e.to_string())?;
    if v.name() != Some("SoundImport") {
        return Err("a sound import file must contain SoundImport(..)".into());
    }
    let d = rail_audio::SoundImport::DEFAULT;
    let b = |k: &str, def: bool| v.get(k).and_then(|x| x.as_bool()).unwrap_or(def);
    Ok(rail_audio::SoundImport {
        gain_db: v.get("gain_db").and_then(|x| x.as_f32()).filter(|x| x.is_finite()).unwrap_or(d.gain_db).clamp(-60.0, 24.0),
        normalize: b("normalize", d.normalize),
        trim: b("trim", d.trim),
        mono: b("mono", d.mono),
        max_rate: v.get("max_rate").and_then(|x| x.as_u32()).unwrap_or(d.max_rate),
    })
}

/// Write a sound's import settings (the defaults: the file is removed).
pub fn write_sound_import(path: &Path, s: &rail_audio::SoundImport) -> Result<(), String> {
    use rail_assets::value::Value;
    if s.is_default() {
        if path.exists() {
            std::fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        return Ok(());
    }
    let v = Value::st(
        "SoundImport",
        vec![("gain_db", Value::num(s.gain_db)), ("normalize", Value::Bool(s.normalize)), ("trim", Value::Bool(s.trim)), ("mono", Value::Bool(s.mono)), ("max_rate", Value::num(s.max_rate))],
    );
    std::fs::write(path, rail_assets::value::to_ron(&v)).map_err(|e| format!("{}: {e}", path.display()))
}

fn sampler_of(s: &rail_assets::texture_import::TextureImport) -> Sampler {
    Sampler { linear: s.filter == rail_assets::texture_import::Filter::Linear, repeat: s.repeat }
}

/// The texture files of a material (`.rmat`), project-relative; "" = none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MaterialTextures {
    pub albedo: String,
    pub normal: String,
    /// glTF's metallic-roughness texture (green: roughness, blue: metallic).
    pub metal_rough: String,
    /// Ambient occlusion (red).
    pub occlusion: String,
    pub emission: String,
}

impl MaterialTextures {
    /// (field name in the file, path) of each slot.
    pub fn slots(&self) -> [(&'static str, &str); 5] {
        [("albedo_texture", &self.albedo), ("normal_texture", &self.normal), ("metal_rough_texture", &self.metal_rough), ("occlusion_texture", &self.occlusion), ("emission_texture", &self.emission)]
    }

    /// The slot named like a file field (see `slots`).
    pub fn slot_mut(&mut self, field: &str) -> Option<&mut String> {
        match field {
            "albedo_texture" => Some(&mut self.albedo),
            "normal_texture" => Some(&mut self.normal),
            "metal_rough_texture" => Some(&mut self.metal_rough),
            "occlusion_texture" => Some(&mut self.occlusion),
            "emission_texture" => Some(&mut self.emission),
            _ => None,
        }
    }
}

/// Text form of a material (`.rmat`). Texture paths are relative to the
/// project folder; an empty path means no texture.
pub fn material_to_ron(m: &Material, t: &MaterialTextures) -> String {
    let v3 = |v: Vec3| Value::tup(&[v.x, v.y, v.z]);
    rail_assets::to_ron(&Value::st(
        "Material",
        vec![
            ("albedo", v3(m.albedo)),
            ("albedo_texture", Value::str(&t.albedo)),
            ("emission", v3(m.emission)),
            ("opacity", Value::num(m.opacity)),
            ("roughness", Value::num(m.roughness)),
            ("metallic", Value::num(m.metallic)),
            ("normal_texture", Value::str(&t.normal)),
            ("uv_scale", Value::tup(&[m.uv_scale.x, m.uv_scale.y])),
            ("metal_rough_texture", Value::str(&t.metal_rough)),
            ("occlusion_texture", Value::str(&t.occlusion)),
            ("emission_texture", Value::str(&t.emission)),
            ("normal_scale", Value::num(m.normal_scale)),
            ("occlusion_strength", Value::num(m.occlusion_strength)),
            ("double_sided", Value::Bool(m.double_sided)),
            ("wind", Value::num(m.wind)),
        ],
    ))
}

/// A material file's values (without texture handles) and texture paths.
/// Fields older files lack get their defaults (they look as before).
pub fn parse_material(src: &str) -> Result<(Material, MaterialTextures), String> {
    let v = rail_assets::parse_ron(src).map_err(|e| e.to_string())?;
    if v.name() != Some("Material") {
        return Err("a material file must contain Material(..)".into());
    }
    let d = Material::default();
    let tex = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    let uv = v.get("uv_scale").and_then(|x| x.floats::<2>()).map(|a| Vec2::new(a[0], a[1])).unwrap_or(d.uv_scale);
    Ok((
        Material {
            albedo: vec3(&v, "albedo", d.albedo)?,
            emission: vec3(&v, "emission", d.emission)?,
            opacity: f(&v, "opacity", d.opacity)?.clamp(0.0, 1.0),
            roughness: f(&v, "roughness", d.roughness)?.clamp(0.0, 1.0),
            metallic: f(&v, "metallic", d.metallic)?.clamp(0.0, 1.0),
            uv_scale: uv,
            normal_scale: f(&v, "normal_scale", d.normal_scale)?.clamp(0.0, 4.0),
            occlusion_strength: f(&v, "occlusion_strength", d.occlusion_strength)?.clamp(0.0, 1.0),
            double_sided: v.get("double_sided").and_then(|x| x.as_bool()).unwrap_or(false),
            wind: f(&v, "wind", d.wind)?.clamp(0.0, 4.0),
            ..Material::default()
        },
        MaterialTextures { albedo: tex("albedo_texture"), normal: tex("normal_texture"), metal_rough: tex("metal_rough_texture"), occlusion: tex("occlusion_texture"), emission: tex("emission_texture") },
    ))
}

/// `MeshLibrary` + the `MeshStore` it fills, borrowed together.
pub struct Binder<'a> {
    pub lib: &'a mut MeshLibrary,
    pub store: &'a mut MeshStore,
}

fn col(v: Option<&Value>) -> Result<Vec3, String> {
    match v {
        None => Ok(Vec3::splat(0.8)),
        Some(v) => v.floats::<3>().map(|c| Vec3::new(c[0], c[1], c[2])).ok_or_else(|| "color must be (r, g, b)".into()),
    }
}

fn f(v: &Value, k: &str, def: f32) -> Result<f32, String> {
    match v.get(k) {
        None => Ok(def),
        Some(x) => x.as_f32().ok_or_else(|| format!("{k} must be a number")),
    }
}

fn vec3(v: &Value, k: &str, def: Vec3) -> Result<Vec3, String> {
    match v.get(k) {
        None => Ok(def),
        Some(x) => x.floats::<3>().map(|a| Vec3::new(a[0], a[1], a[2])).ok_or_else(|| format!("{k} must be (x, y, z)")),
    }
}

impl MeshLibrary {
    /// `base`: folder that relative file paths in descriptions resolve against.
    pub fn new(base: impl AsRef<Path>) -> Self {
        Self {
            placeholder_missing: false,
            missing: Vec::new(),
            missing_scenes: Vec::new(),
            base: base.as_ref().to_path_buf(),
            meshes: Vec::new(),
            customs: Vec::new(),
            files: Vec::new(),
            material_paths: Vec::new(),
            materials: MaterialStore::new(),
            texture_paths: Vec::new(),
            textures: Arc::new(TextureStore::new()),
            models: Vec::new(),
            pending_model: None,
            anim_libs: Vec::new(),
            sprite_frames: Vec::new(),
            tile_cells: Vec::new(),
            dot_2d: None,
            graphs: Vec::new(),
            themes: Vec::new(),
            sounds: Vec::new(),
            particle_look: None,
        }
    }

    /// What Particles3D nodes are drawn with: a square mesh in `store` and
    /// the soft dot in the library's textures (made on first use, then the
    /// same ones; made again if `store` is a different, newer one).
    pub fn particle_look(&mut self, store: &mut MeshStore) -> rail_fx::ParticleLook {
        if let Some(l) = self.particle_look {
            if store.get(l.square).is_some_and(|m| m.vertices.len() == 4 && m.indices.len() == 6 && m.bounds_radius > 0.70 && m.bounds_radius < 0.71) {
                return l;
            }
        }
        let square = store.add(rail_fx::square_mesh());
        let soft_dot = match self.particle_look.and_then(|l| l.soft_dot) {
            Some(t) => t,
            None => Arc::make_mut(&mut self.textures).add(rail_fx::soft_dot_image()),
        };
        let l = rail_fx::ParticleLook { square, soft_dot: Some(soft_dot) };
        self.particle_look = Some(l);
        l
    }

    pub fn bind<'a>(&'a mut self, store: &'a mut MeshStore) -> Binder<'a> {
        Binder { lib: self, store }
    }

    /// Register a mesh made in code under a name (no description: it is not
    /// written to scene files, which must then be loaded with the same code).
    pub fn insert(&mut self, store: &mut MeshStore, name: &str, mesh: Mesh) -> MeshHandle {
        let h = store.add(mesh);
        self.meshes.push((name.to_string(), h, None));
        h
    }

    /// Registered meshes: (name, handle).
    pub fn names(&self) -> impl Iterator<Item = (&str, MeshHandle)> {
        self.meshes.iter().map(|m| (m.0.as_str(), m.1))
    }

    /// Description a named mesh was built from (None for code-made meshes).
    pub fn desc(&self, name: &str) -> Option<&Value> {
        self.meshes.iter().find(|m| m.0 == name).and_then(|m| m.2.as_ref())
    }

    pub fn name_of(&self, h: MeshHandle) -> Option<&str> {
        self.meshes.iter().find(|m| m.1 == h).map(|m| m.0.as_str())
    }

    /// `base`, or `base_2`, `base_3`, ... whichever is not taken yet.
    pub fn unique_name(&self, base: &str) -> String {
        if self.find(base).is_none() {
            return base.to_string();
        }
        (2..).map(|i| format!("{base}_{i}")).find(|n| self.find(n).is_none()).expect("unbounded")
    }

    /// Base folder for relative file paths.
    pub fn base(&self) -> &Path {
        &self.base
    }

    pub fn find(&self, name: &str) -> Option<MeshHandle> {
        self.meshes.iter().find(|m| m.0 == name).map(|m| m.1)
    }

    /// Files imported so far (absolute or relative to the working dir), for
    /// hot-reload watching.
    pub fn files(&self) -> &[String] {
        &self.files
    }

    /// Model files that are missing (shown as placeholders; see
    /// `placeholder_missing`).
    pub fn missing(&self) -> &[String] {
        &self.missing
    }

    /// Build a mesh from a description.
    pub fn build(&mut self, desc: &Value) -> Result<Mesh, String> {
        let kind = desc.name().ok_or("mesh resource must be e.g. Cuboid(..) or Obj(\"file\")")?;
        if let ("Obj" | "Gltf", Some(rel)) = (kind, desc.items().first().and_then(|v| v.as_str())) {
            let rel = rel.to_string();
            let path = self.base.join(&rel);
            self.missing.retain(|m| *m != rel);
            if self.placeholder_missing && !path.is_file() {
                // Watched, so it loads when the file comes back.
                self.note_file(&path.to_string_lossy());
                self.missing.push(rel);
                return Ok(Mesh::cuboid(Vec3::splat(0.25), Vec3::new(1.0, 0.0, 1.0)));
            }
        }
        let file = |s: &Self| -> Result<String, String> {
            let p = desc.items().first().and_then(|v| v.as_str()).ok_or_else(|| format!("{kind} needs a file name"))?;
            Ok(s.base.join(p).to_string_lossy().into_owned())
        };
        // `tile: 2`: textures repeat every 2 m on every face (box-projected
        // UVs) instead of stretching once over each face.
        let tile = f(desc, "tile", 0.0)?;
        let mut mesh = match kind {
            "Cuboid" => Mesh::cuboid(vec3(desc, "half", Vec3::splat(0.5))?, col(desc.get("color"))?),
            "ColorCube" => Mesh::color_cube(f(desc, "half", 0.5)?),
            "Sphere" => {
                let n = |k: &str, d: u32| desc.get(k).and_then(|v| v.as_u32()).unwrap_or(d).clamp(3, 64) as usize;
                Mesh::sphere(f(desc, "radius", 0.5)?, n("rings", 8), n("segments", 12), col(desc.get("color"))?)
            }
            "Grid" => {
                let size = desc.get("size").and_then(|v| v.floats::<2>()).unwrap_or([10.0, 10.0]);
                let div = desc.get("div").and_then(|v| v.floats::<2>()).unwrap_or([10.0, 10.0]);
                Mesh::grid(size[0], size[1], div[0].clamp(1.0, 512.0) as usize, div[1].clamp(1.0, 512.0) as usize, col(desc.get("color"))?)
            }
            "Wedge" => Mesh::wedge(vec3(desc, "lo", Vec3::splat(-0.5))?, vec3(desc, "hi", Vec3::splat(0.5))?, col(desc.get("color"))?),
            "Obj" => {
                let p = file(self)?;
                self.note_file(&p);
                self.note_file(&rail_assets::model_import::sidecar_path(&p));
                // `Obj("x.obj", ["a.rmat", ...])`: a material file per MTL
                // material, as `Gltf`.
                match desc.items().get(1).filter(|v| matches!(v, Value::List(_))) {
                    None => rail_assets::obj::load(&p)?,
                    Some(list) => {
                        let model = rail_assets::obj::load_model(&p)?;
                        let paths: Vec<String> = list.items().iter().map(|v| v.as_str().unwrap_or("").to_string()).collect();
                        let mut mesh = model.mesh;
                        for part in &model.parts {
                            let path = part.material.and_then(|i| paths.get(i)).filter(|p| !p.is_empty());
                            let material = match path {
                                Some(rel) => match self.material(rel) {
                                    Ok(h) => Some(h),
                                    Err(_) if self.placeholder_missing => None,
                                    Err(e) => return Err(e),
                                },
                                None => None,
                            };
                            mesh.surfaces.push(SubMesh { range: IndexRange { first: part.first, count: part.count }, material });
                        }
                        mesh
                    }
                }
            }
            "Gltf" => {
                let p = file(self)?;
                self.note_file(&p);
                self.note_file(&rail_assets::model_import::sidecar_path(&p));
                let mut model = rail_assets::gltf::load_model(&p)?;
                // `hero.bonemap` next to `hero.glb`: which bones of other
                // models' clips move which of this one's.
                let map_path = std::path::Path::new(&p).with_extension("bonemap");
                if map_path.is_file() {
                    let map_file = map_path.to_string_lossy().into_owned();
                    self.note_file(&map_file);
                    if let Some(sk) = model.skeleton.as_mut() {
                        let src = std::fs::read_to_string(&map_path).map_err(|e| format!("{map_file}: {e}"))?;
                        let pairs = rail_render::anim::parse_bone_map(&src).map_err(|e| format!("{map_file}: {e}"))?;
                        sk.set_map(&pairs).map_err(|e| format!("{map_file}: {e}"))?;
                    }
                }
                let mut mesh = model.rest_mesh();
                // `Gltf("x.glb", ["a.rmat", "", ...])`: a material file per
                // glTF material ("" = none); each part becomes a surface.
                if let Some(list) = desc.items().get(1).filter(|v| matches!(v, Value::List(_))) {
                    let paths: Vec<String> = list.items().iter().map(|v| v.as_str().unwrap_or("").to_string()).collect();
                    for part in &model.parts {
                        let path = part.material.and_then(|i| paths.get(i)).filter(|p| !p.is_empty());
                        let material = match path {
                            Some(rel) => match self.material(rel) {
                                Ok(h) => Some(h),
                                // The editor still opens the scene without it.
                                Err(_) if self.placeholder_missing => None,
                                Err(e) => return Err(e),
                            },
                            None => None,
                        };
                        mesh.surfaces.push(SubMesh { range: IndexRange { first: part.first, count: part.count }, material });
                    }
                }
                if model.skeleton.is_some() && !model.mesh.skin.is_empty() {
                    self.pending_model = Some(Arc::new(model));
                }
                mesh
            }
            other => return Err(format!("unknown mesh resource type '{other}'")),
        };
        if matches!(kind, "Cuboid" | "Grid" | "Wedge") {
            mesh.tile_uvs(tile);
        }
        Ok(mesh)
    }

    /// Remember (or forget) the skeleton of a mesh just built.
    fn take_model(&mut self, h: MeshHandle) {
        self.models.retain(|m| m.0 != h);
        if let Some(m) = self.pending_model.take() {
            self.models.push((h, m));
        }
    }

    /// Skeleton, clips and bind-pose mesh of a skinned glTF mesh.
    pub fn model_of(&self, h: MeshHandle) -> Option<Arc<rail_assets::gltf::Model>> {
        self.models.iter().find(|m| m.0 == h).map(|m| m.1.clone())
    }

    /// The clips of one animation file (`.ranim`, or every clip of a
    /// `.glb`/`.gltf` model).
    fn load_clips(&mut self, rel: &str) -> Result<Vec<Arc<Clip>>, String> {
        Self::rel_ok(rel)?;
        let path = self.base.join(rel).to_string_lossy().into_owned();
        self.note_file(&path);
        let l = rel.to_ascii_lowercase();
        let model = l.ends_with(".glb") || l.ends_with(".gltf");
        if self.placeholder_missing && model && !Path::new(&path).is_file() {
            // A missing model: no clips until the file is back (see
            // `placeholder_missing`). Missing `.ranim` files stay errors.
            if !self.missing.iter().any(|m| m == rel) {
                self.missing.push(rel.to_string());
            }
            return Ok(Vec::new());
        }
        self.missing.retain(|m| m != rel);
        if l.ends_with(".glb") || l.ends_with(".gltf") {
            let model = rail_assets::gltf::load_model(&path)?;
            // The clips know their skeleton, to fit other models (retargeting).
            let sk = model.skeleton.map(Arc::new);
            return Ok(model
                .clips
                .into_iter()
                .map(|mut c| {
                    c.source.clone_from(&sk);
                    Arc::new(c)
                })
                .collect());
        }
        let src = std::fs::read_to_string(&path).map_err(|e| format!("{rel}: {e}"))?;
        let stem = Path::new(rel).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(vec![Arc::new(crate::animation::parse_clip(&src, &stem).map_err(|e| format!("{rel}: {e}"))?)])
    }

    /// The animation library made of these files (loaded once per list).
    pub fn anim_library(&mut self, paths: &[String]) -> Result<AnimLibHandle, String> {
        if paths.is_empty() {
            return Ok(AnimLibHandle::default());
        }
        if let Some(i) = self.anim_libs.iter().position(|l| l.0 == paths) {
            return Ok(AnimLibHandle(i as u32));
        }
        let mut clips = Vec::new();
        for p in paths {
            clips.extend(self.load_clips(p)?);
        }
        self.anim_libs.push((paths.to_vec(), clips));
        Ok(AnimLibHandle(self.anim_libs.len() as u32 - 1))
    }

    pub fn anim_paths(&self, h: AnimLibHandle) -> &[String] {
        self.anim_libs.get(h.0 as usize).map(|l| l.0.as_slice()).unwrap_or(&[])
    }

    /// Clips of a library, in file order.
    pub fn clips(&self, h: AnimLibHandle) -> &[Arc<Clip>] {
        self.anim_libs.get(h.0 as usize).map(|l| l.1.as_slice()).unwrap_or(&[])
    }

    fn read_graph(&mut self, rel: &str) -> Result<(Arc<AnimGraph>, AnimLibHandle), String> {
        Self::rel_ok(rel)?;
        let path = self.base.join(rel).to_string_lossy().into_owned();
        let src = std::fs::read_to_string(&path).map_err(|e| format!("{rel}: {e}"))?;
        self.note_file(&path);
        let g = crate::animation::parse_graph(&src).map_err(|e| format!("{rel}: {e}"))?;
        let lib = self.anim_library(&g.animations).map_err(|e| format!("{rel}: {e}"))?;
        Ok((Arc::new(g), lib))
    }

    /// The animation tree in file `rel` (loaded once), with its animations.
    pub fn anim_graph(&mut self, rel: &str) -> Result<AnimGraphHandle, String> {
        if rel.is_empty() {
            return Ok(AnimGraphHandle::default());
        }
        if let Some(i) = self.graphs.iter().position(|g| g.0 == rel) {
            return Ok(AnimGraphHandle(i as u32));
        }
        let (g, lib) = self.read_graph(rel)?;
        self.graphs.push((rel.to_string(), g, lib));
        Ok(AnimGraphHandle(self.graphs.len() as u32 - 1))
    }

    /// A tree and the library its clips come from.
    pub fn graph(&self, h: AnimGraphHandle) -> Option<(Arc<AnimGraph>, AnimLibHandle)> {
        self.graphs.get(h.0 as usize).map(|g| (g.1.clone(), g.2))
    }

    pub fn graph_path(&self, h: AnimGraphHandle) -> Option<&str> {
        self.graphs.get(h.0 as usize).map(|g| g.0.as_str())
    }

    /// Read a tree file again (it changed on disk).
    pub fn reload_graph(&mut self, rel: &str) -> Result<bool, String> {
        let Some(i) = self.graphs.iter().position(|g| g.0 == rel) else { return Ok(false) };
        let (g, lib) = self.read_graph(rel)?;
        self.graphs[i].1 = g;
        self.graphs[i].2 = lib;
        Ok(true)
    }

    fn read_theme(&mut self, rel: &str) -> Result<crate::theme::Theme, String> {
        Self::rel_ok(rel)?;
        let path = self.base.join(rel).to_string_lossy().into_owned();
        let src = std::fs::read_to_string(&path).map_err(|e| format!("{rel}: {e}"))?;
        self.note_file(&path);
        crate::theme::Theme::parse(&src).map_err(|e| format!("{rel}: {e}"))
    }

    /// The UI theme in file `rel` (loaded once).
    pub fn theme(&mut self, rel: &str) -> Result<u32, String> {
        if let Some(i) = self.themes.iter().position(|t| t.0 == rel) {
            return Ok(i as u32);
        }
        let t = self.read_theme(rel)?;
        self.themes.push((rel.to_string(), Arc::new(t)));
        Ok(self.themes.len() as u32 - 1)
    }

    pub fn theme_data(&self, h: u32) -> Option<&Arc<crate::theme::Theme>> {
        self.themes.get(h as usize).map(|t| &t.1)
    }

    pub fn theme_path(&self, h: u32) -> Option<&str> {
        self.themes.get(h as usize).map(|t| t.0.as_str())
    }

    /// Replace a loaded theme (the editor's theme editor); the file is not touched.
    pub fn set_theme(&mut self, h: u32, t: crate::theme::Theme) {
        if let Some(slot) = self.themes.get_mut(h as usize) {
            slot.1 = Arc::new(t);
        }
    }

    fn read_sprite_frames(&mut self, rel: &str) -> Result<crate::sprite_anim::SpriteFrames, String> {
        Self::rel_ok(rel)?;
        let path = self.base.join(rel).to_string_lossy().into_owned();
        let src = std::fs::read_to_string(&path).map_err(|e| format!("{rel}: {e}"))?;
        self.note_file(&path);
        crate::sprite_anim::SpriteFrames::parse(&src).map_err(|e| format!("{rel}: {e}"))
    }

    /// The animations file `rel` of an AnimatedSprite2D (loaded once).
    pub fn sprite_frames(&mut self, rel: &str) -> Result<crate::sprite_anim::SpriteFramesHandle, String> {
        if let Some(i) = self.sprite_frames.iter().position(|t| t.0 == rel) {
            return Ok(crate::sprite_anim::SpriteFramesHandle(i as u32));
        }
        let f = self.read_sprite_frames(rel)?;
        self.sprite_frames.push((rel.to_string(), Arc::new(f)));
        Ok(crate::sprite_anim::SpriteFramesHandle(self.sprite_frames.len() as u32 - 1))
    }

    pub fn sprite_frames_data(&self, h: crate::sprite_anim::SpriteFramesHandle) -> Option<&Arc<crate::sprite_anim::SpriteFrames>> {
        self.sprite_frames.get(h.0 as usize).map(|t| &t.1)
    }

    pub fn sprite_frames_path(&self, h: crate::sprite_anim::SpriteFramesHandle) -> Option<&str> {
        self.sprite_frames.get(h.0 as usize).map(|t| t.0.as_str())
    }

    /// Every animations file loaded, indexed by handle (for the game).
    pub fn all_sprite_frames(&self) -> Vec<Arc<crate::sprite_anim::SpriteFrames>> {
        self.sprite_frames.iter().map(|t| t.1.clone()).collect()
    }

    /// Write new animations to file `rel` and use them (the editor). A new
    /// file is created.
    pub fn save_sprite_frames(&mut self, rel: &str, frames: crate::sprite_anim::SpriteFrames) -> Result<crate::sprite_anim::SpriteFramesHandle, String> {
        Self::rel_ok(rel)?;
        let path = self.base.join(rel);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{rel}: {e}"))?;
        }
        std::fs::write(&path, frames.to_ron()).map_err(|e| format!("{rel}: {e}"))?;
        self.note_file(&path.to_string_lossy());
        match self.sprite_frames.iter().position(|t| t.0 == rel) {
            Some(i) => {
                self.sprite_frames[i].1 = Arc::new(frames);
                Ok(crate::sprite_anim::SpriteFramesHandle(i as u32))
            }
            None => {
                self.sprite_frames.push((rel.to_string(), Arc::new(frames)));
                Ok(crate::sprite_anim::SpriteFramesHandle(self.sprite_frames.len() as u32 - 1))
            }
        }
    }

    /// The round image soft 2D particles are drawn with (added once).
    pub fn particle_dot_2d(&mut self) -> TextureHandle {
        if let Some(h) = self.dot_2d {
            return h;
        }
        let h = Arc::make_mut(&mut self.textures).add(rail_fx::emitter::smooth_dot_image());
        self.dot_2d = Some(h);
        h
    }

    /// Keep the cells of a TileMap2D; returns their handle.
    pub fn add_tile_cells(&mut self, c: crate::tilemap::TileCells) -> crate::tilemap::TileCellsHandle {
        self.tile_cells.push(Arc::new(c));
        crate::tilemap::TileCellsHandle(self.tile_cells.len() as u32 - 1)
    }

    pub fn tile_cells(&self, h: crate::tilemap::TileCellsHandle) -> Option<&Arc<crate::tilemap::TileCells>> {
        self.tile_cells.get(h.0 as usize)
    }

    /// The cells to change (copied first if someone else holds them).
    pub fn tile_cells_mut(&mut self, h: crate::tilemap::TileCellsHandle) -> Option<&mut crate::tilemap::TileCells> {
        self.tile_cells.get_mut(h.0 as usize).map(Arc::make_mut)
    }

    /// Every TileMap2D's cells, by handle.
    pub fn all_tile_cells(&self) -> &[Arc<crate::tilemap::TileCells>] {
        &self.tile_cells
    }

    /// Put cells back (undo).
    pub fn restore_tile_cells(&mut self, all: &[Arc<crate::tilemap::TileCells>]) {
        let n = all.len().min(self.tile_cells.len());
        self.tile_cells[..n].clone_from_slice(&all[..n]);
    }

    fn reload_sprite_frames(&mut self, rel: &str) -> Result<bool, String> {
        let Some(i) = self.sprite_frames.iter().position(|t| t.0 == rel) else { return Ok(false) };
        let f = self.read_sprite_frames(rel)?;
        self.sprite_frames[i].1 = Arc::new(f);
        Ok(true)
    }

    fn reload_theme(&mut self, rel: &str) -> Result<bool, String> {
        let Some(i) = self.themes.iter().position(|t| t.0 == rel) else { return Ok(false) };
        let t = self.read_theme(rel)?;
        self.themes[i].1 = Arc::new(t);
        Ok(true)
    }

    /// Read the files of every library using `rel` again.
    fn reload_anims(&mut self, rel: &str) -> Result<bool, String> {
        let mut any = false;
        for i in 0..self.anim_libs.len() {
            if self.anim_libs[i].0.iter().any(|p| p == rel) {
                let paths = self.anim_libs[i].0.clone();
                let mut clips = Vec::new();
                for p in &paths {
                    clips.extend(self.load_clips(p)?);
                }
                self.anim_libs[i].1 = clips;
                any = true;
            }
        }
        Ok(any)
    }

    /// Materials loaded so far.
    pub fn materials(&self) -> &MaterialStore {
        &self.materials
    }

    /// Textures loaded so far, to hand to the renderer (`set_textures`).
    /// The loaded images (for drawing without cloning the handle).
    pub fn texture_store(&self) -> &TextureStore {
        &self.textures
    }

    /// Add an image made by the engine (not from a file).
    pub fn add_texture(&mut self, img: rail_render::Image) -> TextureHandle {
        Arc::make_mut(&mut self.textures).add(img)
    }

    /// How a texture is read (smooth or sharp, tiled or clamped).
    pub fn set_texture_sampler(&mut self, h: TextureHandle, s: rail_render::Sampler) {
        Arc::make_mut(&mut self.textures).set_sampler(h, s);
    }

    pub fn textures(&self) -> Arc<TextureStore> {
        self.textures.clone()
    }

    pub fn material_path(&self, h: MaterialHandle) -> Option<&str> {
        self.material_paths.iter().find(|m| m.1 == h).map(|m| m.0.as_str())
    }

    pub fn texture_path(&self, h: TextureHandle) -> Option<&str> {
        self.texture_paths.iter().find(|t| t.1 == h).map(|t| t.0.as_str())
    }

    fn rel_ok(rel: &str) -> Result<(), String> {
        if rel.split(['/', '\\']).any(|p| p == "..") {
            return Err(format!("{rel}: paths may not leave the project folder"));
        }
        Ok(())
    }

    /// The texture at `rel` (PNG, relative to the base folder), loaded once.
    pub fn texture(&mut self, rel: &str) -> Result<TextureHandle, String> {
        if let Some(t) = self.texture_paths.iter().find(|t| t.0 == rel) {
            return Ok(t.1);
        }
        Self::rel_ok(rel)?;
        let path = self.base.join(rel).to_string_lossy().into_owned();
        let (img, settings) = rail_assets::texture_import::load_texture(&path)?;
        self.note_file(&path);
        let side = rail_assets::texture_import::sidecar_path(&path);
        if Path::new(&side).exists() {
            self.note_file(&side);
        }
        let store = Arc::make_mut(&mut self.textures);
        let h = store.add(img);
        store.set_sampler(h, sampler_of(&settings));
        self.texture_paths.push((rel.to_string(), h));
        Ok(h)
    }

    /// The material at `rel` (`.rmat`, relative to the base folder), loaded once.
    pub fn material(&mut self, rel: &str) -> Result<MaterialHandle, String> {
        if let Some(m) = self.material_paths.iter().find(|m| m.0 == rel) {
            return Ok(m.1);
        }
        let m = self.read_material(rel)?;
        let h = self.materials.add(m);
        self.material_paths.push((rel.to_string(), h));
        Ok(h)
    }

    fn read_material(&mut self, rel: &str) -> Result<Material, String> {
        Self::rel_ok(rel)?;
        let path = self.base.join(rel).to_string_lossy().into_owned();
        let src = std::fs::read_to_string(&path).map_err(|e| format!("{rel}: {e}"))?;
        self.note_file(&path);
        let (mut m, t) = parse_material(&src).map_err(|e| format!("{rel}: {e}"))?;
        let mut load = |p: &str| -> Result<Option<TextureHandle>, String> { if p.is_empty() { Ok(None) } else { self.texture(p).map(Some).map_err(|e| format!("{rel}: {e}")) } };
        m.albedo_texture = load(&t.albedo)?;
        m.normal_texture = load(&t.normal)?;
        m.metal_rough_texture = load(&t.metal_rough)?;
        m.occlusion_texture = load(&t.occlusion)?;
        m.emission_texture = load(&t.emission)?;
        Ok(m)
    }

    /// Replace a loaded material (the editor's Material editor); the file is
    /// not touched.
    pub fn set_material(&mut self, h: MaterialHandle, m: Material) {
        if let Some(slot) = self.materials.get_mut(h) {
            *slot = m;
        }
    }

    /// Load a texture again (its image or import settings changed).
    pub fn reload_texture(&mut self, rel: &str, path: &str) -> Result<bool, String> {
        let Some(h) = self.texture_paths.iter().find(|t| t.0 == rel).map(|t| t.1) else { return Ok(false) };
        let (img, settings): (Image, _) = rail_assets::texture_import::load_texture(path)?;
        let store = Arc::make_mut(&mut self.textures);
        if let Some(slot) = store.get_mut(h) {
            *slot = img;
        }
        store.set_sampler(h, sampler_of(&settings));
        Ok(true)
    }

    /// Read a material file again (it changed on disk).
    pub fn reload_material(&mut self, rel: &str) -> Result<bool, String> {
        let Some(h) = self.material_paths.iter().find(|m| m.0 == rel).map(|m| m.1) else { return Ok(false) };
        let m = self.read_material(rel)?;
        self.set_material(h, m);
        Ok(true)
    }

    fn note_file(&mut self, p: &str) {
        if !self.files.iter().any(|f| f == p) {
            self.files.push(p.to_string());
        }
    }

    fn read_sound(&mut self, rel: &str) -> Result<Arc<[u8]>, String> {
        Self::rel_ok(rel)?;
        let path = self.base.join(rel).to_string_lossy().into_owned();
        let b = std::fs::read(&path).map_err(|e| format!("{rel}: {e}"))?;
        if !(b.starts_with(b"RIFF") || b.starts_with(b"OggS")) {
            return Err(format!("{rel}: not a WAV or Ogg Vorbis file"));
        }
        self.note_file(&path);
        Ok(Arc::from(b))
    }

    /// The sound file `rel` (read once). Its bytes; the runtime decodes them.
    pub fn audio(&mut self, rel: &str) -> Result<u32, String> {
        if let Some(i) = self.sounds.iter().position(|t| t.0 == rel) {
            return Ok(i as u32);
        }
        let b = self.read_sound(rel)?;
        let imp = self.read_sound_import(rel);
        self.sounds.push((rel.to_string(), b, 0, imp));
        Ok(self.sounds.len() as u32 - 1)
    }

    /// A sound's bytes and change counter.
    pub fn audio_data(&self, h: u32) -> Option<(&Arc<[u8]>, u32)> {
        self.sounds.get(h as usize).map(|t| (&t.1, t.2))
    }

    /// A sound's import settings (its `.import` file; the defaults without).
    pub fn audio_import(&self, h: u32) -> rail_audio::SoundImport {
        self.sounds.get(h as usize).map(|t| t.3).unwrap_or_default()
    }

    fn read_sound_import(&mut self, rel: &str) -> rail_audio::SoundImport {
        let p = self.base.join(sound_import_path(rel)).to_string_lossy().into_owned();
        self.note_file(&p);
        read_sound_import(Path::new(&p)).unwrap_or_default()
    }

    pub fn audio_path(&self, h: u32) -> Option<&str> {
        self.sounds.get(h as usize).map(|t| t.0.as_str())
    }

    fn reload_sound(&mut self, rel: &str) -> Result<bool, String> {
        // The sound, or its `.import` settings.
        let rel = rel.strip_suffix(".import").filter(|r| self.sounds.iter().any(|t| t.0 == *r)).unwrap_or(rel);
        let Some(i) = self.sounds.iter().position(|t| t.0 == rel) else { return Ok(false) };
        let b = self.read_sound(rel)?;
        let imp = self.read_sound_import(rel);
        self.sounds[i].1 = b;
        self.sounds[i].3 = imp;
        self.sounds[i].2 += 1;
        Ok(true)
    }

    /// Rebuild every described mesh whose source file is `path` (hot reload).
    pub fn reload_file(&mut self, store: &mut MeshStore, path: &str) -> Result<usize, String> {
        let mut n = 0;
        // Textures and materials that come from this file.
        let rel = Path::new(path).strip_prefix(&self.base).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_else(|_| path.to_string());
        // An image, or its `.import` settings.
        let (img_rel, img_path) = match (rel.strip_suffix(".import"), path.strip_suffix(".import")) {
            (Some(r), Some(p)) => (r.to_string(), p.to_string()),
            _ => (rel.clone(), path.to_string()),
        };
        if self.reload_texture(&img_rel, &img_path)? {
            n += 1;
        }
        if self.reload_material(&rel)? {
            n += 1;
        }
        if self.reload_anims(&rel)? {
            n += 1;
        }
        if self.reload_graph(&rel)? {
            n += 1;
        }
        if self.reload_theme(&rel)? {
            n += 1;
        }
        if self.reload_sprite_frames(&rel)? {
            n += 1;
        }
        if self.reload_sound(&rel)? {
            n += 1;
        }
        for i in 0..self.meshes.len() {
            let Some(desc) = self.meshes[i].2.clone() else { continue };
            let p = desc.items().first().and_then(|v| v.as_str()).map(|p| self.base.join(p).to_string_lossy().into_owned());
            // A model's `.bonemap` or `.import` changed: build it again too.
            let map = p.as_ref().filter(|_| desc.name() == Some("Gltf")).map(|p| Path::new(p).with_extension("bonemap").to_string_lossy().into_owned());
            let import = p.as_ref().filter(|_| matches!(desc.name(), Some("Gltf" | "Obj"))).map(|p| rail_assets::model_import::sidecar_path(p));
            if p.as_deref() == Some(path) || map.as_deref() == Some(path) || import.as_deref() == Some(path) {
                let m = self.build(&desc)?;
                let h = self.meshes[i].1;
                self.take_model(h);
                if let Some(slot) = store.get_mut(h) {
                    *slot = m;
                    n += 1;
                }
            }
        }
        Ok(n)
    }
}

impl SceneResources for Binder<'_> {
    fn mesh(&mut self, name: &str, desc: Option<&Value>) -> Result<MeshHandle, String> {
        if let Some(i) = self.lib.meshes.iter().position(|m| m.0 == name) {
            // Known name: rebuild in place if the description changed.
            if let Some(d) = desc {
                if self.lib.meshes[i].2.as_ref() != Some(d) {
                    let m = self.lib.build(d).map_err(|e| format!("resource '{name}': {e}"))?;
                    let h = self.lib.meshes[i].1;
                    self.lib.take_model(h);
                    if let Some(slot) = self.store.get_mut(h) {
                        *slot = m;
                    }
                    self.lib.meshes[i].2 = Some(d.clone());
                }
            }
            return Ok(self.lib.meshes[i].1);
        }
        let d = desc.ok_or_else(|| format!("mesh '{name}' is not in resources and not registered"))?;
        let m = self.lib.build(d).map_err(|e| format!("resource '{name}': {e}"))?;
        let h = self.store.add(m);
        self.lib.take_model(h);
        self.lib.meshes.push((name.to_string(), h, Some(d.clone())));
        Ok(h)
    }

    fn mesh_name(&self, h: MeshHandle) -> Option<String> {
        self.lib.meshes.iter().find(|m| m.1 == h).map(|m| m.0.clone())
    }

    fn mesh_desc(&self, h: MeshHandle) -> Option<Value> {
        self.lib.meshes.iter().find(|m| m.1 == h).and_then(|m| m.2.clone())
    }

    fn custom_id(&mut self, name: &str) -> u32 {
        if let Some(i) = self.lib.customs.iter().position(|c| c == name) {
            return i as u32;
        }
        self.lib.customs.push(name.to_string());
        self.lib.customs.len() as u32 - 1
    }

    fn custom_name(&self, id: u32) -> Option<String> {
        self.lib.customs.get(id as usize).cloned()
    }

    fn material(&mut self, path: &str) -> Result<MaterialHandle, String> {
        self.lib.material(path)
    }

    fn material_path(&self, h: MaterialHandle) -> Option<String> {
        self.lib.material_path(h).map(str::to_string)
    }

    fn anim_library(&mut self, paths: &[String]) -> Result<AnimLibHandle, String> {
        self.lib.anim_library(paths)
    }

    fn scene_file(&mut self, path: &str) -> Result<String, String> {
        let full = self.lib.base.join(path);
        std::fs::read_to_string(&full).map_err(|e| format!("{path}: {e}"))
    }

    fn instance_placeholder(&mut self, path: &str, error: &str) -> bool {
        if self.lib.placeholder_missing && !self.lib.missing_scenes.iter().any(|(p, _)| p == path) {
            self.lib.missing_scenes.push((path.to_string(), error.to_string()));
        }
        self.lib.placeholder_missing
    }

    fn anim_paths(&self, h: AnimLibHandle) -> Vec<String> {
        self.lib.anim_paths(h).to_vec()
    }

    fn anim_graph(&mut self, path: &str) -> Result<AnimGraphHandle, String> {
        self.lib.anim_graph(path)
    }

    fn texture(&mut self, path: &str) -> Result<u32, String> {
        self.lib.texture(path).map(|h| h.0)
    }

    fn sprite_frames(&mut self, path: &str) -> Result<u32, String> {
        self.lib.sprite_frames(path).map(|h| h.0)
    }

    fn tile_cells_add(&mut self, cells: crate::tilemap::TileCells) -> Result<u32, String> {
        Ok(self.lib.add_tile_cells(cells).0)
    }

    fn tile_cells(&self, h: u32) -> Option<crate::tilemap::TileCells> {
        self.lib.tile_cells(crate::tilemap::TileCellsHandle(h)).map(|c| (**c).clone())
    }

    fn sprite_frames_path(&self, h: u32) -> Option<String> {
        self.lib.sprite_frames_path(crate::sprite_anim::SpriteFramesHandle(h)).map(str::to_string)
    }

    fn texture_path(&self, h: u32) -> Option<String> {
        self.lib.texture_path(TextureHandle(h)).map(str::to_string)
    }

    fn theme(&mut self, path: &str) -> Result<u32, String> {
        self.lib.theme(path)
    }
    fn audio(&mut self, path: &str) -> Result<u32, String> {
        self.lib.audio(path)
    }
    fn audio_path(&self, h: u32) -> Option<String> {
        self.lib.audio_path(h).map(str::to_string)
    }

    fn theme_path(&self, h: u32) -> Option<String> {
        self.lib.theme_path(h).map(str::to_string)
    }

    fn anim_graph_path(&self, h: AnimGraphHandle) -> Option<String> {
        self.lib.graph_path(h).map(str::to_string)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sound_import_settings_are_read_written_and_reloaded() {
        let dir = std::env::temp_dir().join(format!("rail-sound-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A tiny WAV: 8 frames of 16-bit mono.
        let mut wav = Vec::new();
        let data: Vec<u8> = (0..8i16).flat_map(|i| (i * 1000).to_le_bytes()).collect();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&[1, 0, 1, 0]);
        wav.extend_from_slice(&8000u32.to_le_bytes());
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&[2, 0, 16, 0]);
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
        wav.extend_from_slice(&data);
        std::fs::write(dir.join("a.wav"), &wav).unwrap();
        let mut lib = MeshLibrary::new(&dir);
        let mut store = MeshStore::new();
        let h = lib.audio("a.wav").unwrap();
        assert!(lib.audio_import(h).is_default());
        let s = rail_audio::SoundImport { gain_db: -3.0, mono: true, ..Default::default() };
        let p = dir.join(sound_import_path("a.wav"));
        write_sound_import(&p, &s).unwrap();
        assert_eq!(read_sound_import(&p), Some(s));
        let v0 = lib.audio_data(h).unwrap().1;
        assert!(lib.reload_file(&mut store, &p.to_string_lossy()).unwrap() >= 1);
        assert_eq!(lib.audio_import(h), s);
        assert!(lib.audio_data(h).unwrap().1 > v0, "sources decode it again");
        write_sound_import(&p, &Default::default()).unwrap();
        assert!(!p.exists(), "the defaults: no file");
        assert!(parse_sound_import("Other()").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;
    use crate::serialize::SceneDoc;
    use crate::tree::{NodeKind, SceneTree};

    #[test]
    fn materials_and_textures_load_once_and_reload() {
        let dir = std::env::temp_dir().join(format!("rail-lib-mat-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("textures")).unwrap();
        rail_assets::png::write(&dir.join("textures/a.png").to_string_lossy(), &[0xff00_00ff; 4], 2, 2).unwrap();
        let mut m = Material { albedo: Vec3::new(1.0, 0.5, 0.25), roughness: 0.3, double_sided: true, wind: 0.25, ..Material::default() };
        std::fs::write(dir.join("wood.rmat"), material_to_ron(&m, &MaterialTextures { albedo: "textures/a.png".into(), ..Default::default() })).unwrap();
        let src = r#"Scene(name: "t", resources: {"box": Cuboid()}, nodes: [(name: "r"),
            (name: "a", kind: MeshInstance(mesh: "box", material: "wood.rmat")), (name: "b", kind: MeshInstance(mesh: "box", material: "wood.rmat"))])"#;
        let mut lib = MeshLibrary::new(&dir);
        let mut store = MeshStore::new();
        let doc = SceneDoc::parse(src, &mut lib.bind(&mut store)).unwrap();
        assert_eq!(lib.materials().len(), 1, "one material for both nodes");
        let NodeKind::MeshInstance { material: Some(mh), .. } = doc.prefab.nodes[1].kind else { panic!("{:?}", doc.prefab.nodes[1].kind) };
        let mat = *lib.materials().get(mh).unwrap();
        assert_eq!(mat.albedo, Vec3::new(1.0, 0.5, 0.25));
        assert!((mat.roughness - 0.3).abs() < 1e-6);
        assert!(mat.double_sided && mat.wind == 0.25 && mat.surface().double_sided && mat.surface().wind == 0.25);
        let tex = mat.albedo_texture.unwrap();
        assert_eq!(lib.textures().get(tex).unwrap().w, 2);
        assert_eq!(lib.texture_path(tex), Some("textures/a.png"));
        // Saving writes the path back.
        let mut tree = SceneTree::new(8);
        let root = tree.root();
        let ids = doc.instantiate(&mut tree, root).unwrap();
        let text = SceneDoc::capture(&mut tree, ids[0], "t").to_ron(&lib.bind(&mut store));
        assert!(text.contains("material: \"wood.rmat\""), "{text}");
        // The file changes: the same handle gets the new values.
        m.opacity = 0.5;
        std::fs::write(dir.join("wood.rmat"), material_to_ron(&m, &MaterialTextures { albedo: "textures/a.png".into(), ..Default::default() })).unwrap();
        lib.reload_file(&mut store, &dir.join("wood.rmat").to_string_lossy()).unwrap();
        assert_eq!(lib.materials().get(mh).unwrap().opacity, 0.5);
        // Import settings: sampler and size, reloaded when the .import file changes.
        assert!(lib.textures().sampler(tex).linear, "default filter is Linear");
        rail_assets::texture_import::TextureImport { filter: rail_assets::texture_import::Filter::Nearest, repeat: false, max_size: 1 }
            .write(&dir.join("textures/a.png").to_string_lossy())
            .unwrap();
        lib.reload_file(&mut store, &dir.join("textures/a.png.import").to_string_lossy()).unwrap();
        assert_eq!(lib.textures().sampler(tex), Sampler { linear: false, repeat: false });
        assert_eq!(lib.textures().get(tex).unwrap().w, 1);
        assert!(lib.material("../outside.rmat").is_err());
        assert!(lib.material("missing.rmat").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resources_load_once_and_hot_swap() {
        let dir = std::env::temp_dir().join(format!("rail-lib-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tri.obj"), "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        let src = |size: f32| {
            format!(
                r#"Scene(name: "t", resources: {{"box": Cuboid(half: ({size}, 1, 1), color: (1, 0, 0)), "tri": Obj("tri.obj")}},
                nodes: [(name: "r"), (name: "a", kind: MeshInstance(mesh: "box")), (name: "b", kind: MeshInstance(mesh: "box")),
                        (name: "c", kind: MeshInstance(mesh: "tri"))])"#
            )
        };
        let mut lib = MeshLibrary::new(&dir);
        let mut store = MeshStore::new();
        let doc = SceneDoc::parse(&src(1.0), &mut lib.bind(&mut store)).unwrap();
        assert_eq!(store.len(), 2, "box shared by two nodes");
        let NodeKind::MeshInstance { mesh: boxh, .. } = doc.prefab.nodes[1].kind else { panic!() };
        let v0 = store.version(boxh);
        // Same text again: nothing rebuilt.
        SceneDoc::parse(&src(1.0), &mut lib.bind(&mut store)).unwrap();
        assert_eq!(store.version(boxh), v0);
        // Changed description: rebuilt in place under the same handle.
        SceneDoc::parse(&src(3.0), &mut lib.bind(&mut store)).unwrap();
        assert_ne!(store.version(boxh), v0);
        assert!(store.get(boxh).unwrap().bounds_radius > 3.0);
        assert_eq!(store.len(), 2);
        // Saved file keeps the resource table.
        let mut tree = SceneTree::new(16);
        let root = tree.root();
        let ids = doc.instantiate(&mut tree, root).unwrap();
        let text = SceneDoc::capture(&mut tree, ids[0], "t").to_ron(&lib.bind(&mut store));
        assert!(text.contains("Cuboid(") && text.contains("Obj(\"tri.obj\")"), "{text}");
        // Source file edit → reload_file swaps the mesh.
        let tri = lib.find("tri").unwrap();
        std::fs::write(dir.join("tri.obj"), "v 0 0 0\nv 9 0 0\nv 0 9 0\nf 1 2 3\n").unwrap();
        let path = lib.files()[0].clone();
        assert_eq!(lib.reload_file(&mut store, &path).unwrap(), 1);
        assert!(store.get(tri).unwrap().bounds_radius > 4.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two triangles, glTF materials "Red" (0) and "Blue" (1).
    const TWO_MATERIALS_GLTF: &str = r#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0},{"attributes":{"POSITION":1},"material":1}]}],"materials":[{"name":"Red"},{"name":"Blue"}],"buffers":[{"uri":"data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAAAAAAAAAAAAAAAIA/AACAPwAAAAAAAIA/AAAAAAAAgD8AAIA/","byteLength":72}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":36}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"},{"bufferView":1,"componentType":5126,"count":3,"type":"VEC3"}]}"#;

    #[test]
    fn model_files_get_a_material_per_surface() {
        let dir = std::env::temp_dir().join(format!("rail-lib-surf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("m")).unwrap();
        std::fs::write(dir.join("m/two.gltf"), TWO_MATERIALS_GLTF).unwrap();
        let red = Material { albedo: Vec3::new(1.0, 0.0, 0.0), ..Material::default() };
        std::fs::write(dir.join("m/red.rmat"), material_to_ron(&red, &MaterialTextures::default())).unwrap();
        let src = r#"Scene(name: "t", resources: {"plain": Gltf("m/two.gltf"), "dressed": Gltf("m/two.gltf", ["m/red.rmat", ""])}, nodes: [(name: "r"),
            (name: "a", kind: MeshInstance(mesh: "plain")), (name: "b", kind: MeshInstance(mesh: "dressed"))])"#;
        let mut lib = MeshLibrary::new(&dir);
        let mut store = MeshStore::new();
        let doc = SceneDoc::parse(src, &mut lib.bind(&mut store)).unwrap();
        let mesh_of = |i: usize| match doc.prefab.nodes[i].kind {
            NodeKind::MeshInstance { mesh, .. } => mesh,
            _ => panic!(),
        };
        // Without a material list: one surface, the node's material (as before).
        assert!(store.get(mesh_of(1)).unwrap().surfaces.is_empty());
        // With one: a surface per glTF material; "" = none.
        let s = &store.get(mesh_of(2)).unwrap().surfaces;
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].range.first, s[0].range.count, s[1].range.first, s[1].range.count), (0, 3, 3, 3));
        assert_eq!(lib.materials().get(s[0].material.unwrap()).unwrap().albedo, Vec3::new(1.0, 0.0, 0.0));
        assert_eq!(s[1].material, None);
        // Draws: one per surface; a material on the node covers the whole mesh.
        let mut tree = SceneTree::new(8);
        let root = tree.root();
        doc.instantiate(&mut tree, root).unwrap();
        tree.update_transforms();
        let mut list = rail_render::DrawList::with_capacity(16);
        assert_eq!(crate::render::collect_draws_meshes(&tree, &store, Some(lib.materials()), &mut list), 2);
        assert_eq!(list.cmds().len(), 3);
        let tints: Vec<Vec3> = list.cmds().iter().filter_map(|c| match *c {
            rail_render::DrawCmd::Mesh { tint, .. } => Some(tint),
            _ => None,
        }).collect();
        assert_eq!(tints.iter().filter(|t| t.x > 0.0 && t.y == 0.0 && t.z == 0.0).count(), 1, "one red surface: {tints:?}");
        // A missing material file: an error for the game, nothing for the editor.
        let bad = r#"Scene(name: "t", resources: {"x": Gltf("m/two.gltf", ["m/gone.rmat"])}, nodes: [(name: "r"), (name: "a", kind: MeshInstance(mesh: "x"))])"#;
        assert!(SceneDoc::parse(bad, &mut MeshLibrary::new(&dir).bind(&mut MeshStore::new())).is_err());
        let mut ed = MeshLibrary::new(&dir);
        ed.placeholder_missing = true;
        let mut st = MeshStore::new();
        let d = SceneDoc::parse(bad, &mut ed.bind(&mut st)).unwrap();
        let NodeKind::MeshInstance { mesh, .. } = d.prefab.nodes[1].kind else { panic!() };
        assert_eq!(st.get(mesh).unwrap().surfaces[0].material, None);
        // Saved as written.
        let text = doc.to_ron(&lib.bind(&mut store));
        assert!(text.contains(r#"Gltf("m/two.gltf", ["m/red.rmat", ""])"#), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
