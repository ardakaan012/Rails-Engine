//! A model's materials, made into project files when the model is added to
//! a scene: its images become PNG files and its materials `.rmat` files in
//! a folder next to the model (`models/hero.glb` → `models/hero/`). The
//! mesh resource then names them
//! (`Gltf("models/hero.glb", ["models/hero/Skin.rmat", ...])`), one per
//! material, so each part of the model is drawn with its own. glTF gives
//! every PBR texture (color, normal, metallic-roughness, occlusion,
//! emission); an OBJ's MTL file the color, normal and emission maps and
//! its values (`Obj("models/hut.obj", [...])`).
//!
//! Files that are already there are kept (a material edited in the
//! Material editor is not overwritten when the model is added again).

use rail_assets::gltf::{AlphaMode, Model};
use rail_math::{Vec2, Vec3};
use rail_render::Material;
use rail_scene::MaterialTextures;
use std::path::Path;

/// Decodes an image that is not a PNG (JPEG, ...) to ARGB pixels (alpha in
/// the top byte), width and height. The editor passes one that uses the
/// `image` crate; the engine itself only reads PNG.
pub type Decoder<'a> = &'a mut dyn FnMut(&[u8]) -> Option<(Vec<u32>, usize, usize)>;

/// What an import made.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelImport {
    /// Folder of the files (`models/hero`).
    pub folder: String,
    /// Per glTF material: its `.rmat` file ("" if it could not be made).
    pub materials: Vec<String>,
    /// Files written now (existing ones are not counted).
    pub written: Vec<String>,
    /// Problems that did not stop the import (an image that can't be read).
    pub warnings: Vec<String>,
}

/// `models/hero.glb` → `models/hero`.
pub fn import_folder(rel: &str) -> String {
    let rel = rel.replace('\\', "/");
    match rel.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ => format!("{rel}_files"),
    }
}

/// A file name from a material or image name: letters, digits, `-` and `_`.
fn file_name(s: &str, fallback: &str) -> String {
    let s: String = s.trim().chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let s = s.trim_matches('_');
    if s.is_empty() {
        fallback.to_string()
    } else {
        s.chars().take(64).collect()
    }
}

/// `names` made unique: `Skin`, `Skin_2`, ...
fn unique(names: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(names.len());
    for n in names {
        let mut name = n.clone();
        let mut k = 2;
        while out.iter().any(|o| o.eq_ignore_ascii_case(&name)) {
            name = format!("{n}_{k}");
            k += 1;
        }
        out.push(name);
    }
    out
}

/// The `.rmat` file of each glTF material of the model at `rel`.
pub fn material_paths(rel: &str, model: &Model) -> Vec<String> {
    material_paths_named(rel, &model.materials.iter().map(|m| m.name.clone()).collect::<Vec<_>>())
}

/// The `.rmat` file of each material, by the materials' names.
pub fn material_paths_named(rel: &str, names: &[String]) -> Vec<String> {
    let folder = import_folder(rel);
    let names = unique(names.iter().enumerate().map(|(i, m)| file_name(m, &format!("material_{i}"))).collect());
    names.into_iter().map(|n| format!("{folder}/{n}.rmat")).collect()
}

/// The material list for the model's mesh resource: the files of
/// `material_paths` that exist, "" for the others; None when none exist
/// (the model is then drawn with its vertex colors, as before).
pub fn existing_materials(base: &Path, rel: &str, model: &Model) -> Option<Vec<String>> {
    existing_of(base, material_paths(rel, model))
}

fn existing_of(base: &Path, paths: Vec<String>) -> Option<Vec<String>> {
    let list: Vec<String> = paths.into_iter().map(|p| if base.join(&p).is_file() { p } else { String::new() }).collect();
    list.iter().any(|p| !p.is_empty()).then_some(list)
}

/// The names of the materials of the model file at `rel` (glTF materials,
/// or an OBJ's MTL materials); None if it can't be read.
pub fn material_names(base: &Path, rel: &str) -> Option<Vec<String>> {
    let lower = rel.to_ascii_lowercase();
    if lower.ends_with(".obj") {
        let m = rail_assets::obj::load_model(&base.join(rel).to_string_lossy()).ok()?;
        return Some(m.materials.into_iter().map(|m| m.name).collect());
    }
    Some(read_model(base, rel)?.materials.into_iter().map(|m| m.name).collect())
}

/// `existing_materials` for any model file (glTF or OBJ).
pub fn existing_materials_any(base: &Path, rel: &str) -> Option<Vec<String>> {
    let names = material_names(base, rel)?;
    existing_of(base, material_paths_named(rel, &names))
}

fn load(base: &Path, rel: &str) -> Result<(Vec<u8>, std::path::PathBuf), String> {
    let path = base.join(rel);
    let data = std::fs::read(&path).map_err(|e| format!("{rel}: {e}"))?;
    let dir = path.parent().unwrap_or(base).to_path_buf();
    Ok((data, dir))
}

fn external(dir: &Path) -> impl FnMut(&str) -> Option<Vec<u8>> + '_ {
    move |uri: &str| {
        if uri.contains("..") || uri.contains(':') {
            return None;
        }
        std::fs::read(dir.join(uri)).ok()
    }
}

/// Make the PNG and `.rmat` files of the glTF model at `rel` (project
/// relative) inside `base`. Files that exist are kept. A model without
/// materials makes nothing (`materials` is empty).
pub fn import(base: &Path, rel: &str, decode: Decoder) -> Result<ModelImport, String> {
    import_with(base, rel, decode, false)
}

/// `import`; with `overwrite`, files that exist are made again from the
/// model (Re-import: edits to them are lost).
pub fn import_with(base: &Path, rel: &str, decode: Decoder, overwrite: bool) -> Result<ModelImport, String> {
    let rel = rel.replace('\\', "/");
    let lower = rel.to_ascii_lowercase();
    let folder = import_folder(&rel);
    let mut out = ModelImport { folder: folder.clone(), ..Default::default() };
    if lower.ends_with(".obj") {
        return import_obj(base, &rel, decode, overwrite, out);
    }
    if !(lower.ends_with(".glb") || lower.ends_with(".gltf")) {
        return Ok(out);
    }
    let (data, dir) = load(base, &rel)?;
    let model = rail_assets::gltf::import_model(&data, &mut external(&dir)).map_err(|e| format!("{rel}: {e}"))?;
    if model.materials.is_empty() {
        return Ok(out);
    }
    std::fs::create_dir_all(base.join(&folder)).map_err(|e| format!("{folder}: {e}"))?;

    // Images used by a material: one PNG each.
    let used: Vec<usize> = model.materials.iter().flat_map(|m| [m.base_texture, m.normal_texture, m.metal_rough_texture, m.occlusion_texture, m.emissive_texture]).flatten().collect();
    let mut image_paths: Vec<Option<String>> = Vec::new();
    if !used.is_empty() {
        let images = rail_assets::gltf::read_images(&data, &mut external(&dir)).map_err(|e| format!("{rel}: {e}"))?;
        let names = unique(images.iter().enumerate().map(|(i, im)| file_name(&im.name, &format!("image_{i}"))).collect());
        for (i, (im, name)) in images.iter().zip(names).enumerate() {
            if !used.contains(&i) {
                image_paths.push(None);
                continue;
            }
            let png = format!("{folder}/{name}.png");
            let path = base.join(&png);
            if path.is_file() && !overwrite {
                image_paths.push(Some(png));
                continue;
            }
            let ok = if im.bytes.starts_with(b"\x89PNG") {
                std::fs::write(&path, &im.bytes).map_err(|e| format!("{png}: {e}"))?;
                true
            } else if let Some((px, w, h)) = decode(&im.bytes).filter(|(px, w, h)| *w > 0 && *h > 0 && px.len() == w * h) {
                rail_assets::png::write(&path.to_string_lossy(), &px, w, h).map_err(|e| format!("{png}: {e}"))?;
                true
            } else {
                out.warnings.push(format!("image {} ({}) of {rel} could not be read; its material has no texture", if im.name.is_empty() { i.to_string() } else { im.name.clone() }, im.mime));
                false
            };
            if ok {
                out.written.push(png.clone());
            }
            image_paths.push(ok.then_some(png));
        }
    }
    let tex = |i: Option<usize>| i.and_then(|i| image_paths.get(i).cloned().flatten()).unwrap_or_default();

    // Materials. The base color is already in the vertex colors, so the
    // material's own color stays white (it would count twice).
    for (m, path) in model.materials.iter().zip(material_paths(&rel, &model)) {
        if base.join(&path).is_file() && !overwrite {
            out.materials.push(path);
            continue;
        }
        let opacity = match m.alpha {
            AlphaMode::Blend => m.base_color[3].clamp(0.0, 1.0),
            _ => 1.0,
        };
        // An emission texture with no emission factor glows at its own color.
        let emission = if m.emissive_texture.is_some() && m.emissive == Vec3::ZERO { Vec3::ONE } else { m.emissive };
        let mat = Material {
            albedo: Vec3::ONE,
            emission,
            opacity,
            roughness: m.roughness.clamp(0.0, 1.0),
            metallic: m.metallic.clamp(0.0, 1.0),
            uv_scale: Vec2::new(1.0, 1.0),
            normal_scale: m.normal_scale.clamp(0.0, 4.0),
            occlusion_strength: m.occlusion_strength.clamp(0.0, 1.0),
            // glTF's doubleSided, and cut-out leaves (alpha MASK) are seen
            // from both sides.
            double_sided: m.double_sided || matches!(m.alpha, AlphaMode::Mask(_)),
            ..Material::default()
        };
        let textures = MaterialTextures { albedo: tex(m.base_texture), normal: tex(m.normal_texture), metal_rough: tex(m.metal_rough_texture), occlusion: tex(m.occlusion_texture), emission: tex(m.emissive_texture) };
        let text = rail_scene::material_to_ron(&mat, &textures);
        std::fs::write(base.join(&path), text).map_err(|e| format!("{path}: {e}"))?;
        out.written.push(path.clone());
        out.materials.push(path);
    }
    Ok(out)
}

/// `import_with` for an OBJ file: its MTL materials. Texture files that are
/// PNG files inside the project are used where they are; others are
/// decoded and written as PNG into the import folder.
fn import_obj(base: &Path, rel: &str, decode: Decoder, overwrite: bool, mut out: ModelImport) -> Result<ModelImport, String> {
    let model = rail_assets::obj::load_model(&base.join(rel).to_string_lossy()).map_err(|e| format!("{rel}: {e}"))?;
    if model.materials.is_empty() {
        return Ok(out);
    }
    let folder = out.folder.clone();
    std::fs::create_dir_all(base.join(&folder)).map_err(|e| format!("{folder}: {e}"))?;
    let dir = rel.rsplit_once('/').map_or("", |d| d.0);
    let names: Vec<String> = model.materials.iter().map(|m| m.name.clone()).collect();
    let mut tex = |file: &str, out: &mut ModelImport| -> String {
        if file.is_empty() {
            return String::new();
        }
        let file = file.trim_start_matches("./");
        let project_rel = if dir.is_empty() { file.to_string() } else { format!("{dir}/{file}") };
        if project_rel.split('/').any(|p| p == "..") {
            out.warnings.push(format!("{file}: outside the project folder; its material has no texture"));
            return String::new();
        }
        let path = base.join(&project_rel);
        let Ok(bytes) = std::fs::read(&path) else {
            out.warnings.push(format!("{project_rel}: texture not found"));
            return String::new();
        };
        if bytes.starts_with(b"\x89PNG") {
            return project_rel;
        }
        let stem = file_name(file.rsplit('/').next().unwrap_or(file).rsplit_once('.').map_or(file, |s| s.0), "texture");
        let png = format!("{folder}/{stem}.png");
        if base.join(&png).is_file() && !overwrite {
            return png;
        }
        match decode(&bytes).filter(|(px, w, h)| *w > 0 && *h > 0 && px.len() == w * h) {
            Some((px, w, h)) => match rail_assets::png::write(&base.join(&png).to_string_lossy(), &px, w, h) {
                Ok(()) => {
                    out.written.push(png.clone());
                    png
                }
                Err(e) => {
                    out.warnings.push(format!("{png}: {e}"));
                    String::new()
                }
            },
            None => {
                out.warnings.push(format!("{project_rel}: could not be read; its material has no texture"));
                String::new()
            }
        }
    };
    for (m, path) in model.materials.iter().zip(material_paths_named(rel, &names)) {
        if base.join(&path).is_file() && !overwrite {
            out.materials.push(path);
            continue;
        }
        let textures = MaterialTextures { albedo: tex(&m.diffuse_map, &mut out), normal: tex(&m.normal_map, &mut out), emission: tex(&m.emission_map, &mut out), ..Default::default() };
        let emission = if !textures.emission.is_empty() && m.emission == Vec3::ZERO { Vec3::ONE } else { m.emission };
        // The color is in the vertex colors (Kd), as with glTF.
        let mat = Material { albedo: Vec3::ONE, emission, opacity: m.opacity, roughness: m.roughness, metallic: m.metallic, ..Material::default() };
        std::fs::write(base.join(&path), rail_scene::material_to_ron(&mat, &textures)).map_err(|e| format!("{path}: {e}"))?;
        out.written.push(path.clone());
        out.materials.push(path);
    }
    Ok(out)
}

/// The glTF model at `rel`, for `existing_materials` (None if it isn't a
/// readable glTF file).
pub fn read_model(base: &Path, rel: &str) -> Option<Model> {
    let lower = rel.to_ascii_lowercase();
    if !(lower.ends_with(".glb") || lower.ends_with(".gltf")) {
        return None;
    }
    let (data, dir) = load(base, rel).ok()?;
    let model = rail_assets::gltf::import_model(&data, &mut external(&dir)).ok();
    model
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two triangles: "Skin" (PNG color texture, JPEG normal map, glow) and
    /// "Glass Pane" (see-through, a texture that can't be read).
    const MODEL: &str = r#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0},{"attributes":{"POSITION":1},"material":1}]}],"materials":[{"name":"Skin","pbrMetallicRoughness":{"baseColorTexture":{"index":0},"metallicFactor":0,"roughnessFactor":0.6},"normalTexture":{"index":1},"emissiveFactor":[0.2,0.1,0]},{"name":"Glass Pane","pbrMetallicRoughness":{"baseColorFactor":[0.5,0.7,1,0.4],"baseColorTexture":{"index":2}},"alphaMode":"BLEND"}],"buffers":[{"uri":"data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAAAAAAAAAAAAAAAIA/AACAPwAAAAAAAIA/AAAAAAAAgD8AAIA/","byteLength":72}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":36}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"},{"bufferView":1,"componentType":5126,"count":3,"type":"VEC3"}],"textures":[{"source":0},{"source":1},{"source":2}],"images":[{"uri":"skin.png","name":"skin"},{"uri":"skin%20normal.jpg"},{"uri":"bad.jpg","name":"glass"}]}"#;

    #[test]
    fn materials_and_textures_become_project_files() {
        let dir = std::env::temp_dir().join(format!("rail-model-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("models")).unwrap();
        std::fs::write(dir.join("models/hero.gltf"), MODEL).unwrap();
        rail_assets::png::write(&dir.join("models/skin.png").to_string_lossy(), &[0xffff_0000, 0xff00_ff00, 0xff00_00ff, 0xffff_ffff], 2, 2).unwrap();
        std::fs::write(dir.join("models/skin normal.jpg"), [0xFF, 0xD8, 1, 2, 3]).unwrap();
        std::fs::write(dir.join("models/bad.jpg"), [0xFF, 0xD8, 9, 9]).unwrap();
        // A test "JPEG decoder": knows only the normal map.
        let mut decoded = 0;
        let mut decode = |b: &[u8]| {
            decoded += 1;
            (b == [0xFF, 0xD8, 1, 2, 3]).then(|| (vec![0xff80_80ff; 4], 2, 2))
        };
        let r = import(&dir, "models/hero.gltf", &mut decode).unwrap();
        assert_eq!(decoded, 2, "PNG images are copied, others decoded");
        assert_eq!(r.folder, "models/hero");
        assert_eq!(r.materials, ["models/hero/Skin.rmat", "models/hero/Glass_Pane.rmat"]);
        let mut written = r.written.clone();
        written.sort();
        assert_eq!(written, ["models/hero/Glass_Pane.rmat", "models/hero/Skin.rmat", "models/hero/image_1.png", "models/hero/skin.png"]);
        assert_eq!(r.warnings.len(), 1, "{:?}", r.warnings);
        assert!(r.warnings[0].contains("glass"), "{:?}", r.warnings);
        // The PNG is the original file; the JPEG became a PNG.
        assert_eq!(std::fs::read(dir.join("models/hero/skin.png")).unwrap(), std::fs::read(dir.join("models/skin.png")).unwrap());
        assert_eq!(rail_assets::png::load(&dir.join("models/hero/image_1.png").to_string_lossy()).unwrap().w, 2);
        // Material values: white albedo (the color is in the vertices), textures, glow, opacity.
        let (skin, t) = rail_scene::parse_material(&std::fs::read_to_string(dir.join("models/hero/Skin.rmat")).unwrap()).unwrap();
        assert_eq!((skin.albedo, t.albedo.as_str(), t.normal.as_str()), (Vec3::ONE, "models/hero/skin.png", "models/hero/image_1.png"));
        assert_eq!((skin.metallic, skin.roughness, skin.emission, skin.opacity), (0.0, 0.6, Vec3::new(0.2, 0.1, 0.0), 1.0));
        let (glass, glass_t) = rail_scene::parse_material(&std::fs::read_to_string(dir.join("models/hero/Glass_Pane.rmat")).unwrap()).unwrap();
        assert!((glass.opacity - 0.4).abs() < 1e-6);
        assert_eq!(glass_t.albedo, "", "unreadable texture: none");

        // The resource list names what exists.
        let model = read_model(&dir, "models/hero.gltf").unwrap();
        assert_eq!(existing_materials(&dir, "models/hero.gltf", &model).unwrap(), r.materials);
        // Edited files are kept when importing again.
        std::fs::write(dir.join("models/hero/Skin.rmat"), "Material(albedo: (1, 0, 0))").unwrap();
        let again = import(&dir, "models/hero.gltf", &mut |_| None).unwrap();
        assert!(again.written.is_empty(), "{:?}", again.written);
        assert_eq!(std::fs::read_to_string(dir.join("models/hero/Skin.rmat")).unwrap(), "Material(albedo: (1, 0, 0))");

        // Added to a scene: each part drawn with its material, saved in the resource.
        let mut scene = crate::EditScene::new(crate::SceneTemplate::ThreeD, &dir);
        let root = scene.root;
        let hero = scene.add_model(root, "models/hero.gltf", Vec3::ZERO).unwrap();
        let Some(rail_scene::NodeKind::MeshInstance { mesh, .. }) = scene.kind_of(hero) else { panic!() };
        let surfaces = scene.meshes.get(mesh).unwrap().surfaces.clone();
        assert_eq!(surfaces.len(), 2);
        let red = scene.lib.materials().get(surfaces[0].material.unwrap()).unwrap().albedo;
        assert_eq!(red, Vec3::new(1.0, 0.0, 0.0), "the edited Skin.rmat");
        assert!(scene.to_ron().contains(r#"Gltf("models/hero.gltf", ["models/hero/Skin.rmat", "models/hero/Glass_Pane.rmat"])"#), "{}", scene.to_ron());

        assert_eq!(scene.surface_materials(hero), ["models/hero/Skin.rmat", "models/hero/Glass_Pane.rmat"]);
        // Re-import: the files are made again from the model, and shown.
        let r = scene.reimport_model_files("models/hero.gltf", &mut |_| None).unwrap();
        assert!(r.written.contains(&"models/hero/Skin.rmat".to_string()));
        let white = scene.lib.materials().get(surfaces[0].material.unwrap()).unwrap().albedo;
        assert_eq!(white, Vec3::ONE, "the edit is gone, the same handle shows it");
        let cube = scene.add_node(root, crate::NewNode::MeshInstance3D(crate::Primitive::Box)).unwrap();
        assert!(scene.surface_materials(cube).is_empty());

        // An OBJ without materials: nothing to do.
        std::fs::write(dir.join("models/rock.obj"), "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        assert!(import(&dir, "models/rock.obj", &mut |_| None).unwrap().materials.is_empty());
        // An OBJ with an MTL: a material per MTL material, PNG maps used in place.
        std::fs::write(dir.join("models/hut.mtl"), "newmtl Wood\nKd 0.6 0.4 0.2\nNs 10\nmap_Kd skin.png\nbump -bm 1 skin normal.jpg\nnewmtl Lamp\nKe 1 1 0.5\n").unwrap();
        std::fs::write(dir.join("models/hut.obj"), "mtllib hut.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nusemtl Wood\nf 1/1 2/2 3/3\nusemtl Lamp\nf 1 3 2\n").unwrap();
        let r = import(&dir, "models/hut.obj", &mut |b: &[u8]| (b == [0xFF, 0xD8, 1, 2, 3]).then(|| (vec![0xff80_80ff; 4], 2, 2))).unwrap();
        assert_eq!(r.materials, ["models/hut/Wood.rmat", "models/hut/Lamp.rmat"]);
        let (wood, t) = rail_scene::parse_material(&std::fs::read_to_string(dir.join("models/hut/Wood.rmat")).unwrap()).unwrap();
        assert_eq!((t.albedo.as_str(), t.normal.as_str()), ("models/skin.png", "models/hut/skin_normal.png"));
        assert!(wood.roughness < 0.5 && wood.roughness > 0.3, "{}", wood.roughness);
        let (lamp, _) = rail_scene::parse_material(&std::fs::read_to_string(dir.join("models/hut/Lamp.rmat")).unwrap()).unwrap();
        assert_eq!(lamp.emission, Vec3::new(1.0, 1.0, 0.5));
        let hut = scene.add_model(root, "models/hut.obj", Vec3::ZERO).unwrap();
        assert_eq!(scene.surface_materials(hut), ["models/hut/Wood.rmat", "models/hut/Lamp.rmat"]);
        assert!(scene.to_ron().contains(r#"Obj("models/hut.obj", ["models/hut/Wood.rmat", "models/hut/Lamp.rmat"])"#), "{}", scene.to_ron());
        assert_eq!(import_folder("a\\b\\Robot.GLB"), "a/b/Robot");
        assert_eq!(unique(vec!["A".into(), "a".into(), "A".into()]), ["A", "a_2", "A_3"]);
        assert_eq!(file_name(" Glass Pane!", "x"), "Glass_Pane");
        assert_eq!(file_name("***", "material_3"), "material_3");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
