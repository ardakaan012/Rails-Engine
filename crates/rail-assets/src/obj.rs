//! Wavefront OBJ importer → `Mesh` (vertex colors from `v x y z r g b`
//! extension or the material's `Kd`; normals from `vn` or flat). With
//! `load_model` also the parts per material and what MTL says of each
//! material (textures, emission, roughness, metallic, opacity).

use rail_math::{Vec2, Vec3};
use rail_render::{Mesh, Vertex};

/// What an MTL file says of one material. Texture paths are as written
/// (relative to the MTL file), options before them dropped.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjMaterial {
    pub name: String,
    /// `Kd` (also baked into the vertex colors).
    pub diffuse: Vec3,
    /// `Ke`.
    pub emission: Vec3,
    /// `d`, or 1 - `Tr`.
    pub opacity: f32,
    /// `Pr`, or from `Ns` (shininess 0..1000 → rough..smooth).
    pub roughness: f32,
    /// `Pm`.
    pub metallic: f32,
    /// `map_Kd`.
    pub diffuse_map: String,
    /// `norm`, `map_Bump` or `bump` (taken as a normal map).
    pub normal_map: String,
    /// `map_Ke`.
    pub emission_map: String,
    /// `map_Pr` / `map_Pm`: kept for information (the engine wants them
    /// packed as glTF's metallic-roughness texture).
    pub roughness_map: String,
    pub metallic_map: String,
}

impl Default for ObjMaterial {
    fn default() -> Self {
        ObjMaterial {
            name: String::new(),
            diffuse: Vec3::ONE,
            emission: Vec3::ZERO,
            opacity: 1.0,
            roughness: 1.0,
            metallic: 0.0,
            diffuse_map: String::new(),
            normal_map: String::new(),
            emission_map: String::new(),
            roughness_map: String::new(),
            metallic_map: String::new(),
        }
    }
}

/// Parse an MTL file fully (see `ObjMaterial`).
pub fn read_mtl(src: &str) -> Vec<ObjMaterial> {
    let mut out: Vec<ObjMaterial> = Vec::new();
    // The texture file: what follows the options (`-bm 1`, `-s 1 1 1`,
    // `-clamp on`); it may have spaces.
    let file = |rest: &[&str]| {
        let mut i = 0;
        while i < rest.len() && rest[i].starts_with('-') && rest[i].len() > 1 {
            i += 1;
            while i < rest.len() && (rest[i].parse::<f32>().is_ok() || rest[i] == "on" || rest[i] == "off") {
                i += 1;
            }
        }
        rest[i.min(rest.len())..].join(" ").replace('\\', "/")
    };
    for line in src.lines() {
        let line = line.split('#').next().unwrap_or("");
        let words: Vec<&str> = line.split_whitespace().collect();
        let Some((&key, rest)) = words.split_first() else { continue };
        if key == "newmtl" {
            out.push(ObjMaterial { name: rest.join(" "), ..ObjMaterial::default() });
            continue;
        }
        let Some(m) = out.last_mut() else { continue };
        let nums: Vec<f32> = rest.iter().filter_map(|t| t.parse().ok()).collect();
        let v3 = || (nums.len() >= 3).then(|| Vec3::new(nums[0], nums[1], nums[2]));
        match key {
            "Kd" => m.diffuse = v3().unwrap_or(m.diffuse),
            "Ke" => m.emission = v3().unwrap_or(m.emission),
            "d" => m.opacity = nums.first().copied().unwrap_or(1.0).clamp(0.0, 1.0),
            "Tr" => m.opacity = (1.0 - nums.first().copied().unwrap_or(0.0)).clamp(0.0, 1.0),
            "Ns" => {
                if let Some(&ns) = nums.first() {
                    m.roughness = (2.0 / (ns.max(0.0) + 2.0)).sqrt().clamp(0.0, 1.0);
                }
            }
            "Pr" => m.roughness = nums.first().copied().unwrap_or(1.0).clamp(0.0, 1.0),
            "Pm" => m.metallic = nums.first().copied().unwrap_or(0.0).clamp(0.0, 1.0),
            "map_Kd" => m.diffuse_map = file(rest),
            "norm" | "map_Bump" | "map_bump" | "bump" => m.normal_map = file(rest),
            "map_Ke" => m.emission_map = file(rest),
            "map_Pr" => m.roughness_map = file(rest),
            "map_Pm" => m.metallic_map = file(rest),
            _ => {}
        }
    }
    out
}

/// An OBJ file with its materials: the mesh, the triangles of each
/// material (`ModelPart::material` indexes `materials`) and the materials.
#[derive(Clone, Debug)]
pub struct ObjModel {
    pub mesh: Mesh,
    pub parts: Vec<crate::gltf::ModelPart>,
    pub materials: Vec<ObjMaterial>,
}

/// Parse an MTL file: material name → diffuse color.
pub fn parse_mtl(src: &str) -> Vec<(String, Vec3)> {
    let mut out: Vec<(String, Vec3)> = Vec::new();
    for line in src.lines() {
        let mut it = line.split_whitespace();
        match it.next() {
            Some("newmtl") => out.push((it.collect::<Vec<_>>().join(" "), Vec3::ONE)),
            Some("Kd") => {
                let v: Vec<f32> = it.filter_map(|t| t.parse().ok()).collect();
                if let (Some(m), 3) = (out.last_mut(), v.len()) {
                    m.1 = Vec3::new(v[0], v[1], v[2]);
                }
            }
            _ => {}
        }
    }
    out
}

/// Parse OBJ text. `materials` comes from `parse_mtl` (may be empty).
pub fn parse(src: &str, materials: &[(String, Vec3)]) -> Result<Mesh, String> {
    parse_parts(src, materials).map(|(m, _)| m)
}

/// `parse`, and the triangles of each `usemtl` (material index into
/// `materials`, None for a name it does not have).
pub fn parse_parts(src: &str, materials: &[(String, Vec3)]) -> Result<(Mesh, Vec<crate::gltf::ModelPart>), String> {
    let mut parts: Vec<crate::gltf::ModelPart> = Vec::new();
    let mut current: Option<usize> = None;
    let mut pos: Vec<Vec3> = Vec::new();
    let mut col: Vec<Option<Vec3>> = Vec::new();
    let mut nrm: Vec<Vec3> = Vec::new();
    let mut tex: Vec<Vec2> = Vec::new();
    let mut mat = Vec3::ONE;
    let mut mesh = Mesh::new();
    let mut corners: Vec<(usize, Option<usize>, Option<usize>)> = Vec::new();
    for (ln, line) in src.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("");
        let mut it = line.split_whitespace();
        let err = |m: &str| format!("obj line {}: {m}", ln + 1);
        match it.next() {
            Some("v") => {
                let v: Vec<f32> = it.map(|t| t.parse().map_err(|_| err("bad number"))).collect::<Result<_, _>>()?;
                if v.len() < 3 {
                    return Err(err("vertex needs 3 coordinates"));
                }
                pos.push(Vec3::new(v[0], v[1], v[2]));
                col.push(if v.len() >= 6 { Some(Vec3::new(v[3], v[4], v[5])) } else { None });
            }
            Some("vt") => {
                let v: Vec<f32> = it.map(|t| t.parse().map_err(|_| err("bad number"))).collect::<Result<_, _>>()?;
                // OBJ counts v from the bottom of the image; Rail from the top.
                tex.push(Vec2::new(v.first().copied().unwrap_or(0.0), 1.0 - v.get(1).copied().unwrap_or(0.0)));
            }
            Some("vn") => {
                let v: Vec<f32> = it.map(|t| t.parse().map_err(|_| err("bad number"))).collect::<Result<_, _>>()?;
                if v.len() < 3 {
                    return Err(err("normal needs 3 coordinates"));
                }
                nrm.push(Vec3::new(v[0], v[1], v[2]).normalize_or_zero());
            }
            Some("usemtl") => {
                let name = it.collect::<Vec<_>>().join(" ");
                current = materials.iter().position(|(n, _)| *n == name);
                mat = current.map(|i| materials[i].1).unwrap_or(Vec3::ONE);
            }
            Some("f") => {
                corners.clear();
                for t in it {
                    let mut parts = t.split('/');
                    let resolve = |s: Option<&str>, n: usize| -> Result<Option<usize>, String> {
                        match s {
                            None | Some("") => Ok(None),
                            Some(s) => {
                                let i: i64 = s.parse().map_err(|_| err("bad index"))?;
                                let r = if i < 0 { n as i64 + i } else { i - 1 };
                                if r < 0 || r as usize >= n {
                                    return Err(err("index out of range"));
                                }
                                Ok(Some(r as usize))
                            }
                        }
                    };
                    let v = resolve(parts.next(), pos.len())?.ok_or_else(|| err("face corner without vertex"))?;
                    // A bad texture index is ignored (no texture coordinates), not an error.
                    let t = resolve(parts.next(), tex.len()).ok().flatten();
                    let n = resolve(parts.next(), nrm.len())?;
                    corners.push((v, t, n));
                }
                if corners.len() < 3 {
                    return Err(err("face needs 3 corners"));
                }
                for k in 1..corners.len() - 1 {
                    let tri = [corners[0], corners[k], corners[k + 1]];
                    let (a, b, c) = (pos[tri[0].0], pos[tri[1].0], pos[tri[2].0]);
                    let flat = (b - a).cross(c - a).normalize_or_zero();
                    let base = mesh.vertices.len() as u32;
                    for (vi, ti, ni) in tri {
                        mesh.vertices.push(Vertex {
                            pos: pos[vi],
                            normal: ni.map(|n| nrm[n]).unwrap_or(flat),
                            color: col[vi].unwrap_or(mat),
                            uv: ti.map(|t| tex[t]).unwrap_or_default(),
                        });
                    }
                    mesh.indices.extend_from_slice(&[base, base + 1, base + 2]);
                    match parts.last_mut() {
                        Some(p) if p.material == current && p.first + p.count == base => p.count += 3,
                        _ => parts.push(crate::gltf::ModelPart { first: base, count: 3, material: current }),
                    }
                }
            }
            _ => {}
        }
    }
    if mesh.indices.is_empty() {
        return Err("obj: no faces".into());
    }
    Ok((mesh.finish(), parts))
}

/// Load an OBJ file; a `mtllib` next to it is read if present.
pub fn load(path: &str) -> Result<Mesh, String> {
    let src = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let mut mats = Vec::new();
    if let Some(lib) = src.lines().find_map(|l| l.trim().strip_prefix("mtllib ")) {
        let dir = std::path::Path::new(path).parent().unwrap_or(std::path::Path::new("."));
        if let Ok(m) = std::fs::read_to_string(dir.join(lib.trim())) {
            mats = parse_mtl(&m);
        }
    }
    let mut mesh = parse(&src, &mats).map_err(|e| format!("{path}: {e}"))?;
    // Size and up axis from `<model>.import`, if there is one.
    crate::model_import::ModelImport::read(path)?.apply_mesh(&mut mesh);
    Ok(mesh)
}

/// Load an OBJ file with its MTL materials (see `ObjModel`).
pub fn load_model(path: &str) -> Result<ObjModel, String> {
    let src = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let mut materials = Vec::new();
    if let Some(lib) = src.lines().find_map(|l| l.trim().strip_prefix("mtllib ")) {
        let dir = std::path::Path::new(path).parent().unwrap_or(std::path::Path::new("."));
        if let Ok(m) = std::fs::read_to_string(dir.join(lib.trim())) {
            materials = read_mtl(&m);
        }
    }
    let colors: Vec<(String, Vec3)> = materials.iter().map(|m| (m.name.clone(), m.diffuse)).collect();
    let (mut mesh, parts) = parse_parts(&src, &colors).map_err(|e| format!("{path}: {e}"))?;
    crate::model_import::ModelImport::read(path)?.apply_mesh(&mut mesh);
    Ok(ObjModel { mesh, parts, materials })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quad_with_material_and_normals() {
        let mtl = parse_mtl("newmtl red\nKd 1 0 0\nnewmtl blue\nKd 0 0 1\n");
        let src = "mtllib x.mtl\nv 0 0 0\nv 1 0 0\nv 1 0 1\nv 0 0 1\nvn 0 1 0\nusemtl red\nf 1//1 4//1 3//1 2//1\n# comment\nusemtl blue\nf -4 -2 -3\n";
        let m = parse(src, &mtl).unwrap();
        assert_eq!(m.tri_count(), 3);
        assert_eq!(m.vertices[0].color, Vec3::new(1.0, 0.0, 0.0));
        assert_eq!(m.vertices[0].normal, Vec3::Y);
        assert_eq!(m.vertices[6].color, Vec3::new(0.0, 0.0, 1.0));
        // Flat normal for the face without vn: (1,0,0)x(1,0,1)... points down.
        assert!(m.vertices[6].normal.y.abs() > 0.99);
        assert!(m.bounds_radius > 0.7);
    }

    #[test]
    fn vertex_colors_and_errors() {
        let m = parse("v 0 0 0 0.5 0.5 0.5\nv 1 0 0 1 1 1\nv 0 1 0 0 0 0\nf 1/1/ 2/2/ 3/3/\n", &[]).unwrap();
        assert_eq!(m.vertices[0].color, Vec3::splat(0.5));
        assert!(parse("v 0 0 0\nf 1 2 3\n", &[]).is_err());
        assert!(parse("v 0 0\n", &[]).is_err());
        assert!(parse("", &[]).is_err());
    }

    #[test]
    fn mtl_textures_and_values_and_parts() {
        let mtl = read_mtl("newmtl wall\nKd 0.5 0.5 0.5\nNs 0\nmap_Kd tex/wall.png\nmap_Bump -bm 0.5 tex/wall_n.png\nnewmtl lamp\nKe 1 0.8 0.2\nd 0.5\nPr 0.25\nPm 1\nmap_Ke glow.png\n");
        assert_eq!(mtl.len(), 2);
        assert_eq!((mtl[0].diffuse_map.as_str(), mtl[0].normal_map.as_str(), mtl[0].roughness), ("tex/wall.png", "tex/wall_n.png", 1.0));
        assert_eq!((mtl[1].emission, mtl[1].opacity, mtl[1].roughness, mtl[1].metallic, mtl[1].emission_map.as_str()), (Vec3::new(1.0, 0.8, 0.2), 0.5, 0.25, 1.0, "glow.png"));
        let colors: Vec<(String, Vec3)> = mtl.iter().map(|m| (m.name.clone(), m.diffuse)).collect();
        let src = "v 0 0 0\nv 1 0 0\nv 1 0 1\nv 0 0 1\nusemtl wall\nf 1 2 3 4\nusemtl lamp\nf 1 3 4\nusemtl nothing\nf 1 2 3\n";
        let (m, parts) = parse_parts(src, &colors).unwrap();
        assert_eq!(m.tri_count(), 4);
        assert_eq!(parts.iter().map(|p| (p.first, p.count, p.material)).collect::<Vec<_>>(), vec![(0, 6, Some(0)), (6, 3, Some(1)), (9, 3, None)]);
    }

    #[test]
    fn texture_coordinates_flip_to_top_left() {
        let m = parse("v 0 0 0\nv 1 0 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 0.25 0.75\nf 1/1 2/2 3/3\n", &[]).unwrap();
        assert_eq!(m.vertices[0].uv, rail_math::Vec2::new(0.0, 1.0));
        assert_eq!(m.vertices[2].uv, rail_math::Vec2::new(0.25, 0.25));
    }
}
